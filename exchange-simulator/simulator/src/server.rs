//! Local simulator protocol. One command per line, one response per line.
use super::command;
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use titan_domain::Listing;
use titan_matching::{Book, Side};

const ADDRESS: &str = "127.0.0.1:9000";
const MAX_LINE: u64 = 1024;
struct Session {
    book: Book,
    start: Instant,
}
impl Session {
    fn request(&mut self, line: &str) -> String {
        match line {
            "PING" => "OK PONG".into(),
            "DEPTH" => {
                let levels = |s| {
                    self.book
                        .depth(s)
                        .iter()
                        .map(|(p, n)| format!("{n}@{p}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                format!(
                    "OK Buy [{}] Sell [{}]",
                    levels(Side::Buy),
                    levels(Side::Sell)
                )
            }
            _ if matches!(
                line.split_whitespace().next(),
                Some("NEW" | "REPLACE" | "CANCEL")
            ) =>
            {
                let ms = self.start.elapsed().as_millis();
                match command(&mut self.book, &format!("{ms} {line}")) {
                    Ok(events) => format!("OK {}", events.join(" | ")),
                    Err(e) => format!("ERR {e}"),
                }
            }
            _ => "ERR expected NEW, CANCEL, REPLACE, DEPTH or PING".into(),
        }
    }
}
fn handle(mut stream: TcpStream, session: Arc<Mutex<Session>>) -> io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    stream.set_read_timeout(Some(Duration::from_secs(300)))?;
    let mut reader = BufReader::new(stream.try_clone()?);
    loop {
        let mut line = String::new();
        if reader.by_ref().take(MAX_LINE + 1).read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line.len() > MAX_LINE as usize || !line.ends_with('\n') {
            return writeln!(stream, "ERR incomplete or oversized command");
        }
        // Serialize matching and timestamp assignment. Never hold the book during socket I/O.
        let reply = session
            .lock()
            .map_err(|_| io::Error::other("session unavailable"))?
            .request(line.trim());
        writeln!(stream, "{reply}")?;
    }
}
pub fn serve(symbol: Option<&str>) -> io::Result<()> {
    let listing = match symbol.unwrap_or("ALP") {
        "ALP" => Listing::Alp,
        "BET" => Listing::Bet,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected ALP or BET",
            ))
        }
    };
    let listener = TcpListener::bind(ADDRESS)?;
    let session = Arc::new(Mutex::new(Session {
        book: Book::new(listing),
        start: Instant::now(),
    }));
    println!(
        "SIMX {} listening on {ADDRESS}. Press Ctrl+C to stop.",
        symbol.unwrap_or("ALP")
    );
    for incoming in listener.incoming() {
        let mut stream = match incoming {
            Ok(s) => s,
            Err(e) => {
                eprintln!("accept: {e}");
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if Arc::strong_count(&session) > 64 {
            let _ = writeln!(stream, "ERR busy");
            continue;
        }
        let shared = session.clone();
        if let Err(e) = thread::Builder::new().spawn(move || {
            if let Err(e) = handle(stream, shared) {
                eprintln!("connection: {e}")
            }
        }) {
            eprintln!("worker: {e}")
        }
    }
    Ok(())
}
pub fn send(line: String) -> io::Result<()> {
    if line.is_empty() || line.contains(['\n', '\r']) || line.len() >= MAX_LINE as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "provide one command under 1024 bytes",
        ));
    }
    let mut stream = TcpStream::connect(ADDRESS)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    writeln!(stream, "{line}")?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply)?;
    if !reply.starts_with("OK ") {
        return Err(io::Error::other(if reply.is_empty() {
            "connection closed".into()
        } else {
            reply.trim().to_owned()
        }));
    }
    print!("{reply}");
    Ok(())
}
#[test]
fn reconnect_and_match() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let session = Arc::new(Mutex::new(Session {
        book: Book::new(Listing::Alp),
        start: Instant::now(),
    }));
    let server = thread::spawn(move || {
        for stream in listener.incoming().take(2) {
            handle(stream.unwrap(), session.clone()).unwrap()
        }
    });
    let query = |text: &str| {
        let mut socket = TcpStream::connect(addr).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        writeln!(socket, "{text}").unwrap();
        socket.shutdown(std::net::Shutdown::Write).unwrap();
        let mut result = String::new();
        socket.read_to_string(&mut result).unwrap();
        result
    };
    assert!(query("NEW 1 1 1 SELL 40 9.90 DAY").contains("REST 1 40"));
    let result = query("CLOSE\nNEW bad\nNEW 2 1 2 BUY 100 10 DAY\nDEPTH\nCANCEL 2 1 2\nDEPTH");
    assert_eq!(result.matches("ERR").count(), 2);
    assert!(result.contains("TRADE 1 1 2 40 9.90"));
    assert!(result.contains("Buy [60@10.00]"));
    assert!(result.ends_with("OK Buy [] Sell []\n"));
    server.join().unwrap();
}

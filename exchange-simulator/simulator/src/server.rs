//! Local simulator protocol. One command per line, one response per line.
use crate::access::{Access, Connection};
use crate::venue::{Venue as Session, CONFIG};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

const MAX_LINE: u64 = 1024;
fn handle(mut stream: TcpStream, session: Arc<Mutex<Session>>, access: &Access) -> io::Result<()> {
    let mut client = Connection::new(access, &session);
    stream.set_write_timeout(Some(Duration::from_secs(8)))?;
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
        let text = line.trim();
        if text == "DISCONNECT" {
            return Ok(());
        }
        if let Some(reply) = client.control(text) {
            writeln!(stream, "{reply}")?;
            continue;
        }
        if text.starts_with("WATCH ") && client.admin() {
            return watch(stream, session.clone(), text);
        }
        let (reply, delay) = {
            let mut state = session.lock().unwrap();
            (client.request(&mut state, text), state.delay)
        };
        thread::sleep(Duration::from_millis(delay));
        writeln!(stream, "{reply}")?;
    }
}
pub fn serve(symbol: Option<&str>) -> io::Result<()> {
    let addr = std::env::var("SIMX_PORT")
        .unwrap_or_else(|_| "9000".into())
        .parse::<u16>()
        .map_err(io::Error::other)?;
    let listener = TcpListener::bind(("127.0.0.1", addr))?;
    let cfg = match std::env::var("SIMX_CONFIG") {
        Ok(p) => std::fs::read_to_string(p)?,
        Err(_) => CONFIG.to_owned(),
    };
    let default = symbol.unwrap_or("ALP");
    let state = Session::load(
        &cfg,
        default,
        std::env::var("SIMX_AUTO").as_deref() != Ok("0"),
        std::env::var("SIMX_JOURNAL").ok().as_deref(),
    )
    .map_err(io::Error::other)?;
    let access = Arc::new(Access::load()?);
    let session = Arc::new(Mutex::new(state));
    crate::dashboard::start(session.clone())?;
    if access.enabled() && std::env::var_os("SIMX_FIX_CONFIG").is_none() {
        println!("Native authentication enabled. FIX listener disabled.");
    } else {
        crate::fix::start(session.clone(), access.enabled())?;
    }
    let tick = std::env::var("SIMX_TICK_MS")
        .unwrap_or_else(|_| "1000".into())
        .parse::<u64>()
        .map_err(io::Error::other)?;
    if !(50..=60000).contains(&tick) {
        return Err(io::Error::other("tick must be 50..60000 ms"));
    }
    let clock = session.clone();
    thread::spawn(move || {
        let interval = Duration::from_millis(tick);
        let mut next = std::time::Instant::now() + interval;
        loop {
            thread::sleep(
                next.saturating_duration_since(std::time::Instant::now())
                    .min(Duration::from_millis(50)),
            );
            let mut v = clock.lock().unwrap();
            let ms = v.time();
            if !v.failed {
                if let Err(e) = v.sweep(ms) {
                    eprintln!("expiry: {e}")
                }
            }
            if std::time::Instant::now() >= next {
                v.pulse();
                next = std::time::Instant::now() + interval
            }
        }
    });
    println!("SIMX default {default} listening on 127.0.0.1:{addr}. Ctrl+C to stop.");
    let workers = Arc::new(());
    for incoming in listener.incoming() {
        let mut stream = match incoming {
            Ok(s) => s,
            Err(e) => {
                eprintln!("accept: {e}");
                thread::sleep(Duration::from_millis(100));
                continue;
            }
        };
        if Arc::strong_count(&workers) > 64 {
            let _ = writeln!(stream, "ERR busy");
            continue;
        }
        let permit = workers.clone();
        let shared = session.clone();
        let access = access.clone();
        if let Err(e) = thread::Builder::new().spawn(move || {
            let _permit = permit;
            if let Err(e) = handle(stream, shared, &access) {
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
    let mut stream = TcpStream::connect((
        "127.0.0.1",
        std::env::var("SIMX_PORT")
            .unwrap_or_else(|_| "9000".into())
            .parse::<u16>()
            .map_err(io::Error::other)?,
    ))?;
    stream.set_read_timeout(Some(Duration::from_secs(8)))?;
    if let Ok(token) = std::env::var("SIMX_TOKEN") {
        if token.split_whitespace().count() != 1 || token.trim() != token {
            return Err(io::Error::other("invalid token"));
        }
        writeln!(stream, "AUTH {token}")?;
        let mut reply = String::new();
        BufReader::new(&stream).read_line(&mut reply)?;
        if reply.trim() != "OK AUTH" {
            return Err(io::Error::other("authentication failed"));
        }
    }
    writeln!(stream, "{line}")?;
    if line.starts_with("WATCH ") {
        stream.set_read_timeout(None)?;
        io::copy(&mut stream, &mut io::stdout())?;
        return Ok(());
    }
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
    let session = Arc::new(Mutex::new(
        Session::load(CONFIG, "ALP", false, None).unwrap(),
    ));
    let server = thread::spawn(move || {
        for stream in listener.incoming().take(2) {
            handle(stream.unwrap(), session.clone(), &Access::default()).unwrap()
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
    let result = query("INVALID\nNEW bad\nNEW 2 1 2 BUY 100 10 DAY\nDEPTH\nCANCEL 2 1 2\nDEPTH");
    assert_eq!(result.matches("ERR").count(), 2);
    assert!(result.contains("TRADE 1 1 2 40 9.90"));
    assert!(result.contains("Buy [60@10.00]"));
    assert!(result.ends_with("OK Buy [] Sell []\n"));
    server.join().unwrap();
}
fn watch(mut stream: TcpStream, session: Arc<Mutex<Session>>, line: &str) -> io::Result<()> {
    let fields = line.split_whitespace().collect::<Vec<_>>();
    let symbol = fields[1];
    let mut cursor = match fields.as_slice() {
        ["WATCH", _] => None,
        ["WATCH", _, n] => match n.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return writeln!(stream, "ERR invalid cursor"),
        },
        _ => return writeln!(stream, "ERR WATCH symbol [sequence]"),
    };
    let mut idle = 0;
    loop {
        let lines = {
            let state = session.lock().unwrap();
            if state.failed {
                return Err(io::Error::other("journal failed"));
            }
            let Some(m) = state.markets.get(symbol) else {
                drop(state);
                return writeln!(stream, "ERR unknown symbol");
            };
            let mut lines = vec![];
            if let Some(n) = cursor {
                if n > m.seq || m.seq - n > m.feed.len() as u64 {
                    lines.push(format!("GAP {symbol} {}", m.snapshot()))
                } else if n < m.seq {
                    for (_, msg) in m.feed.iter().skip(m.feed.len() - (m.seq - n) as usize) {
                        lines.push(format!("EVENT {symbol} {msg}"))
                    }
                    lines.push(format!("SNAP {symbol} {}", m.snapshot()))
                }
            } else {
                lines.push(format!("SNAP {symbol} {}", m.snapshot()))
            }
            cursor = Some(m.seq);
            lines
        };
        if lines.is_empty() {
            idle += 1;
            if idle == 100 {
                writeln!(stream, "PING")?;
                idle = 0
            }
        } else {
            idle = 0
        }
        for msg in lines {
            writeln!(stream, "{msg}")?
        }
        thread::sleep(Duration::from_millis(50))
    }
}

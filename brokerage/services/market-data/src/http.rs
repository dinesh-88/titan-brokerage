use super::*;
use std::io::{BufRead, BufReader};
pub fn serve(listener: TcpListener, cache: Shared) -> io::Result<()> {
    for result in listener.incoming() {
        let socket = result?;
        if Arc::strong_count(&cache) >= 130 {
            continue;
        }
        let shared = cache.clone();
        thread::Builder::new().spawn(move || {
            let _ = handle(socket, shared);
        })?;
    }
    Ok(())
}
fn reply(s: &mut TcpStream, code: &str, body: &str) -> io::Result<()> {
    write!(s,"HTTP/1.1 {code}\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len())
}
fn handle(mut s: TcpStream, cache: Shared) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut reader = BufReader::new((&s).take(8192));
    let mut req = String::new();
    reader.read_line(&mut req)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut fields = req.split_whitespace();
    if fields.next() != Some("GET") {
        return reply(&mut s, "405 Method Not Allowed", "{}");
    }
    let path = fields.next().unwrap_or("");
    let (view, symbol) = path
        .trim_start_matches('/')
        .split_once('/')
        .unwrap_or(("", ""));
    let (code, body) = {
        let c = cache.read().unwrap();
        match path {
            "/health" | "/" => {
                let ready = c.books.values().filter(|b| b.seq.is_some()).count();
                let ok = c.connected && ready == c.books.len();
                (
                    if ok {
                        "200 OK"
                    } else {
                        "503 Service Unavailable"
                    },
                    format!(
                        r#"{{"ready":{ok},"connected":{},"symbols":{},"snapshots":{ready},"epoch":{}}}"#,
                        c.connected,
                        c.books.len(),
                        c.epoch
                    ),
                )
            }
            "/symbols" => (
                "200 OK",
                format!("{:?}", c.books.keys().collect::<Vec<_>>()),
            ),
            _ => match c.books.get(symbol) {
                Some(_) if view == "stream" => {
                    drop(c);
                    return stream(s, cache, symbol);
                }
                Some(b) if matches!(view, "quote" | "depth" | "candles") => {
                    if c.connected && b.seq.is_some() {
                        ("200 OK", b.json(symbol, view))
                    } else {
                        ("503 Service Unavailable", r#"{"stale":true}"#.into())
                    }
                }
                _ => (
                    "404 Not Found",
                    r#"{"error":"unknown route or symbol"}"#.into(),
                ),
            },
        }
    };
    reply(&mut s, code, &body)
}
fn stream(mut s: TcpStream, cache: Shared, symbol: &str) -> io::Result<()> {
    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n")?;
    let mut prior = None;
    let mut last = Instant::now();
    loop {
        let body = {
            let c = cache.read().unwrap();
            let b = &c.books[symbol];
            let key = (c.epoch, c.connected, b.seq);
            if prior != Some(key) {
                prior = Some(key);
                Some(if c.connected && b.seq.is_some() {
                    b.json(symbol, "depth")
                } else {
                    r#"{"stale":true}"#.into()
                })
            } else {
                None
            }
        };
        if let Some(data) = body {
            write!(s, "data: {data}\n\n")?;
            last = Instant::now()
        } else if last.elapsed().as_secs() >= 5 {
            s.write_all(b": heartbeat\n\n")?;
            last = Instant::now()
        }
        thread::sleep(Duration::from_millis(50));
    }
}

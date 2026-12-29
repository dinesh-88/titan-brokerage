use crate::venue::Venue;
use std::fmt::Write as _;
use std::{
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};
fn page(v: &Venue, connections: usize) -> String {
    let mut html = String::from(include_str!("dashboard.html"));
    write!(html,"<header><div><b>SIMX</b> &nbsp; / &nbsp; TITAN EXCHANGE</div><span>SIMULATED &nbsp; · &nbsp; {} ms &nbsp; · &nbsp; {} TCP clients</span></header>",v.time(),connections).unwrap();
    if v.failed {
        html.push_str("<h2>Journal failure · trading disabled</h2>")
    } else if v.paused {
        html.push_str("<h2>Clock paused</h2>")
    }
    for (symbol, m) in &v.markets {
        write!(
            html,
            "<article><h2>{symbol} <small>{} · #{}</small></h2><p>{}</p><div class='grid'>",
            m.state,
            m.seq,
            m.query(&["QUOTE"]).unwrap().split(" Buy").next().unwrap()
        )
        .unwrap();
        for side in [titan_matching::Side::Buy, titan_matching::Side::Sell] {
            write!(html, "<section><h3>{side:?} · price / shares</h3>").unwrap();
            for (p, n) in m.book.depth(side).iter().take(6) {
                write!(html, "<div>{p}<strong>{n}</strong></div>").unwrap()
            }
            html.push_str("</section>")
        }
        html.push_str("<section><h3>Recent trades · price / size</h3>");
        for e in m.trades.iter().rev().take(6) {
            let f = e.split_whitespace().collect::<Vec<_>>();
            write!(html, "<div>{}<strong>{}</strong></div>", f[7], f[6]).unwrap()
        }
        html.push_str("</section></div></article>");
    }
    html.push_str(
        "<footer>Read only · refreshes every second · check the clock for stale data</footer>",
    );
    html
}
pub fn start(state: Arc<Mutex<Venue>>) -> io::Result<()> {
    let port = std::env::var("SIMX_WEB_PORT")
        .unwrap_or_else(|_| "9002".into())
        .parse::<u16>()
        .map_err(io::Error::other)?;
    if port == 0 {
        return Ok(());
    }
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    println!("Market monitor http://127.0.0.1:{port}");
    thread::spawn(move || {
        for mut client in listener.incoming().flatten() {
            let timeout = Some(Duration::from_secs(1));
            if client.set_read_timeout(timeout).is_err()
                || client.set_write_timeout(timeout).is_err()
            {
                continue;
            }
            let _ = respond(&mut client, &state);
        }
    });
    Ok(())
}

fn respond(client: &mut TcpStream, state: &Arc<Mutex<Venue>>) -> io::Result<()> {
    // Headers may arrive in several TCP reads. Bound the total request size.
    let mut buf = [0; 16384];
    let mut len = 0;
    let start = std::time::Instant::now();
    loop {
        if len == buf.len() {
            return client.write_all(
                b"HTTP/1.1 431 Request Header Fields Too Large\r\nConnection: close\r\n\r\n",
            );
        }
        let n = client.read(&mut buf[len..])?;
        if n == 0 || start.elapsed() > Duration::from_secs(2) {
            return Ok(());
        }
        let from = len.saturating_sub(3);
        len += n;
        if buf[from..len].windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let first = buf[..len].split(|b| *b == b'\n').next().unwrap_or_default();
    let mut parts = std::str::from_utf8(first)
        .unwrap_or_default()
        .split_ascii_whitespace();
    let method = parts.next().unwrap_or_default();
    let path = parts
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default();
    let (status,html) = match (method,path) {
        ("GET"|"HEAD", "/" | "/index.html" | "/dashboard" | "/dashboard/" | "/dashboard/index.html") =>
            ("200 OK",page(&state.lock().unwrap(),Arc::strong_count(state).saturating_sub(4))),
        ("GET"|"HEAD","/favicon.ico") => return client.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"),
        ("GET"|"HEAD",_) => ("404 Not Found",r#"<h1>Page not found</h1><a href="/">Open the SIMX dashboard</a>"#.to_string()),
        _ => return client.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nAllow: GET, HEAD\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"),
    };
    write!(client,"HTTP/1.1 {status}\r\nCache-Control: no-store\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",html.len())?;
    if method == "GET" {
        client.write_all(html.as_bytes())?
    }
    Ok(())
}

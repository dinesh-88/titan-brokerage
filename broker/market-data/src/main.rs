//! Read-only SIMX FIX initiator. Every connection starts with new snapshots.
mod book;
mod http;
use book::{tag, Book};
use std::{
    collections::BTreeMap,
    env,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    sync::{Arc, RwLock},
    thread,
    time::{Duration, Instant},
};
use titan_fix::{decode, frame, watch};
type Shared = Arc<RwLock<Cache>>;
#[derive(Default)]
struct Cache {
    books: BTreeMap<String, Book>,
    connected: bool,
    epoch: u64,
}
fn bad() -> io::Error {
    io::Error::other("invalid feed or sequence gap")
}
fn feed(cache: &Shared, port: u16, id: &str, key: &str) -> io::Result<()> {
    let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    socket.set_nodelay(true)?;
    socket.set_read_timeout(Some(Duration::from_millis(250)))?;
    socket.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut tx = 0;
    let mut send = |s: &mut TcpStream, m: &str| {
        tx += 1;
        s.write_all(frame(id, "SIMX", tx, m, None).as_bytes())
    };
    let mut login = "A|98=0|108=5|141=Y|9012=MD".to_string();
    if !key.is_empty() {
        login.push_str(&format!("|554={key}"))
    }
    send(&mut socket, &login)?;
    let mut rx = 0;
    let mut bytes = Vec::new();
    let mut buf = [0; 65536];
    let mut last = Instant::now();
    let mut beat = last;
    loop {
        match socket.read(&mut buf) {
            Ok(0) => return Err(io::Error::other("feed closed")),
            Ok(n) => bytes.extend_from_slice(&buf[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) => {}
            Err(e) => return Err(e),
        }
        while let Some(m) = decode(&mut bytes)? {
            rx += 1;
            if tag(&m, "49=") != Some("SIMX")
                || tag(&m, "56=") != Some(id)
                || tag(&m, "34=").and_then(|v| v.parse::<u64>().ok()) != Some(rx)
            {
                return Err(bad());
            }
            last = Instant::now();
            match tag(&m, "35=") {
                Some("A") if rx == 1 && tag(&m, "141=") == Some("Y") => {
                    let names = cache
                        .read()
                        .unwrap()
                        .books
                        .keys()
                        .cloned()
                        .collect::<Vec<_>>();
                    for name in names {
                        send(&mut socket, &watch(&name))?
                    }
                    let mut c = cache.write().unwrap();
                    c.connected = true;
                    c.epoch += 1;
                }
                _ if rx == 1 => return Err(bad()),
                Some("0") => (),
                Some("1") => send(
                    &mut socket,
                    &format!("0|112={}", tag(&m, "112=").ok_or_else(bad)?),
                )?,
                Some("W" | "X") => {
                    let name = tag(&m, "262=").ok_or_else(bad)?;
                    if tag(&m, "55=") != Some(name) {
                        return Err(bad());
                    }
                    let mut c = cache.write().unwrap();
                    let b = c.books.get_mut(name).ok_or_else(bad)?;
                    if b.update(&m).is_none() {
                        c.connected = false;
                        return Err(bad());
                    }
                }
                Some("Y") => return Err(io::Error::other(format!("subscription rejected: {m}"))),
                _ => return Err(bad()),
            }
        }
        if last.elapsed().as_secs() >= 12 {
            return Err(io::Error::other("feed timeout"));
        }
        if beat.elapsed().as_secs() >= 5 {
            send(&mut socket, "0")?;
            beat = Instant::now()
        }
    }
}
fn main() -> io::Result<()> {
    let port = |key, default: &str| {
        env::var(key)
            .unwrap_or_else(|_| default.into())
            .parse::<u16>()
            .map_err(|_| bad())
    };
    let fix = port("SIMX_FIX_PORT", "9001")?;
    let api = TcpListener::bind((Ipv4Addr::LOCALHOST, port("MD_PORT", "9100")?))?;
    let id = env::var("MD_ID").unwrap_or("TITAN_MD".into());
    let key = env::var("MD_PASSWORD").unwrap_or_default();
    if id.is_empty()
        || id.len() > 32
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        || !key.bytes().all(|c| c.is_ascii_graphic() && c != b'|')
        || (!key.is_empty() && !(16..=256).contains(&key.len()))
    {
        return Err(bad());
    }
    let mut c = Cache::default();
    let config = match env::var_os("SIMX_CONFIG") {
        Some(p) => std::fs::read_to_string(p)?,
        None => include_str!("../../../exchange-simulator/simulator/listings.txt").into(),
    };
    for sym in config
        .lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|s| !s.starts_with('#'))
    {
        if sym.len() > 12 || !sym.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(bad());
        }
        c.books.insert(sym.into(), Book::default());
    }
    if !(1..=1024).contains(&c.books.len()) {
        return Err(bad());
    }
    println!(
        "Market data http://{} · {} symbols",
        api.local_addr()?,
        c.books.len()
    );
    let cache = Arc::new(RwLock::new(c));
    let state = cache.clone();
    thread::spawn(move || loop {
        let result = feed(&state, fix, &id, &key);
        {
            let mut c = state.write().unwrap();
            c.connected = false;
            for b in c.books.values_mut() {
                *b = Book::default()
            }
        }
        eprintln!("Market data offline: {result:?}. Retrying.");
        thread::sleep(Duration::from_secs(1));
    });
    http::serve(api, cache)
}

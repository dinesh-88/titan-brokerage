//! Single-counterparty FIX 4.4 simulator profile. State lives across TCP reconnects.
use crate::venue::Venue;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    io::{self, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
type Shared = Arc<Mutex<Venue>>;
type Fields = BTreeMap<u32, String>;
fn utc() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let s = now.as_secs();
    let mut days = s / 86400;
    let mut year = 1970;
    let leap = |y| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    loop {
        let n = if leap(year) { 366 } else { 365 };
        if days < n {
            break;
        }
        days -= n;
        year += 1
    }
    let mut month = 1;
    for n in [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ] {
        if days < n {
            break;
        }
        days -= n;
        month += 1
    }
    format!(
        "{year:04}{month:02}{:02}-{:02}:{:02}:{:02}.{:03}",
        days + 1,
        s / 3600 % 24,
        s / 60 % 60,
        s % 60,
        now.subsec_millis()
    )
}
fn check(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}
fn frame(seq: u64, msg: &str, orig: Option<&str>) -> String {
    let (kind, fields) = msg.split_once('|').unwrap_or((msg, ""));
    let mut body = format!("35={kind}|49=SIMX|56=BROKER|34={seq}|");
    if orig.is_some() {
        body.push_str("43=Y|")
    }
    body.push_str(&format!("52={}|", utc()));
    if let Some(ts) = orig {
        body.push_str(&format!("122={ts}|"))
    }
    if !fields.is_empty() {
        body.push_str(fields);
        body.push('|')
    }
    let text = format!("8=FIX.4.4|9={}|{body}", body.len()).replace('|', "\x01");
    format!("{text}10={:03}\x01", check(text.as_bytes()))
}
fn invalid() -> io::Error {
    io::Error::other("invalid FIX frame")
}
fn parse(buf: &mut Vec<u8>) -> io::Result<Option<Fields>> {
    let Some(end) = buf
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == 1)
        .nth(1)
        .map(|p| p.0 + 1)
    else {
        if buf.len() > 40 {
            return Err(invalid());
        }
        return Ok(None);
    };
    let size = std::str::from_utf8(&buf[..end - 1])
        .ok()
        .and_then(|s| s.strip_prefix("8=FIX.4.4\x019="))
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n <= 8192)
        .ok_or_else(invalid)?;
    let stop = end + size;
    if buf.len() < stop + 7 {
        return Ok(None);
    }
    if buf[stop - 1] != 1
        || buf[stop..stop + 7] != *format!("10={:03}\x01", check(&buf[..stop])).as_bytes()
    {
        return Err(invalid());
    }
    let mut f = Fields::new();
    for pair in std::str::from_utf8(&buf[end..stop])
        .map_err(|_| invalid())?
        .split_terminator('\x01')
    {
        let (k, v) = pair.split_once('=').ok_or_else(invalid)?;
        if v.is_empty()
            || !v.bytes().all(|b| b.is_ascii_graphic() && b != b'|')
            || f.insert(k.parse().map_err(|_| invalid())?, v.into())
                .is_some()
        {
            return Err(invalid());
        }
    }
    buf.drain(..stop + 7);
    if get(&f, 49) != "BROKER" || get(&f, 56) != "SIMX" {
        return Err(invalid());
    }
    Ok(Some(f))
}
fn get(f: &Fields, k: u32) -> &str {
    f.get(&k).map(String::as_str).unwrap_or("")
}
struct Ticket {
    symbol: String,
    id: u64,
    client: String,
    side: String,
    total: u64,
    cum: u64,
    value: u128,
    cursor: usize,
    status: char,
    prior: String,
}
impl Ticket {
    fn report(&self, kind: char, event: &str, extra: &str) -> String {
        let left = if matches!(self.status, '4' | 'C' | '8') {
            0
        } else {
            self.total - self.cum
        };
        let avg = self.value.checked_div(self.cum.into()).unwrap_or_default();
        format!("8|37={}|11={}|17={}-{}|150={kind}|39={}|55={}|54={}|38={}|151={left}|14={}|6={}.{:02}|60={}{}",self.id,self.client,self.symbol,event,self.status,self.symbol,self.side,self.total,self.cum,avg/100,avg%100,utc(),extra)
    }
    fn collect(&mut self, venue: &Venue) -> Vec<String> {
        let mut replies = vec![];
        let Some(events) = venue.markets[&self.symbol].history.get(&self.id) else {
            return replies;
        };
        for e in &events[self.cursor..] {
            let f = e.split_whitespace().collect::<Vec<_>>();
            self.cursor += 1;
            let mut extra = String::new();
            let kind = match f[2] {
                "ACCEPT" => '0',
                "TRADE" => {
                    let n = f[6].parse::<u64>().unwrap();
                    self.cum += n;
                    self.value += u128::from(n)
                        * u128::from(f[7].parse::<titan_domain::Price>().unwrap().cents());
                    self.status = if self.cum == self.total { '2' } else { '1' };
                    extra = format!("|32={n}|31={}|880={}", f[7], f[3]);
                    'F'
                }
                "REDUCE" => {
                    self.total -= f[4].parse::<u64>().unwrap();
                    extra = "|58=Self trade prevention".into();
                    '5'
                }
                "REPLACE" => {
                    self.total = f[4].parse().unwrap();
                    extra = format!("|41={}|44={}", self.prior, f[5]);
                    '5'
                }
                "CANCEL" => {
                    self.status = '4';
                    if f[5] == "USER" {
                        extra = format!("|41={}", self.prior)
                    }
                    '4'
                }
                "EXPIRE" => {
                    self.status = 'C';
                    'C'
                }
                _ => continue,
            };
            replies.push(self.report(kind, &format!("{}-{}", self.id, f[0]), &extra))
        }
        replies
    }
}
#[derive(Default)]
struct Link {
    store: Option<Shared>,
    rx: u64,
    tx: u64,
    tickets: BTreeMap<u64, Ticket>,
    used: HashSet<u64>,
    sent: VecDeque<(u64, String, String)>,
}
#[derive(Default)]
pub struct Recovery(Link);
impl Recovery {
    pub fn restore(&mut self, record: &str) -> Result<(), &'static str> {
        let link = &mut self.0;
        let parts = record.split_whitespace().collect::<Vec<_>>();
        let parse = crate::number;
        match parts.as_slice() {
            ["@FIX", cl, symbol, action, _, _, key, rest @ ..] => {
                let key = parse(key)?;
                link.used.insert(parse(cl)?);
                if *action == "NEW" {
                    let [side, n, _, _] = rest else {
                        return Err("bad journal order");
                    };
                    link.tickets.insert(
                        key,
                        Ticket {
                            symbol: symbol.to_string(),
                            id: key,
                            client: cl.to_string(),
                            side: if *side == "BUY" { "1" } else { "2" }.into(),
                            total: parse(n)?,
                            cum: 0,
                            value: 0,
                            cursor: 0,
                            status: '0',
                            prior: String::new(),
                        },
                    );
                } else {
                    let t = link.tickets.get_mut(&key).ok_or("missing FIX order")?;
                    t.prior = std::mem::replace(&mut t.client, cl.to_string());
                }
            }
            ["@RX", n] => link.rx = parse(n)?,
            ["@RESET"] => {
                link.rx = 0;
                link.tx = 0;
                link.sent.clear()
            }
            ["@SENT", n, ts, ..] => {
                link.tx = parse(n)?;
                let msg = record.splitn(4, ' ').nth(3).ok_or("bad outbound frame")?;
                link.sent
                    .push_back((link.tx, msg.to_string(), ts.to_string()));
                if link.sent.len() > 4096 {
                    link.sent.pop_front();
                }
            }
            _ => return Err("unknown FIX record"),
        }
        Ok(())
    }
}
impl Link {
    fn save(&self, record: &str) -> io::Result<()> {
        if let Some(v) = &self.store {
            let mut state = v.lock().unwrap();
            let ms = state.time();
            state.persist(ms, record).map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn push(&mut self, s: &mut TcpStream, msg: String) -> io::Result<()> {
        self.tx += 1;
        let wire = frame(self.tx, &msg, None);
        let ts = wire
            .split('\x01')
            .find_map(|x| x.strip_prefix("52="))
            .unwrap()
            .to_string();
        self.save(&format!("@SENT {} {} {}", self.tx, ts, msg))?;
        self.sent.push_back((self.tx, msg, ts));
        if self.sent.len() > 4096 {
            self.sent.pop_front();
        }
        s.write_all(wire.as_bytes())
    }
    fn poll(&mut self, v: &Venue) -> Vec<String> {
        self.tickets
            .values_mut()
            .filter(|t| !matches!(t.status, '2' | '4' | 'C'))
            .flat_map(|t| t.collect(v))
            .collect()
    }
    fn order(&mut self, f: &Fields, v: &mut Venue) -> Result<Vec<String>, &'static str> {
        let kind = get(f, 35);
        let symbol = get(f, 55);
        let cl = get(f, 11);
        if !v.markets.contains_key(symbol) {
            return Err("unknown symbol");
        }
        let id = cl.parse::<u64>().map_err(|_| "numeric ClOrdID required")?;
        if id == 0 || id >= 1 << 62 || id.to_string() != cl {
            return Err("invalid ClOrdID");
        }
        if kind == "H" {
            let t = self
                .tickets
                .values()
                .find(|t| t.client == cl && t.symbol == symbol)
                .ok_or("unknown order")?;
            return Ok(vec![t.report('I', &format!("STATUS-{}", self.rx), "")]);
        }
        if !self.used.insert(id) {
            return Err("duplicate ClOrdID");
        }
        let side = match get(f, 54) {
            "1" => "BUY",
            "2" => "SELL",
            _ => return Err("invalid side"),
        };
        let n = get(f, 38);
        let p = get(f, 44);
        let old = get(f, 41);
        let key = if kind == "D" {
            id + (1 << 62)
        } else {
            self.tickets
                .values()
                .find(|t| t.client == old && t.symbol == symbol && t.side == get(f, 54))
                .ok_or("unknown original")?
                .id
        };
        let cmd = match kind {
            "D" => {
                let tif = match (get(f, 40), get(f, 59)) {
                    ("2", "" | "0") => "DAY",
                    ("2", "3") => "IOC",
                    ("2", "4") => "FOK",
                    ("1", "3") => "MARKET",
                    _ => return Err("unsupported order type or TIF"),
                };
                format!("NEW 1 1 {key} {side} {n} {p} {tif}")
            }
            "F" => format!("CANCEL 1 1 {key}"),
            "G" if get(f, 40) == "2" && matches!(get(f, 59), "" | "0") => {
                format!("REPLACE 1 1 {key} {n} {p}")
            }
            _ => return Err("unsupported request"),
        };
        v.dispatch(&format!("@FIX {cl} {symbol} {cmd}"))?;
        let t = self.tickets.entry(key).or_insert_with(|| Ticket {
            symbol: symbol.into(),
            id: key,
            client: cl.into(),
            side: get(f, 54).into(),
            total: n.parse().unwrap(),
            cum: 0,
            value: 0,
            cursor: 0,
            status: '0',
            prior: String::new(),
        });
        t.prior = old.into();
        t.client = cl.into();
        Ok(t.collect(v))
    }
}
fn reject(f: &Fields, reason: &str, link: &Link) -> String {
    let cl = get(f, 11);
    match get(f, 35) {
        "F" | "G" => format!(
            "9|37=NONE|11={cl}|41={}|39={}|434={}|102=99|58={reason}",
            get(f, 41),
            link.tickets
                .values()
                .find(|t| t.client == get(f, 41))
                .map(|t| t.status)
                .unwrap_or('8'),
            if get(f, 35) == "F" { 1 } else { 2 }
        ),
        "D" => format!(
            "8|37=NONE|11={cl}|17=R{}|150=8|39=8|55={}|54={}|151=0|14=0|6=0|58={reason}",
            link.rx,
            get(f, 55),
            get(f, 54)
        ),
        _ => format!("j|45={}|372={}|380=0|58={reason}", link.rx, get(f, 35)),
    }
}
fn connection(mut s: TcpStream, venue: &Shared, link: &mut Link) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_millis(40)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut data = Vec::new();
    let mut input = [0; 4096];
    let mut on = false;
    let mut last = Instant::now();
    let mut beat = last;
    let mut interval = Duration::from_secs(10);
    let mut tested = false;
    loop {
        match s.read(&mut input) {
            Ok(0) => return Ok(()),
            Ok(n) => data.extend_from_slice(&input[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e),
        }
        while let Some(f) = parse(&mut data)? {
            let k = get(&f, 35);
            let seq = get(&f, 34).parse::<u64>().map_err(|_| invalid())?;
            if !on {
                if k != "A" || get(&f, 98) != "0" {
                    return Err(invalid());
                }
                if get(&f, 141) == "Y" && seq == 1 {
                    link.save("@RESET")?;
                    link.rx = 0;
                    link.tx = 0;
                    link.sent.clear()
                }
            }
            if seq <= link.rx && get(&f, 43) == "Y" {
                continue;
            }
            if seq > link.rx + 1 && on {
                link.push(&mut s, format!("2|7={}|16=0", link.rx + 1))?;
                continue;
            }
            if seq != link.rx + 1 {
                return Err(invalid());
            }
            link.rx = seq;
            if matches!(k, "A" | "0" | "1" | "5" | "2") {
                link.save(&format!("@RX {seq}"))?;
            }
            last = Instant::now();
            tested = false;
            match k {
                "A" if !on => {
                    let secs = get(&f, 108)
                        .parse::<u64>()
                        .ok()
                        .filter(|n| (1..=120).contains(n))
                        .ok_or_else(invalid)?;
                    interval = Duration::from_secs(secs);
                    on = true;
                    link.push(
                        &mut s,
                        format!(
                            "A|98=0|108={secs}{}",
                            if get(&f, 141) == "Y" { "|141=Y" } else { "" }
                        ),
                    )?
                }
                "0" => (),
                "1" => link.push(&mut s, format!("0|112={}", get(&f, 112)))?,
                "5" => return link.push(&mut s, "5".into()),
                "4" if get(&f, 123) == "Y" => {
                    let next = get(&f, 36).parse::<u64>().map_err(|_| invalid())?;
                    if next <= seq {
                        return Err(invalid());
                    }
                    link.rx = next - 1;
                    link.save(&format!("@RX {}", link.rx))?
                }
                "2" => {
                    let from = get(&f, 7).parse::<u64>().map_err(|_| invalid())?;
                    let end = get(&f, 16).parse::<u64>().map_err(|_| invalid())?;
                    let to = if end == 0 { link.tx } else { end.min(link.tx) };
                    if from == 0 || from > to || link.sent.front().is_none_or(|a| a.0 > from) {
                        return link.push(&mut s, "5|58=Resend unavailable".into());
                    }
                    let mut next = from;
                    for (n, msg, ts) in &link.sent {
                        if *n < from
                            || *n > to
                            || !matches!(msg.split('|').next(), Some("8" | "9" | "j"))
                        {
                            continue;
                        }
                        if next < *n {
                            s.write_all(
                                frame(next, &format!("4|123=Y|36={n}"), Some(ts)).as_bytes(),
                            )?
                        }
                        s.write_all(frame(*n, msg, Some(ts)).as_bytes())?;
                        next = n + 1;
                    }
                    if next <= to {
                        s.write_all(
                            frame(next, &format!("4|123=Y|36={}", to + 1), Some(&utc())).as_bytes(),
                        )?
                    }
                }
                _ => {
                    let responses = {
                        let mut v = venue.lock().unwrap();
                        if v.failed {
                            return Err(io::Error::other("journal failed"));
                        }
                        let mut out = link.poll(&v);
                        match link.order(&f, &mut v) {
                            Ok(mut msgs) => out.append(&mut msgs),
                            Err(e) => out.push(reject(&f, e, link)),
                        }
                        out
                    };
                    link.save(&format!("@RX {seq}"))?;
                    for msg in responses {
                        link.push(&mut s, msg)?
                    }
                }
            }
        }
        if last.elapsed() > interval * 2 {
            return Err(io::Error::other("heartbeat timeout"));
        }
        if on {
            if last.elapsed() > interval && !tested {
                link.push(&mut s, "1|112=SIMX".into())?;
                tested = true
            }
            if beat.elapsed() >= interval {
                link.push(&mut s, "0".into())?;
                beat = Instant::now()
            }
            let reports = {
                let v = venue.lock().unwrap();
                if v.failed {
                    return Err(io::Error::other("journal failed"));
                }
                link.poll(&v)
            };
            for msg in reports {
                link.push(&mut s, msg)?
            }
        }
    }
}
pub fn start(venue: Shared) -> io::Result<()> {
    let port = std::env::var("SIMX_FIX_PORT")
        .unwrap_or_else(|_| "9001".into())
        .parse::<u16>()
        .map_err(io::Error::other)?;
    if port == 0 {
        return Ok(());
    }
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    println!("FIX 4.4 BROKER -> SIMX on 127.0.0.1:{port}");
    thread::spawn(move || {
        let mut link = {
            let mut state = venue.lock().unwrap();
            let mut link = std::mem::take(&mut state.recovery).0;
            // Rebuild cumulative state. Clients reconcile after restart with H.
            for ticket in link.tickets.values_mut() {
                ticket.collect(&state);
            }
            link
        };
        link.store = Some(venue.clone());
        for s in listener.incoming().flatten() {
            if let Err(e) = connection(s, &venue, &mut link) {
                eprintln!("FIX: {e}")
            }
        }
    });
    Ok(())
}

//! Exchange-side FIX 4.4 simulator. Independent sequence spaces share one venue.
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
fn frame(target: &str, seq: u64, msg: &str, orig: Option<&str>) -> String {
    let (kind, fields) = msg.split_once('|').unwrap_or((msg, ""));
    let mut body = format!("35={kind}|49=SIMX|56={target}|34={seq}|");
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
        if k == "269" && get(&f, 35) == "V" {
            if v.len() != 1 || !matches!(v, "0" | "1" | "2") {
                return Err(invalid());
            }
            let types = f.entry(269).or_default();
            if types.contains(v) {
                return Err(invalid());
            }
            types.push_str(v);
            continue;
        }
        if v.is_empty()
            || !v.bytes().all(|b| b.is_ascii_graphic() && b != b'|')
            || f.insert(k.parse().map_err(|_| invalid())?, v.into())
                .is_some()
        {
            return Err(invalid());
        }
    }
    buf.drain(..stop + 7);
    if get(&f, 49).is_empty() || get(&f, 56) != "SIMX" {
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
    participant: String,
    stop: bool,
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
    fn execution(&mut self, e: &str) -> Option<String> {
        let f = e.split_whitespace().collect::<Vec<_>>();
        let mut extra = String::new();
        let kind = match f[2] {
            "ACCEPT" if self.stop => {
                self.stop = false;
                return None;
            }
            "STOP" => {
                extra = format!("|99={}|44={}", f[4], f[5]);
                '0'
            }
            "AMENDSTOP" => {
                extra = format!("|41={}|99={}|44={}", self.prior, f[4], f[5]);
                '5'
            }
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
                if f[5] == "USER" && !self.prior.is_empty() {
                    extra = format!("|41={}", self.prior)
                }
                '4'
            }
            "EXPIRE" => {
                self.status = 'C';
                'C'
            }
            _ => return None,
        };
        Some(self.report(kind, &format!("{}-{}", self.id, f[0]), &extra))
    }
}
mod prices;
mod sessions;
use sessions::Profile;
#[derive(Default)]
struct Link {
    profile: Profile,
    store: Option<Shared>,
    rx: u64,
    tx: u64,
    delivered: usize,
    cancel_on_exit: bool,
    cleanup: Vec<String>,
    subscriptions: BTreeMap<String, prices::Subscription>,
    sent: VecDeque<(u64, String, String)>,
}
#[derive(Default)]
pub struct Recovery {
    links: BTreeMap<String, Link>,
    tickets: BTreeMap<u64, Ticket>,
    used: HashSet<(String, u64)>,
    reports: BTreeMap<String, Vec<String>>,
    bindings: BTreeMap<String, String>,
    pub online: HashSet<String>,
    next: u64,
}
pub fn unwrap_session(line: &str) -> Result<(&str, &str), &'static str> {
    if let Some(tail) = line.strip_prefix("@SESSION ") {
        tail.split_once(' ').ok_or("invalid session record")
    } else {
        Ok(("BROKER", line))
    }
}
fn report_index(msg: &str) -> Option<usize> {
    msg.split('|')
        .find_map(|f| f.strip_prefix("9003=")?.parse().ok())
}
impl Recovery {
    pub fn sessions(&self) -> String {
        self.bindings
            .iter()
            .map(|(name, role)| {
                format!(
                    "{name} {role} {}",
                    if self.online.contains(name) {
                        "ONLINE"
                    } else {
                        "OFFLINE"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(" | ")
    }
    pub fn register(&mut self, sender: &str, cl: &str, order: &str) -> Result<(), &'static str> {
        let fields = order.split_whitespace().collect::<Vec<_>>();
        let [symbol, action, tenant, account, key, rest @ ..] = fields.as_slice() else {
            return Err("bad journal order");
        };
        let key = crate::number(key)?;
        self.used.insert((sender.into(), crate::number(cl)?));
        self.bindings
            .entry(sender.into())
            .or_insert_with(|| format!("TRADE {tenant} {account}"));
        if matches!(*action, "NEW" | "STOP") {
            let [side, n, ..] = rest else {
                return Err("bad journal order");
            };
            self.next = self.next.max(key);
            self.tickets.insert(
                key,
                Ticket {
                    symbol: symbol.to_string(),
                    id: key,
                    client: cl.to_owned(),
                    side: if *side == "BUY" { "1" } else { "2" }.into(),
                    total: crate::number(n)?,
                    cum: 0,
                    value: 0,
                    participant: sender.into(),
                    stop: *action == "STOP",
                    status: '0',
                    prior: String::new(),
                },
            );
        } else {
            let t = self.tickets.get_mut(&key).ok_or("missing FIX order")?;
            if *action == "AMENDSTOP" {
                t.total = crate::number(rest[1])?;
            }
            t.prior = std::mem::replace(&mut t.client, cl.into());
        }
        Ok(())
    }
    pub fn record(&mut self, id: u64, event: &str) {
        if let Some(ticket) = self.tickets.get_mut(&id) {
            if let Some(msg) = ticket.execution(event) {
                let reports = self.reports.entry(ticket.participant.clone()).or_default();
                reports.push(format!("{msg}|9003={}", reports.len() + 1));
            }
        }
    }
    pub fn restore(&mut self, sender: &str, record: &str) -> Result<(), &'static str> {
        let link = self.links.entry(sender.into()).or_default();
        let parts = record.split_whitespace().collect::<Vec<_>>();
        let parse = crate::number;
        match parts.as_slice() {
            ["@BIND", ..] => {
                self.bindings.insert(sender.into(), record[6..].to_string());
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
                if let Some(cursor) = report_index(msg) {
                    link.delivered = cursor
                } else if msg.starts_with("8|")
                    && !msg.contains("|150=I|")
                    && !msg.contains("|150=8|")
                {
                    link.delivered += 1
                }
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
            state
                .persist(ms, &format!("@SESSION {} {record}", self.profile.name))
                .map_err(io::Error::other)?;
        }
        Ok(())
    }

    fn push(&mut self, s: &mut TcpStream, msg: String) -> io::Result<()> {
        self.tx += 1;
        let wire = frame(&self.profile.name, self.tx, &msg, None);
        let ts = wire
            .split('\x01')
            .find_map(|x| x.strip_prefix("52="))
            .unwrap()
            .to_string();
        self.save(&format!("@SENT {} {} {}", self.tx, ts, msg))?;
        if let Some(index) = report_index(&msg) {
            self.delivered = index;
        }
        self.sent.push_back((self.tx, msg, ts));
        if self.sent.len() > 4096 {
            self.sent.pop_front();
        }
        s.write_all(wire.as_bytes())
    }
    fn poll(&mut self, v: &Venue) -> Vec<String> {
        let mut out = vec![];
        if let Some(reports) = v.recovery.reports.get(&self.profile.source) {
            out.extend(reports.iter().skip(self.delivered).take(256).cloned());
        }
        for (request, sub) in &mut self.subscriptions {
            if let Some(msg) = sub.update(request, v) {
                out.push(msg)
            }
        }
        out
    }
    fn order(&mut self, f: &Fields, v: &mut Venue) -> Result<Vec<String>, &'static str> {
        if self.profile.source != self.profile.name {
            return Err("read-only drop copy");
        }
        if get(f, 35) == "V" {
            return self.market_data(f, v);
        }
        let participant = &self.profile.name;
        let owner = &self.profile.owner;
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
            let t = v
                .recovery
                .tickets
                .values()
                .find(|t| &t.participant == participant && t.client == cl && t.symbol == symbol)
                .ok_or("unknown order")?;
            return Ok(vec![t.report('I', &format!("STATUS-{}", self.rx), "")]);
        }
        if v.recovery.used.contains(&(participant.clone(), id)) {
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
            let mut key = id + (1 << 62);
            if v.recovery.tickets.contains_key(&key) {
                key = v.recovery.next + 1;
                if key >= 1 << 63 {
                    key = 1 << 62;
                    while v.recovery.tickets.contains_key(&key) {
                        key += 1;
                    }
                }
            }
            key
        } else {
            v.recovery
                .tickets
                .values()
                .find(|t| {
                    &t.participant == participant
                        && t.client == old
                        && t.symbol == symbol
                        && t.side == get(f, 54)
                })
                .ok_or("unknown original")?
                .id
        };
        let typ = get(f, 40);
        let tif = get(f, 59);
        let cmd = match kind {
            "F" => format!("CANCEL {owner} {key}"),
            "D" | "G" if matches!(typ, "3" | "4") && matches!(tif, "" | "0") => {
                let action = if kind == "D" { "STOP" } else { "AMENDSTOP" };
                let mode = if typ == "3" { "MARKET" } else { "LIMIT" };
                let trigger = get(f, 99);
                if trigger.is_empty() || p.is_empty() || n.is_empty() {
                    return Err("stop requires quantity, trigger and protection");
                }
                format!("{action} {owner} {key} {side} {n} {trigger} {p} {mode}")
            }
            "D" | "G" => {
                if n.is_empty() || p.is_empty() {
                    return Err("missing quantity or price");
                }
                let policy = match (typ, tif) {
                    ("2", "" | "0") => "DAY".to_string(),
                    ("2", "1") => "GTC".into(),
                    ("2", "2") => "OPG".into(),
                    ("2", "3") => "IOC".into(),
                    ("2", "4") => "FOK".into(),
                    ("2", "6") => format!("GTD {}", crate::number(get(f, 9004))?),
                    ("2", "7") => "CLS".into(),
                    ("1", "3" | "4") if kind == "D" => {
                        if tif == "3" {
                            "MARKET IOC".into()
                        } else {
                            "MARKET FOK".into()
                        }
                    }
                    _ => return Err("unsupported order type or TIF"),
                };
                if kind == "D" {
                    format!("NEW {owner} {key} {side} {n} {p} {policy}")
                } else {
                    format!("REPLACE {owner} {key} {n} {p} {policy}")
                }
            }
            _ => return Err("unsupported request"),
        };
        v.dispatch(&format!("@SESSION {participant} @FIX {cl} {symbol} {cmd}"))?;
        if kind == "D" && self.cancel_on_exit {
            self.cleanup.push(format!("{symbol} CANCEL {owner} {key}"));
        }
        Ok(vec![])
    }
}
fn reject(f: &Fields, reason: &str, link: &Link, v: &Venue) -> String {
    let cl = get(f, 11);
    match get(f, 35) {
        "V" => format!("Y|262={}|281=0|58={reason}", get(f, 262)),
        "F" | "G" => format!(
            "9|37=NONE|11={cl}|41={}|39={}|434={}|102=99|58={reason}",
            get(f, 41),
            v.recovery
                .tickets
                .values()
                .find(|t| t.participant == link.profile.name && t.client == get(f, 41))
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
fn connection(
    s: &mut TcpStream,
    venue: &Shared,
    link: &mut Link,
    mut data: Vec<u8>,
) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_millis(40)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut first = true;
    link.subscriptions.clear();
    let mut input = [0; 4096];
    let mut on = false;
    let mut last = Instant::now();
    let mut beat = last;
    let mut interval = Duration::from_secs(10);
    let mut tested = false;
    loop {
        if first {
            first = false
        } else {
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
        }
        while let Some(f) = parse(&mut data)? {
            if get(&f, 49) != link.profile.name {
                return Err(invalid());
            }
            let k = get(&f, 35);
            let seq = get(&f, 34).parse::<u64>().map_err(|_| invalid())?;
            if !on {
                if k != "A" || get(&f, 98) != "0" {
                    return Err(invalid());
                }
                link.cancel_on_exit = match get(&f, 9005) {
                    "" | "N" => false,
                    "Y" => true,
                    _ => return Err(invalid()),
                };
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
                link.push(s, format!("2|7={}|16=0", link.rx + 1))?;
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
                    venue
                        .lock()
                        .unwrap()
                        .recovery
                        .online
                        .insert(link.profile.name.clone());
                    on = true;
                    link.push(
                        s,
                        format!(
                            "A|98=0|108={secs}{}",
                            if get(&f, 141) == "Y" { "|141=Y" } else { "" }
                        ),
                    )?
                }
                "0" => (),
                "1" => link.push(s, format!("0|112={}", get(&f, 112)))?,
                "5" => return link.push(s, "5".into()),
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
                        return link.push(s, "5|58=Resend unavailable".into());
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
                                frame(
                                    &link.profile.name,
                                    next,
                                    &format!("4|123=Y|36={n}"),
                                    Some(ts),
                                )
                                .as_bytes(),
                            )?
                        }
                        s.write_all(frame(&link.profile.name, *n, msg, Some(ts)).as_bytes())?;
                        next = n + 1;
                    }
                    if next <= to {
                        s.write_all(
                            frame(
                                &link.profile.name,
                                next,
                                &format!("4|123=Y|36={}", to + 1),
                                Some(&utc()),
                            )
                            .as_bytes(),
                        )?
                    }
                }
                _ => {
                    let responses = {
                        let mut v = venue.lock().unwrap();
                        if v.failed {
                            return Err(io::Error::other("journal failed"));
                        }
                        let mut out = vec![];
                        match link.order(&f, &mut v) {
                            Ok(mut msgs) => out.append(&mut msgs),
                            Err(e) => out.push(reject(&f, e, link, &v)),
                        }
                        out.extend(link.poll(&v));
                        out
                    };
                    link.save(&format!("@RX {seq}"))?;
                    for msg in responses {
                        link.push(s, msg)?
                    }
                }
            }
        }
        if last.elapsed() > interval * 2 {
            return Err(io::Error::other("heartbeat timeout"));
        }
        if on {
            if last.elapsed() > interval && !tested {
                link.push(s, "1|112=SIMX".into())?;
                tested = true
            }
            if beat.elapsed() >= interval {
                link.push(s, "0".into())?;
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
                link.push(s, msg)?
            }
        }
    }
}
pub fn start(venue: Shared, require_keys: bool) -> io::Result<()> {
    sessions::start(venue, require_keys)
}

use crate::{
    market::{Market, Result},
    number,
};
use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    time::Instant,
};
pub const CONFIG: &str = include_str!("../listings.txt");
pub struct Venue {
    pub recovery: crate::fix::Recovery,
    pub markets: BTreeMap<String, Market>,
    pub default: String,
    start: Instant,
    base: u64,
    pub paused: bool,
    pub delay: u64,
    journal: Option<File>,
    pub failed: bool,
}
fn checksum(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325u64, |h, x| {
        (h ^ u64::from(x)).wrapping_mul(1099511628211)
    })
}
impl Venue {
    pub fn load(config: &str, default: &str, auto: bool, path: Option<&str>) -> Result<Self> {
        let mut markets = BTreeMap::new();
        for line in config.lines() {
            let parts = line.split_whitespace().collect::<Vec<_>>();
            let Some((symbol, fields)) = parts.split_first() else {
                continue;
            };
            if symbol.starts_with('#') {
                continue;
            }
            if matches!(
                *symbol,
                "STOP"
                    | "NEW"
                    | "CANCEL"
                    | "REPLACE"
                    | "ORDER"
                    | "AUTO"
                    | "WATCH"
                    | "DELAY"
                    | "STEP"
            ) || symbol.len() > 12
                || !symbol.bytes().all(|c| c.is_ascii_uppercase())
                || markets
                    .insert(symbol.to_string(), Market::new(fields, auto)?)
                    .is_some()
            {
                return Err("invalid or duplicate symbol");
            }
        }
        if !markets.contains_key(default) {
            return Err("unknown default symbol");
        }
        let mut v = Self {
            recovery: Default::default(),
            markets,
            default: default.into(),
            start: Instant::now(),
            base: 0,
            paused: false,
            delay: 0,
            journal: None,
            failed: false,
        };
        if let Some(path) = path {
            let mut file = OpenOptions::new()
                .create(true)
                .read(true)
                .append(true)
                .open(path)
                .map_err(|_| "cannot open journal")?;
            let header = format!("SIMX1 {} {default} {auto}", checksum(config));
            let mut input = BufReader::new(&file);
            let mut line = String::new();
            if input.read_line(&mut line).map_err(|_| "journal read")? == 0 {
                writeln!(file, "{header}").map_err(|_| "journal header")?
            } else if line != format!("{header}\n") {
                return Err("journal configuration mismatch");
            } else {
                loop {
                    line.clear();
                    if input.read_line(&mut line).map_err(|_| "journal read")? == 0 {
                        break;
                    }
                    let (hash, body) = line
                        .strip_suffix('\n')
                        .and_then(|s| s.split_once(' '))
                        .ok_or("truncated journal")?;
                    if number(hash)? != checksum(body) {
                        return Err("journal checksum mismatch");
                    }
                    let (ts, cmd) = body.split_once(' ').ok_or("bad journal")?;
                    let ms = number(ts)?;
                    if ms < v.base {
                        return Err("journal time reversal");
                    }
                    v.base = ms;
                    if cmd.starts_with('@') {
                        v.recovery.restore(cmd)?;
                    }
                    if let Some(inner) = cmd
                        .strip_prefix("@FIX ")
                        .and_then(|s| s.split_once(' '))
                        .map(|(_, inner)| inner)
                    {
                        v.change(ms, inner)?;
                    } else if !cmd.starts_with('@') {
                        v.change(ms, cmd)?;
                    }
                }
            }
            v.journal = Some(file);
        }
        v.start = Instant::now();
        Ok(v)
    }
    pub fn set_scenario_time(&mut self, ms: u64) {
        self.base = ms;
    }
    pub fn time(&self) -> u64 {
        self.base
            + if self.paused {
                0
            } else {
                self.start.elapsed().as_millis() as u64
            }
    }
    pub fn split<'a>(&'a self, line: &'a str) -> (&'a str, &'a str) {
        if let Some((s, req)) = line.split_once(' ') {
            if self.markets.contains_key(s) {
                return (s, req);
            }
        }
        (&self.default, line)
    }
    fn change(&mut self, ms: u64, line: &str) -> Result<String> {
        let parts = line.split_whitespace().collect::<Vec<_>>();
        match parts.as_slice() {
            ["PAUSE"] => {
                self.base = ms;
                self.paused = true
            }
            ["PLAY"] => {
                self.base = ms;
                self.start = Instant::now();
                self.paused = false
            }
            ["STEP", n] if self.paused => {
                let delta = number(n)?;
                if delta > 86400000 {
                    return Err("step exceeds one day");
                }
                self.base = ms + delta
            }
            ["DELAY", n] => {
                let delay = number(n)?;
                if delay > 5000 {
                    return Err("delay exceeds 5000ms");
                }
                self.delay = delay
            }
            _ => {
                let (symbol, req) = self.split(line);
                let key = symbol.to_owned();
                let req = req.to_owned();
                let args = req.split_whitespace().collect::<Vec<_>>();
                return self.markets.get_mut(&key).unwrap().apply(ms, &args);
            }
        }
        Ok(line.into())
    }
    pub fn dispatch(&mut self, line: &str) -> Result<String> {
        if self.failed {
            return Err("journal failed; restart required");
        }
        let ms = self.time();
        match line {
            "PING" => return Ok("PONG".into()),
            "STATUS" => {
                return Ok(format!(
                    "ms={ms} paused={} delay={} symbols={}",
                    self.paused,
                    self.delay,
                    self.markets.keys().cloned().collect::<Vec<_>>().join(",")
                ))
            }
            _ => (),
        }
        let (symbol, req) = self.split(line);
        if let Some(s) = self.markets[symbol].query(&req.split_whitespace().collect::<Vec<_>>()) {
            return Ok(s);
        }
        let actual = if let Some(inner) = line.strip_prefix("@FIX ") {
            inner.split_once(' ').ok_or("bad envelope")?.1
        } else {
            line
        };
        let response = self.change(ms, actual)?;
        self.persist(ms, line)?;
        Ok(response)
    }
    pub fn persist(&mut self, ms: u64, line: &str) -> Result<()> {
        if self.failed {
            return Err("journal failed");
        }
        if let Some(f) = &mut self.journal {
            let body = format!("{ms} {line}");
            if writeln!(f, "{} {body}", checksum(&body))
                .and_then(|_| f.sync_data())
                .is_err()
            {
                self.failed = true;
                return Err("journal failed; restart required");
            }
        }
        Ok(())
    }
    pub fn request(&mut self, line: &str) -> String {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.starts_with('@') {
            return "ERR reserved command".into();
        }
        let (_, req) = self.split(&line);
        let args = req.split_whitespace().collect::<Vec<_>>();
        if matches!(args.first(), Some(&"NEW" | &"CANCEL" | &"REPLACE"))
            && args
                .get(3)
                .and_then(|id| id.parse::<u64>().ok())
                .is_some_and(|id| id >= 1 << 62)
        {
            return "ERR reserved order id".into();
        }
        match self.dispatch(&line) {
            Ok(s) => format!("OK {s}"),
            Err(e) => format!("ERR {e}"),
        }
    }
    pub fn pulse(&mut self) {
        if self.paused || self.failed {
            return;
        }
        let active = self
            .markets
            .iter()
            .filter(|(_, m)| m.auto && m.state == "OPEN")
            .map(|(s, _)| s.clone())
            .collect::<Vec<_>>();
        for symbol in active {
            if let Err(e) = self.dispatch(&format!("{symbol} TICK")) {
                eprintln!("{e}");
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_venue() -> Venue {
        Venue::load(CONFIG, "ALP", false, None).unwrap()
    }
    #[test]
    fn isolation_and_controls() {
        let mut v = test_venue();
        for cmd in [
            "PAUSE",
            "STEP 60000",
            "ALP NEW 1 1 1 BUY 10 10.01 DAY",
            "BET NEW 2 2 1 SELL 30 10 DAY",
            "BET HALT",
        ] {
            assert!(v.request(cmd).starts_with("OK"))
        }
        assert!(v.request("BET NEW 1 1 2 BUY 10 10 DAY").starts_with("ERR"));
        assert!(v.request("BET CANCEL 2 2 1").contains("USER"));
        assert!(v.request("ALP DEPTH").contains("10@10.01"));
        assert!(v.request("ALP CLOSE").contains("EXPIRE"));
        assert!(v.request("ALP TICK").starts_with("ERR"));
        assert_eq!(v.request("ALP OPEN"), "OK OPEN");
        assert_eq!(v.request("ALP DEPTH"), "OK Buy [] Sell []");
        assert_eq!(v.request("BET RESUME"), "OK RESUME");
    }
    #[test]
    fn validate_orders() {
        let mut v = test_venue();
        for cmd in [
            "BET NEW 1 1 1 BUY 10 10.01 DAY",
            "NEW 1 2 1 BUY 1000001 10 DAY",
            "NEW 2 2 2 BUY 1 0.01 DAY",
            "NEW 0 1 3 BUY 1 10 DAY",
            "NEW 1 1 9223372036854775808 BUY 1 10 DAY",
        ] {
            assert!(v.request(cmd).starts_with("ERR"))
        }
        assert!(Venue::load("X 0 1 1 1 2 3 1", "X", true, None).is_err());
    }
    #[test]
    fn bounded_deterministic_liquidity() {
        let mut a = test_venue();
        let mut b = test_venue();
        for _ in 0..1030 {
            assert_eq!(a.change(0, "TICK"), b.change(0, "TICK"));
        }
        let m = &a.markets["ALP"];
        assert_eq!(m.snapshot(), b.markets["ALP"].snapshot());
        assert_eq!(m.feed.len(), 1024);
        assert_eq!(m.trades.len(), 100);
        assert!(m.history.is_empty());
        assert!(a.request("BARS").contains("VOL="));
        a.request("AUTO OFF");
        assert_eq!(a.request("DEPTH"), "OK Buy [] Sell []");
    }
    #[test]
    fn recover_and_reject_corruption() {
        let path = std::env::temp_dir().join(format!("simx-{}.journal", std::process::id()));
        let name = path.to_str().unwrap();
        let mut v = Venue::load(CONFIG, "ALP", false, Some(name)).unwrap();
        for cmd in [
            "PAUSE",
            "TICK",
            "STEP 42",
            "BET NEW 1 1 42 BUY 10 10 DAY",
            "BET HALT",
        ] {
            assert!(v.request(cmd).starts_with("OK"))
        }
        let expected = [
            v.request("QUOTE"),
            v.request("BET QUOTE"),
            v.request("TRADES"),
        ];
        drop(v);
        let mut v = Venue::load(CONFIG, "ALP", false, Some(name)).unwrap();
        assert_eq!(
            expected,
            [
                v.request("QUOTE"),
                v.request("BET QUOTE"),
                v.request("TRADES")
            ]
        );
        assert!(v.paused);
        drop(v);
        assert!(Venue::load(CONFIG, "ALP", true, Some(name)).is_err());
        let mut f = OpenOptions::new().append(true).open(name).unwrap();
        writeln!(f, "0 42 TICK").unwrap();
        drop(f);
        assert!(Venue::load(CONFIG, "ALP", false, Some(name)).is_err());
        std::fs::remove_file(path).unwrap()
    }
}
#[test]
fn opening_auction() {
    let mut v = Venue::load(CONFIG, "ALP", false, None).unwrap();
    for cmd in [
        "AUCTION",
        "NEW 1 1 1 BUY 100 11 DAY",
        "NEW 2 2 2 SELL 30 9 DAY",
        "NEW 2 2 3 SELL 90 10 DAY",
    ] {
        assert!(v.request(cmd).starts_with("OK"))
    }
    assert!(v.request("NEW 1 1 4 SELL 1 10 DAY").starts_with("ERR"));
    assert!(v.request("NEW 3 3 5 BUY 1 10 IOC").starts_with("ERR"));
    assert_eq!(v.request("TRADES"), "OK ");
    assert_eq!(v.request("INDICATIVE"), "OK 100@10.00");
    assert_eq!(v.request("UNCROSS").matches("10.00").count(), 2);
    assert_eq!(v.request("DEPTH"), "OK Buy [] Sell [20@10.00]");
}
#[test]
fn stops_and_expiry() {
    let mut v = Venue::load(CONFIG, "ALP", false, None).unwrap();
    assert!(v.request("STOP 1 1 1 BUY 20 10 11 MARKET").contains("STOP"));
    assert!(v.request("NEW 1 1 1 BUY 20 10 DAY").starts_with("ERR"));
    assert!(v.request("NEW 2 2 2 SELL 50 10 DAY").contains("REST"));
    let out = v.request("NEW 3 3 3 BUY 10 10 DAY");
    assert!(out.contains("TRIGGER"));
    assert_eq!(v.request("DEPTH"), "OK Buy [] Sell [20@10.00]");
    assert!(v.request("STOP 1 1 4 SELL 10 9 8 LIMIT").contains("STOP"));
    assert!(v.request("CANCEL 2 1 4").starts_with("ERR"));
    assert!(v.request("CANCEL 1 1 4").contains("CANCEL"));
    v.request("STOP 1 1 5 SELL 10 9 8 LIMIT");
    assert!(v.request("CLOSE").contains("EXPIRE 5"));
}

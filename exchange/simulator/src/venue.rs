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
pub const CONFIG: &str = include_str!("../../../shared/listings.txt");
pub struct Venue {
    pub schedule: crate::timetable::Schedule,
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
        Self::open(config, default, auto, path, false)
    }
    pub fn export(config: &str, path: &str) -> Result<()> {
        let file = File::open(path).map_err(|_| "cannot read journal")?;
        let mut header = String::new();
        BufReader::new(file)
            .read_line(&mut header)
            .map_err(|_| "journal header")?;
        let fields = header.split_whitespace().collect::<Vec<_>>();
        let ["SIMX1", _, default, flag] = fields.as_slice() else {
            return Err("invalid journal header");
        };
        let venue = Self::open(
            config,
            default,
            flag.parse().map_err(|_| "invalid journal mode")?,
            Some(path),
            true,
        )?;
        let mut csv = std::io::BufWriter::new(std::io::stdout().lock());
        writeln!(
            csv,
            "symbol,match_id,virtual_ms,event_sequence,order_a,order_b,shares,price"
        )
        .map_err(|_| "CSV write")?;
        for (symbol, market) in venue.markets {
            for event in market.export.unwrap_or_default() {
                let f = event.split_whitespace().collect::<Vec<_>>();
                writeln!(
                    csv,
                    "{symbol},{},{},{},{},{},{},{}",
                    f[3], f[1], f[0], f[4], f[5], f[6], f[7]
                )
                .map_err(|_| "CSV write")?;
            }
        }
        csv.flush().map_err(|_| "CSV flush")
    }
    fn open(
        config: &str,
        default: &str,
        auto: bool,
        path: Option<&str>,
        read_only: bool,
    ) -> Result<Self> {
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
                "AT" | "UNSCHEDULE"
                    | "VENUE"
                    | "AMENDSTOP"
                    | "LIMITS"
                    | "STP"
                    | "GROUP"
                    | "KILL"
                    | "ENABLE"
                    | "MASSCANCEL"
                    | "AUCTION"
                    | "AUTH"
                    | "COD"
                    | "STOP"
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
            schedule: Default::default(),
            markets,
            default: default.into(),
            start: Instant::now(),
            base: 0,
            paused: false,
            delay: 0,
            journal: None,
            failed: false,
        };
        if read_only {
            for m in v.markets.values_mut() {
                m.export = Some(Vec::new())
            }
        }
        if let Some(path) = path {
            let mut file = OpenOptions::new()
                .create(!read_only)
                .read(true)
                .append(!read_only)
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
                    v.apply_record(ms, cmd)?;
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
    pub(crate) fn change(&mut self, ms: u64, line: &str) -> Result<String> {
        let parts = line.split_whitespace().collect::<Vec<_>>();
        match parts.as_slice() {
            ["AT", at, symbol, args @ ..] => return self.schedule_action(ms, at, symbol, args),
            ["UNSCHEDULE", id] => self.schedule.remove(number(id)?)?,
            ["SWEEP"] => self.advance(ms),
            ["VENUE", op @ ("KILL" | "ENABLE" | "MASSCANCEL"), who] => {
                if *who != "ALL" && number(who)? == 0 {
                    return Err("reserved tenant");
                }
                let mut results = vec![];
                for (symbol, market) in &mut self.markets {
                    results.push(format!("{symbol} {}", market.apply(ms, &[op, who], true)?));
                }
                return Ok(results.join(" | "));
            }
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
                self.base = ms.checked_add(delta).ok_or("time overflow")?;
                self.advance(self.base);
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
                return self.markets.get_mut(&key).unwrap().apply(ms, &args, false);
            }
        }
        Ok(line.into())
    }
    // One transition path for live traffic and replay. Generate reports at
    // execution time, even if a broker or its drop-copy socket is offline.
    fn apply_record(&mut self, ms: u64, record: &str) -> Result<String> {
        let (sender, cmd) = crate::fix::unwrap_session(record)?;
        let result = if cmd == "@PULSE" {
            for market in self.markets.values_mut().filter(|m| m.automatic()) {
                market.apply(ms, &["TICK"], false)?;
            }
            String::new()
        } else if let Some(inner) = cmd.strip_prefix("@FIX ") {
            let (cl, order) = inner.split_once(' ').ok_or("bad envelope")?;
            let result = self.change(ms, order)?;
            self.recovery.register(sender, cl, order)?;
            result
        } else if cmd.starts_with('@') {
            self.recovery.restore(sender, cmd)?;
            return Ok(String::new());
        } else {
            self.change(ms, cmd)?
        };
        for market in self.markets.values_mut() {
            for (id, event) in market.fix_events.drain(..) {
                self.recovery.record(id, &event);
            }
        }
        Ok(result)
    }
    pub fn sweep(&mut self, ms: u64) -> Result<()> {
        if self.schedule.due(ms) || self.markets.values().any(|m| m.due(ms)) {
            self.apply_record(ms, "SWEEP")?;
            self.persist(ms, "SWEEP")?;
        }
        Ok(())
    }
    pub fn dispatch(&mut self, line: &str) -> Result<String> {
        if self.failed {
            return Err("journal failed; restart required");
        }
        let ms = self.time();
        self.sweep(ms)?;
        match line {
            "PING" => return Ok("PONG".into()),
            "SCHEDULE" => return Ok(self.schedule.list()),
            "SCHEDULELOG" => return Ok(self.schedule.history()),
            "SESSIONS" => return Ok(self.recovery.sessions()),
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
        let response = self.apply_record(ms, line)?;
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
        if matches!(
            args.first(),
            Some(&"NEW" | &"CANCEL" | &"REPLACE" | &"STOP" | &"AMENDSTOP")
        ) && args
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
        // A single timestamp and journal transition for the whole simulated feed.
        if self.markets.values().any(|m| m.automatic()) {
            if let Err(e) = self.dispatch("@PULSE") {
                self.failed = true;
                eprintln!("automatic batch failed: {e}");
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

#[cfg(test)]
mod exchange_checks {
    use super::*;
    fn session() -> Venue {
        let mut v = Venue::load(CONFIG, "ALP", false, None).unwrap();
        v.paused = true;
        v
    }
    fn ok(v: &mut Venue, cmd: &str) -> String {
        let r = v.request(cmd);
        assert!(r.starts_with("OK "), "{cmd}: {r}");
        r
    }
    fn reject(v: &mut Venue, cmd: &str) {
        let r = v.request(cmd);
        assert!(r.starts_with("ERR "), "{cmd}: {r}")
    }
    #[test]
    fn expiry_and_rollover() {
        let mut v = session();
        for cmd in [
            "NEW 1 1 1 BUY 10 10 LIMIT GTC",
            "NEW 1 1 2 BUY 10 9 GTD 500",
            "NEW 1 1 3 BUY 10 8 GTT 100",
            "NEW 1 1 4 BUY 10 7 DAY",
            "STEP 99",
        ] {
            ok(&mut v, cmd);
        }
        assert!(ok(&mut v, "DEPTH").contains("10@8.00"));
        ok(&mut v, "STEP 1");
        assert!(ok(&mut v, "ORDER 3").contains("100 EXPIRE"));
        reject(&mut v, "NEW 1 1 5 BUY 10 10 GTT 100");
        ok(&mut v, "CLOSE");
        assert_eq!(ok(&mut v, "DEPTH"), "OK Buy [10@10.00, 10@9.00] Sell []");
        ok(&mut v, "STEP 400");
        ok(&mut v, "OPEN");
        assert!(ok(&mut v, "NEW 2 2 6 SELL 10 10 MARKET FOK").contains("TRADE"));
        reject(&mut v, "NEW 2 2 7 BUY 10 10 MARKET DAY");
    }
    #[test]
    fn amendment_loses_priority_and_removes_deadline() {
        let mut v = session();
        for cmd in [
            "NEW 1 1 1 BUY 50 10 GTD 30",
            "NEW 2 2 2 BUY 50 10 DAY",
            "REPLACE 1 1 1 50 10 GTC",
            "STEP 30",
        ] {
            ok(&mut v, cmd);
        }
        assert!(ok(&mut v, "NEW 3 3 3 SELL 60 10 DAY").contains("TRADE 1 2 3 50"));
        reject(&mut v, "REPLACE 1 1 1 10 10 DAY");
        reject(&mut v, "REPLACE 1 1 1 60 10 MARKET IOC");
        assert_eq!(ok(&mut v, "DEPTH"), "OK Buy [40@10.00] Sell []");
        assert!(ok(&mut v, "REPLACE 1 1 1 30 10 IOC").contains("CANCEL 1 20"));
    }
    #[test]
    fn auction_only() {
        let mut v = session();
        for (phase, tif, other) in [("OPEN", "OPG", "CLS"), ("CLOSE", "CLS", "OPG")] {
            let id = if phase == "OPEN" { 1 } else { 2 };
            let cmd = format!("NEW 1 1 {id} BUY 10 10 {tif}");
            reject(&mut v, &cmd);
            ok(&mut v, &format!("AUCTION {phase}"));
            reject(&mut v, &cmd.replace(tif, other));
            ok(&mut v, &cmd);
            reject(&mut v, "CLOSE");
            assert!(ok(&mut v, "UNCROSS").contains("EXPIRE"));
            assert_eq!(ok(&mut v, "DEPTH"), "OK Buy [] Sell []");
        }
    }
    #[test]
    fn stop_amendment_preserves_original_on_rejection() {
        let mut v = session();
        ok(&mut v, "STOP 1 1 1 BUY 40 11 12 LIMIT");
        reject(&mut v, "AMENDSTOP 1 2 1 BUY 10 10 11 LIMIT");
        reject(&mut v, "AMENDSTOP 1 1 1 SELL 10 10 11 LIMIT");
        assert!(ok(&mut v, "STOPS").contains("40 trigger=11.00"));
        ok(&mut v, "AMENDSTOP 1 1 1 BUY 10 10 11 LIMIT");
        ok(&mut v, "NEW 2 2 2 SELL 20 10 DAY");
        assert!(ok(&mut v, "NEW 3 3 3 BUY 10 10 DAY").contains("TRIGGER 1"));
        assert_eq!(ok(&mut v, "DEPTH"), "OK Buy [] Sell []");
    }
    #[test]
    fn emergency_scope_is_layered() {
        let mut v = session();
        for cmd in [
            "ALP NEW 1 1 1 SELL 10 10 DAY",
            "ALP STOP 1 2 2 BUY 1 12 13 MARKET",
            "BET NEW 1 1 1 BUY 5 10 GTC",
            "BET NEW 2 2 2 BUY 2 9 DAY",
            "ALP KILL 1",
            "VENUE KILL 1",
        ] {
            ok(&mut v, cmd);
        }
        assert_eq!(ok(&mut v, "ALP STOPS"), "OK ");
        assert_eq!(ok(&mut v, "BET DEPTH"), "OK Buy [2@9.00] Sell []");
        ok(&mut v, "VENUE ENABLE 1");
        reject(&mut v, "ALP NEW 1 1 3 BUY 10 10 DAY");
        ok(&mut v, "VENUE KILL ALL");
        ok(&mut v, "ALP ENABLE ALL");
        reject(&mut v, "ALP TICK");
        reject(&mut v, "BET NEW 2 1 3 BUY 1 10 DAY");
        ok(&mut v, "VENUE ENABLE ALL");
        ok(&mut v, "BET NEW 2 1 3 BUY 1 10 DAY");
    }
    #[test]
    fn stp_groups_and_modes() {
        for (mode, depth) in [
            ("INCOMING", "Buy [] Sell [5@10.00]"),
            ("BOTH", "Buy [] Sell []"),
            ("RESTING", "Buy [8@10.00] Sell []"),
            ("DECREMENT", "Buy [3@10.00] Sell []"),
        ] {
            let mut v = session();
            ok(&mut v, &format!("STP {mode}"));
            for cmd in [
                "GROUP 1 1 7",
                "GROUP 1 2 7",
                "NEW 1 1 1 SELL 5 10 DAY",
                "NEW 1 2 2 BUY 8 10 DAY",
            ] {
                ok(&mut v, cmd);
            }
            assert_eq!(ok(&mut v, "TRADES"), "OK ");
            assert_eq!(ok(&mut v, "DEPTH"), format!("OK {depth}"));
        }
    }
    #[test]
    fn fok_preflight_never_removes_liquidity_on_failure() {
        let mut v = session();
        for cmd in [
            "STP RESTING",
            "NEW 1 1 1 SELL 10 10 DAY",
            "NEW 2 2 2 SELL 5 10 DAY",
            "NEW 1 1 3 BUY 6 10 FOK",
        ] {
            ok(&mut v, cmd);
        }
        assert!(ok(&mut v, "DEPTH").contains("15@10.00"));
        let r = ok(&mut v, "NEW 1 1 4 BUY 5 10 FOK");
        assert!(r.contains("CANCEL 1 10 SELF") && r.contains("TRADE 1 2 4 5"));
    }
    #[test]
    fn suspension_and_limits() {
        let mut v = session();
        ok(&mut v, "LIMITS 10000 1 2 0 100 0");
        reject(&mut v, "NEW 1 1 1 BUY 11 10 DAY");
        reject(&mut v, "NEW 1 1 1 BUY 1 10.11 DAY");
        ok(&mut v, "NEW 1 1 1 BUY 10 10 DAY");
        reject(&mut v, "NEW 1 2 2 BUY 1 10 DAY");
        ok(&mut v, "REPLACE 1 1 1 5 10");
        reject(&mut v, "REPLACE 1 1 1 4 10");
        ok(&mut v, "STEP 1000");
        ok(&mut v, "REPLACE 1 1 1 4 10");
        ok(&mut v, "SUSPEND");
        reject(&mut v, "REPLACE 1 1 1 3 10");
        ok(&mut v, "CANCEL 1 1 1");
        ok(&mut v, "UNSUSPEND");
        ok(&mut v, "LIMITS 0 0 0 3 0 0");
        reject(&mut v, "NEW 1 2 3 BUY 1 10 DAY");
    }
    #[test]
    fn volatility_pause() {
        let mut v = session();
        ok(&mut v, "LIMITS 0 0 0 0 0 500");
        ok(&mut v, "NEW 1 1 1 SELL 5 10.50 DAY");
        assert!(ok(&mut v, "NEW 2 2 2 BUY 5 11 DAY").contains("BREAKER"));
        assert!(ok(&mut v, "QUOTE").contains("AUCTION"));
        reject(&mut v, "TICK");
        ok(&mut v, "UNCROSS");
        ok(&mut v, "LIMITS 0 0 0 0 100 0");
        reject(&mut v, "NEW 3 3 3 BUY 10 10 DAY");
    }
}

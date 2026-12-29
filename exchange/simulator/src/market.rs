#[path = "controls.rs"]
mod controls;
use crate::{command, number, qty};
use std::collections::{BTreeMap, VecDeque};
use titan_domain::*;
use titan_matching::*;
pub type Result<T> = std::result::Result<T, &'static str>;
const BOT: u64 = 1 << 63;
const MAKER: Owner = Owner(Tenant(0), Account(1));
fn price(c: u64) -> String {
    format!("{}.{:02}", c / 100, c % 100)
}
#[derive(Default)]
struct Stats {
    open: u64,
    high: u64,
    low: u64,
    last: u64,
    volume: u128,
    value: u128,
}
impl Stats {
    fn trade(&mut self, p: u64, n: u64) {
        if self.last == 0 {
            self.open = p;
            self.low = p
        }
        self.high = self.high.max(p);
        self.low = self.low.min(p);
        self.last = p;
        self.volume += n as u128;
        self.value += u128::from(n) * u128::from(p);
    }
    fn show(&self) -> String {
        format!(
            "O={} H={} L={} LAST={} VOL={} VWAP={}",
            price(self.open),
            price(self.high),
            price(self.low),
            price(self.last),
            self.volume,
            price(self.value.checked_div(self.volume).unwrap_or_default() as u64)
        )
    }
}
pub struct Market {
    controls: controls::Controls,
    stops: VecDeque<(Order, Price)>,
    pub book: Book,
    pub state: &'static str,
    tick: u64,
    lot: u32,
    max: u32,
    low: u64,
    high: u64,
    mid: u64,
    seed: u64,
    next: u64,
    pub auto: bool,
    stats: Stats,
    bars: VecDeque<(u64, Stats)>,
    pub trades: VecDeque<String>,
    pub export: Option<Vec<String>>,
    pub seq: u64,
    pub feed: VecDeque<(u64, String)>,
    pub fix_events: Vec<(u64, String)>,
    pub history: BTreeMap<u64, Vec<String>>,
}
impl Market {
    // Absolute bars keep volume accurate when FIX coalesces multiple trades.
    pub fn md_summary(&self, count: usize) -> String {
        let mut out = format!("|9011={}", self.state);
        for (min, b) in self.bars.iter().rev().take(count) {
            out.push_str(&format!(
                "|9010={min},{},{},{},{},{}",
                b.open, b.high, b.low, b.last, b.volume
            ));
        }
        out
    }

    pub fn new(fields: &[&str], auto: bool) -> Result<Self> {
        let [tick, lot, max, low, mid, high, seed] = fields else {
            return Err("expected tick_cents lot max low mid high seed");
        };
        let tick = number(tick)?;
        let lot = qty(lot)?.get();
        let max = qty(max)?.get();
        let [low, mid, high] = [*low, *mid, *high].map(|s| s.parse::<Price>().map(|p| p.cents()));
        let (low, mid, high) = (low?, mid?, high?);
        if tick == 0
            || tick > 1_000_000
            || high > 1_000_000_000
            || low + 8 * tick > high
            || mid < low + 3 * tick
            || mid + 3 * tick > high
            || [low, mid, high].iter().any(|v| v % tick != 0)
            || max < lot
            || max % lot != 0
        {
            return Err("invalid bands, tick or lot");
        }
        let listing = Listing::Custom(tick.try_into().unwrap());
        Ok(Self {
            controls: Default::default(),
            book: Book::simulated(listing),
            state: "OPEN",
            tick,
            lot,
            max,
            low,
            high,
            mid,
            seed: number(seed)?,
            next: BOT,
            stops: VecDeque::new(),
            auto,
            stats: Stats::default(),
            bars: VecDeque::new(),
            trades: VecDeque::new(),
            export: None,
            seq: 0,
            feed: VecDeque::new(),
            fix_events: vec![],
            history: BTreeMap::new(),
        })
    }
    pub fn depth(&self) -> String {
        let levels = |s| {
            self.book
                .depth(s)
                .iter()
                .map(|(p, n)| format!("{n}@{p}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!("Buy [{}] Sell [{}]", levels(Side::Buy), levels(Side::Sell))
    }
    pub fn snapshot(&self) -> String {
        format!(
            "{} {} AUTO={} KILLED={} {} {}",
            self.seq,
            self.state,
            self.auto,
            self.controls.frozen(),
            self.stats.show(),
            self.depth()
        )
    }
    pub fn query(&self, args: &[&str]) -> Option<String> {
        Some(match args {
            ["LIMITS"] => format!(
                "{} stp={:?} auction={}",
                self.controls.describe(),
                self.book.stp,
                if self.state == "AUCTION" {
                    self.controls.auction
                } else {
                    "NONE"
                }
            ),
            ["INDICATIVE"] => self
                .book
                .indicative(self.mid)
                .map(|(p, n)| format!("{n}@{p}"))
                .unwrap_or_else(|| "NO CROSS".into()),
            ["DEPTH"] => self.depth(),
            ["QUOTE"] => self.snapshot(),
            ["INFO"] => format!(
                "tick={} lot={} max={} low={} high={}",
                price(self.tick),
                self.lot,
                self.max,
                price(self.low),
                price(self.high)
            ),
            ["TRADES"] => self.trades.iter().cloned().collect::<Vec<_>>().join(" | "),
            ["BARS"] => self
                .bars
                .iter()
                .map(|(min, s)| format!("{min} {}", s.show()))
                .collect::<Vec<_>>()
                .join(" | "),
            ["STOPS"] => self
                .stops
                .iter()
                .map(|(o, p)| {
                    format!(
                        "{} {:?} {} trigger={} price={}",
                        o.id.0,
                        o.side,
                        o.qty.get(),
                        p,
                        o.price
                    )
                })
                .collect::<Vec<_>>()
                .join(" | "),
            ["ORDERS"] => self
                .book
                .resting()
                .map(|r| {
                    format!(
                        "{} {} {} {:?} {}@{}",
                        r.order.owner.0 .0,
                        r.order.owner.1 .0,
                        r.order.id.0,
                        r.order.side,
                        r.remaining,
                        r.order.price
                    )
                })
                .collect::<Vec<_>>()
                .join(" | "),
            ["ORDER", id] => self
                .history
                .get(&id.parse().ok()?)
                .map(|v| v.join(" | "))
                .unwrap_or_else(|| "UNKNOWN".into()),
            _ => return None,
        })
    }
    fn record(&mut self, ms: u64, events: &[String]) {
        for event in events {
            let f = event.split_whitespace().collect::<Vec<_>>();
            // The engine serializes trades as sequence, time, TRADE, match, maker, taker, size, price.
            if f[2] == "TRADE" {
                let p = f[7].parse::<Price>().unwrap().cents();
                let n = f[6].parse().unwrap();
                self.stats.trade(p, n);
                let min = ms / 60000;
                if self.bars.back().map(|b| b.0) != Some(min) {
                    self.bars.push_back((min, Stats::default()));
                    if self.bars.len() > 120 {
                        self.bars.pop_front();
                    }
                }
                self.bars.back_mut().unwrap().1.trade(p, n);
                if let Some(rows) = &mut self.export {
                    rows.push(event.clone())
                }
                self.trades.push_back(event.clone());
                if self.trades.len() > 100 {
                    self.trades.pop_front();
                }
            }
            if f[2] == "BREAKER" {
                continue;
            }
            let ids = if f[2] == "TRADE" { &f[4..6] } else { &f[3..4] };
            for id in ids {
                let id = id.parse::<u64>().unwrap();
                if f[2] == "TRADE" {
                    self.controls.fill(id)
                }
                if id < BOT {
                    if id >= 1 << 62 {
                        self.fix_events.push((id, event.clone()));
                    }
                    self.history.entry(id).or_default().push(event.clone())
                }
            }
        }
    }
    fn withdraw(&mut self) -> Vec<String> {
        let ids = self
            .book
            .resting()
            .filter(|r| r.order.owner == MAKER)
            .map(|r| r.order.id)
            .collect::<Vec<_>>();
        ids.into_iter()
            .flat_map(|id| self.book.cancel(MAKER, id).unwrap())
            .collect()
    }
    fn random(&mut self) -> u64 {
        self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        self.seed >> 32
    }
    fn generate(&mut self) -> Vec<String> {
        let mut out = self.withdraw();
        self.mid = (self.mid + self.random() % 3 * self.tick - self.tick)
            .clamp(self.low + 3 * self.tick, self.high - 3 * self.tick);
        let buy = self.random() % 2 == 0;
        for level in 1..=7 {
            let taker = level == 7;
            let side = if if taker { buy } else { level % 2 == 1 } {
                Side::Buy
            } else {
                Side::Sell
            };
            let delta = ((level + 1) / 2).min(3) * self.tick;
            let p = if (side == Side::Buy) == taker {
                self.mid + delta
            } else {
                self.mid - delta
            };
            let count = (self.max / self.lot).min(if taker { 4 } else { 12 });
            let size = (1 + (self.random() % u64::from(count)) as u32) * self.lot;
            self.next += 1;
            out.extend(
                self.book
                    .submit(Order {
                        id: OrderId(self.next),
                        owner: if taker {
                            Owner(Tenant(0), Account(2))
                        } else {
                            MAKER
                        },
                        side,
                        qty: Qty::new(size).unwrap(),
                        price: price(p).parse().unwrap(),
                        policy: if taker { Policy::IOC } else { Policy::DAY },
                    })
                    .unwrap(),
            );
        }
        out
    }
    fn reached(side: Side, trigger: Price, last: u64) -> bool {
        match side {
            Side::Buy => last >= trigger.cents(),
            Side::Sell => last <= trigger.cents(),
        }
    }
    pub fn automatic(&self) -> bool {
        self.auto && self.state == "OPEN" && !self.controls.frozen()
    }
    pub fn due(&self, ms: u64) -> bool {
        self.book.due(ms)
    }
    pub fn expire(&mut self, ms: u64) {
        if !self.due(ms) {
            return;
        }
        self.book.set_time(ms).unwrap();
        let events = self.book.expire_due();
        self.publish(ms, "EXPIRE", events);
    }
    fn reference(&self) -> u64 {
        if self.stats.last == 0 {
            self.mid
        } else {
            self.stats.last
        }
    }
    pub fn apply(&mut self, ms: u64, args: &[&str], venue_wide: bool) -> Result<String> {
        self.book.set_time(ms)?;
        let reference = self.reference();
        let entry = match args {
            [kind @ ("STOP" | "NEW" | "REPLACE" | "AMENDSTOP"), t, _, id, ..] => {
                let t = number(t)?;
                self.check_entry(ms, t, matches!(*kind, "STOP" | "NEW"))?;
                Some((t, number(id)?))
            }
            _ => None,
        };
        let mut events = match args {
            ["LIMITS", values @ ..] => {
                self.controls.configure(values)?;
                vec![]
            }
            ["STP", mode] => {
                self.book.stp = match *mode {
                    "INCOMING" => Stp::Incoming,
                    "RESTING" => Stp::Resting,
                    "BOTH" => Stp::Both,
                    "DECREMENT" => Stp::Decrement,
                    _ => return Err("invalid STP"),
                };
                vec![]
            }
            ["GROUP", t, a, g] => {
                if number(t)? == 0 {
                    return Err("reserved tenant");
                }
                self.book.group(crate::owner(t, a)?, number(g)?)?;
                vec![]
            }
            ["KILL" | "MASSCANCEL" | "ENABLE", scope] => {
                let who = if *scope == "ALL" {
                    None
                } else {
                    let t = number(scope)?;
                    if t == 0 {
                        return Err("reserved tenant");
                    }
                    Some(t)
                };
                if args[0] == "ENABLE" {
                    self.release(who, venue_wide);
                    vec![]
                } else {
                    self.revoke(who, args[0] == "KILL", venue_wide)
                }
            }
            ["SUSPEND"] if matches!(self.state, "OPEN" | "HALTED") => {
                self.controls.resume = self.state;
                self.state = "SUSPENDED";
                self.withdraw()
            }
            ["UNSUSPEND"] if self.state == "SUSPENDED" => {
                self.state = self.controls.resume;
                vec![]
            }

            [op @ ("STOP" | "AMENDSTOP"), t, a, id, side, n, trigger, limit, mode] => {
                if self.state != "OPEN" {
                    return Err("market unavailable");
                }
                let id = number(id)?;
                if number(t)? == 0 || id >= BOT || (*op == "STOP" && self.history.contains_key(&id))
                {
                    return Err("reserved or duplicate identity");
                }
                let side = match *side {
                    "BUY" => Side::Buy,
                    "SELL" => Side::Sell,
                    _ => return Err("invalid side"),
                };
                let policy = match *mode {
                    "LIMIT" => Policy::DAY,
                    "MARKET" => Policy::MARKET,
                    _ => return Err("expected LIMIT or MARKET"),
                };
                let trigger = trigger.parse::<Price>()?;
                let limit = limit.parse::<Price>()?;
                let n = qty(n)?;
                if [trigger, limit].iter().any(|p| {
                    p.cents() < self.low || p.cents() > self.high || p.cents() % self.tick != 0
                }) || n.get() > self.max
                    || n.get() % self.lot != 0
                {
                    return Err("invalid stop price or quantity");
                }
                if self.stats.last > 0 && Self::reached(side, trigger, self.stats.last) {
                    return Err("stop already crossed");
                }
                self.controls.price(reference, limit.cents(), n.get())?;
                self.controls.price(reference, trigger.cents(), n.get())?;
                let who = crate::owner(t, a)?;
                if *op == "AMENDSTOP" {
                    let idx = self
                        .stops
                        .iter()
                        .position(|(o, _)| {
                            o.id.0 == id && o.owner == who && o.side == side && o.policy == policy
                        })
                        .ok_or("unknown stop or changed side/type")?;
                    self.stops.remove(idx);
                }
                self.stops.push_back((
                    Order {
                        id: OrderId(id),
                        owner: who,
                        side,
                        price: limit,
                        qty: n,
                        policy,
                    },
                    trigger,
                ));
                vec![self.book.notice(format!("{op} {id} {trigger} {limit}"))]
            }
            ["CANCEL", t, a, id] if self.stops.iter().any(|(o, _)| Ok(o.id.0) == number(id)) => {
                let owner = crate::owner(t, a)?;
                let idx = self
                    .stops
                    .iter()
                    .position(|(o, _)| o.owner == owner && Ok(o.id.0) == number(id))
                    .ok_or("unknown order")?;
                let (o, _) = self.stops.remove(idx).unwrap();
                vec![self
                    .book
                    .notice(format!("CANCEL {} {} USER", o.id.0, o.qty.get()))]
            }

            ["AUCTION"] | ["AUCTION", "OPEN" | "CLOSE"]
                if self.state == "OPEN" && !self.controls.frozen() =>
            {
                self.controls.auction = if args.get(1) == Some(&"CLOSE") {
                    "CLOSE"
                } else {
                    "OPEN"
                };
                let cancelled = self.withdraw();
                self.state = "AUCTION";
                self.book.begin_auction();
                cancelled
            }
            ["UNCROSS"] if self.state == "AUCTION" => {
                self.state = "OPEN";
                self.book.uncross(self.mid)
            }
            ["HALT"] if self.state == "OPEN" => {
                self.state = "HALTED";
                vec![]
            }
            ["RESUME"] if self.state == "HALTED" => {
                self.state = "OPEN";
                vec![]
            }
            ["CLOSE"] if self.state == "AUCTION" => return Err("uncross before closing"),
            ["CLOSE"] if self.state != "CLOSED" => {
                self.state = "CLOSED";
                let mut out = self.book.close();
                for (o, _) in self.stops.drain(..) {
                    out.push(
                        self.book
                            .notice(format!("EXPIRE {} {}", o.id.0, o.qty.get())),
                    )
                }
                out
            }
            ["OPEN"] if self.state == "CLOSED" => {
                self.book.reopen();
                self.state = "OPEN";
                self.controls.reset_day();
                self.stats = Stats::default();
                self.bars.clear();
                self.trades.clear();
                vec![]
            }
            ["AUTO", "OFF"] => {
                self.auto = false;
                self.withdraw()
            }
            ["AUTO", "ON"] => {
                self.auto = true;
                vec![]
            }
            ["TICK"] if !self.controls.frozen() && self.state == "OPEN" => self.generate(),
            ["NEW" | "REPLACE" | "CANCEL", t, _, id, ..] => {
                if number(t)? == 0 || number(id)? >= BOT {
                    return Err("reserved identity");
                }
                if args[0] == "NEW" && self.history.contains_key(&number(id)?) {
                    return Err("duplicate id");
                }
                if args[0] != "CANCEL" {
                    if !matches!(self.state, "OPEN" | "AUCTION") {
                        return Err("market unavailable");
                    }
                    let i = if args[0] == "NEW" { 5 } else { 4 };
                    let n = qty(args.get(i).ok_or("missing quantity")?)?.get();
                    let p = args
                        .get(i + 1)
                        .ok_or("missing price")?
                        .parse::<Price>()?
                        .cents();
                    if n > self.max || n % self.lot != 0 || p < self.low || p > self.high {
                        return Err("size or price outside listing limits");
                    }
                    self.controls.price(reference, p, n)?;
                    match args.last() {
                        Some(&"OPG") if self.controls.auction != "OPEN" => {
                            return Err("requires opening auction")
                        }
                        Some(&"CLS") if self.controls.auction != "CLOSE" => {
                            return Err("requires closing auction")
                        }
                        _ => (),
                    }
                }
                command(&mut self.book, &format!("{ms} {}", args.join(" ")))?
            }
            _ => return Err("invalid command or session transition"),
        };
        if let Some((t, id)) = entry {
            self.controls.account(ms, t, id)
        }
        // Stops become eligible after the triggering batch. Preserve entry
        // order for ties and process any resulting trades before returning.
        let mut cursor = 0;
        while cursor < events.len() && !self.stops.is_empty() {
            let event = &events[cursor];
            cursor += 1;
            let fields = event.split_whitespace().collect::<Vec<_>>();
            if fields[2] != "TRADE" {
                continue;
            }
            let last = fields[7].parse::<Price>().unwrap().cents();
            for _ in 0..self.stops.len() {
                let (o, trigger) = self.stops.pop_front().unwrap();
                if Self::reached(o.side, trigger, last) {
                    if self
                        .controls
                        .price(last, o.price.cents(), o.qty.get())
                        .is_err()
                    {
                        events.push(self.book.notice(format!(
                            "CANCEL {} {} PROTECTION",
                            o.id.0,
                            o.qty.get()
                        )));
                        continue;
                    }
                    events.push(self.book.notice(format!("TRIGGER {} {trigger}", o.id.0)));
                    events.extend(self.book.submit(o).expect("prevalidated stop"));
                } else {
                    self.stops.push_back((o, trigger))
                }
            }
        }
        if self.state == "OPEN"
            && args[0] != "UNCROSS"
            && events.iter().any(|e| {
                let f = e.split_whitespace().collect::<Vec<_>>();
                f[2] == "TRADE"
                    && self
                        .controls
                        .trips(reference, f[7].parse::<Price>().unwrap().cents())
            })
        {
            events.extend(self.withdraw());
            self.book.begin_auction();
            self.state = "AUCTION";
            self.controls.auction = "VOLATILITY";
            events.push(self.book.notice("BREAKER 0 VOLATILITY".into()));
        }
        let mut label = args.join(" ");
        if venue_wide {
            label.insert_str(0, "VENUE ")
        }
        Ok(self.publish(ms, &label, events))
    }
    fn publish(&mut self, ms: u64, label: &str, events: Vec<String>) -> String {
        self.record(ms, &events);
        self.seq += 1;
        let message = if events.is_empty() {
            label.to_owned()
        } else {
            events.join(" | ")
        };
        self.feed.push_back((
            self.seq,
            format!(
                "{} {ms} {} | {message}",
                self.seq,
                label.split_whitespace().next().unwrap()
            ),
        ));
        if self.feed.len() > 1024 {
            self.feed.pop_front();
        }
        message
    }
}

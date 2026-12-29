use std::{collections::BTreeMap, fmt::Write, time::Instant};
use titan_domain::Price;
type Levels = BTreeMap<Price, u128>;
#[derive(Default, Clone)]
pub struct Book {
    pub seq: Option<u64>,
    pub updated: Option<Instant>,
    state: String,
    bids: Levels,
    asks: Levels,
    last: Levels,
    bars: BTreeMap<u64, [u128; 5]>,
}
pub fn tag<'a>(msg: &'a str, key: &str) -> Option<&'a str> {
    msg.split('|').find_map(|f| f.strip_prefix(key))
}
impl Book {
    pub fn update(&mut self, msg: &str) -> Option<()> {
        let snapshot = tag(msg, "35=")? == "W";
        let seq = tag(msg, "83=")?.parse().ok()?;
        if !snapshot && self.seq?.checked_add(1)? != seq {
            return None;
        }
        if snapshot {
            self.bids.clear();
            self.asks.clear();
            self.last.clear();
        }
        let state = tag(msg, "9011=")?;
        if !state.bytes().all(|c| c.is_ascii_uppercase()) {
            return None;
        }
        self.state = state.into();
        let mut count = 0;
        let mut action = "0";
        let mut side = "";
        let mut price = None;
        for f in msg.split('|') {
            let (k, v) = f.split_once('=')?;
            match k {
                "279" => action = v,
                "269" => {
                    side = v;
                    count += 1
                }
                "270" | "271" => {
                    let map = match side {
                        "0" => &mut self.bids,
                        "1" => &mut self.asks,
                        "2" => &mut self.last,
                        _ => return None,
                    };
                    if k == "270" {
                        let p = v.parse().ok()?;
                        if action == "2" {
                            map.remove(&p)?;
                        } else {
                            price = Some(p)
                        }
                    } else {
                        let n = v.parse().ok()?;
                        if n == 0 {
                            return None;
                        }
                        let prev = map.insert(price.take()?, n);
                        if !matches!((action, prev), ("0", None) | ("1", Some(_))) {
                            return None;
                        }
                    }
                }
                "9010" => {
                    let mut values = v.split(',');
                    let minute = values.next()?.parse().ok()?;
                    let mut bar = [0; 5];
                    for x in &mut bar {
                        *x = values.next()?.parse().ok()?;
                    }
                    if values.next().is_some() {
                        return None;
                    }
                    self.bars.insert(minute, bar);
                    while self.bars.len() > 120 {
                        self.bars.pop_first();
                    }
                }
                _ => (),
            }
        }
        if price.is_some()
            || count != tag(msg, "268=")?.parse::<usize>().ok()?
            || self.bids.len() > 5
            || self.asks.len() > 5
            || self.last.len() > 1
        {
            return None;
        }
        self.seq = Some(seq);
        self.updated = Some(Instant::now());
        Some(())
    }
    pub fn json(&self, symbol: &str, view: &str) -> String {
        let mut out = format!(
            r#"{{"symbol":"{symbol}","seq":{},"state":"{}","age_ms":{}"#,
            self.seq.unwrap(),
            self.state,
            self.updated.unwrap().elapsed().as_millis()
        );
        if view == "candles" {
            out.push_str(",\"candles\":[");
            for (i, (min, [o, h, l, c, v])) in self.bars.iter().enumerate() {
                if i > 0 {
                    out.push(',')
                }
                write!(
                    out,
                    r#"{{"minute":{min},"open":{o},"high":{h},"low":{l},"close":{c},"volume":{v}}}"#
                )
                .unwrap();
            }
            out.push(']');
        } else {
            let rows = |m: &Levels, rev: bool| {
                let mut pairs = m
                    .iter()
                    .map(|(p, q)| format!("[{},{}]", p.cents(), q))
                    .collect::<Vec<_>>();
                if rev {
                    pairs.reverse()
                }
                pairs.truncate(if view == "quote" { 1 } else { 5 });
                pairs.join(",")
            };
            write!(
                out,
                r#","bids":[{}],"asks":[{}],"last":[{}]"#,
                rows(&self.bids, true),
                rows(&self.asks, false),
                rows(&self.last, false)
            )
            .unwrap();
        }
        out.push('}');
        out
    }
}
#[test]
fn levels_and_gaps() {
    let mut b = Book::default();
    b.update("35=W|83=1|268=2|269=0|270=10|271=8|269=1|270=12|271=9|9011=OPEN")
        .unwrap();
    b.update("35=X|83=2|268=2|279=1|269=0|270=10|271=7|279=2|269=1|270=12|9011=OPEN")
        .unwrap();
    assert!(b.asks.is_empty());
    assert_eq!(b.bids.values().next(), Some(&7));
    assert!(b.update("35=X|83=4|268=0|9011=OPEN").is_none());
}

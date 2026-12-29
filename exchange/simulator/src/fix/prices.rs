//! Single-symbol FIX market data. Refreshes are aggregated by price level.
use super::*;
use titan_domain::Price;
use titan_matching::Side;
type Levels = BTreeMap<(u8, Price), u128>;
pub(super) struct Subscription {
    symbol: String,
    summary: bool,
    depth: usize,
    types: String,
    incremental: bool,
    last: u64,
    levels: Levels,
}
impl Subscription {
    fn levels(&self, v: &Venue) -> Levels {
        let m = &v.markets[&self.symbol];
        let mut rows = Levels::new();
        for (kind, side) in [(0, Side::Buy), (1, Side::Sell)] {
            if self.types.contains(if kind == 0 { '0' } else { '1' }) {
                for (p, n) in m.book.depth(side).into_iter().take(self.depth) {
                    rows.insert((kind, p), n);
                }
            }
        }
        if self.types.contains('2') {
            if let Some(event) = m.trades.back() {
                let f = event.split_whitespace().collect::<Vec<_>>();
                rows.insert((2, f[7].parse().unwrap()), f[6].parse().unwrap());
            }
        }
        rows
    }
    fn snapshot(&mut self, req: &str, v: &Venue) -> String {
        self.levels = self.levels(v);
        self.last = v.markets[&self.symbol].seq;
        let mut msg = format!(
            "W|262={req}|55={}|83={}|268={}",
            self.symbol,
            self.last,
            self.levels.len()
        );
        let bids = self.levels.iter().rev().filter(|((side, _), _)| *side == 0);
        let others = self.levels.iter().filter(|((side, _), _)| *side != 0);
        for ((kind, p), n) in bids.chain(others) {
            msg.push_str(&format!("|269={kind}|270={p}|271={n}"))
        }
        if self.summary {
            msg.push_str(&v.markets[&self.symbol].md_summary(20))
        }
        msg
    }
    pub(super) fn update(&mut self, req: &str, v: &Venue) -> Option<String> {
        let seq = v.markets[&self.symbol].seq;
        if self.last == seq {
            return None;
        }
        if !self.incremental || seq != self.last + 1 {
            return Some(self.snapshot(req, v));
        }
        let rows = self.levels(v);
        let mut entries = vec![];
        for (kind, p) in self.levels.keys() {
            if !rows.contains_key(&(*kind, *p)) {
                entries.push(format!(
                    "279=2|269={kind}|278={kind}-{p}|55={}|270={p}",
                    self.symbol
                ));
            }
        }
        for ((kind, p), n) in &rows {
            let action = match self.levels.get(&(*kind, *p)) {
                Some(old) if n == old => continue,
                Some(_) => 1,
                None => 0,
            };
            entries.push(format!(
                "279={action}|269={kind}|278={kind}-{p}|55={}|270={p}|271={n}",
                self.symbol
            ));
        }
        self.levels = rows;
        self.last = seq;
        Some(if entries.is_empty() {
            self.snapshot(req, v)
        } else {
            format!(
                "X|262={req}|83={seq}|268={}|{}{}",
                entries.len(),
                entries.join("|"),
                if self.summary {
                    v.markets[&self.symbol].md_summary(2)
                } else {
                    String::new()
                }
            )
        })
    }
}
impl Link {
    pub(super) fn market_data(
        &mut self,
        f: &Fields,
        v: &Venue,
    ) -> Result<Vec<String>, &'static str> {
        let req = get(f, 262);
        if req.is_empty() || req.len() > 64 {
            return Err("invalid MDReqID");
        }
        if get(f, 263) == "2" {
            self.subscriptions
                .remove(req)
                .ok_or("unknown subscription")?;
            return Ok(vec![]);
        }
        if !matches!(get(f, 263), "0" | "1")
            || !matches!(get(f, 265), "" | "0" | "1")
            || !matches!(get(f, 146), "" | "1")
        {
            return Err("unsupported subscription");
        }
        if self.subscriptions.contains_key(req) || self.subscriptions.len() >= 1024 {
            return Err("duplicate or excess subscription");
        }
        let symbol = get(f, 55);
        if !v.markets.contains_key(symbol) {
            return Err("unknown symbol");
        }
        let types = if get(f, 269).is_empty() {
            "01"
        } else {
            get(f, 269)
        };
        if !types.bytes().all(|c| b"012".contains(&c))
            || types.len() > 3
            || (!get(f, 267).is_empty() && get(f, 267).parse::<usize>() != Ok(types.len()))
        {
            return Err("invalid MDEntryTypes");
        }
        let depth = get(f, 264).parse::<usize>().map_err(|_| "invalid depth")?;
        if depth > 20 {
            return Err("maximum depth 20");
        }
        let mut sub = Subscription {
            symbol: symbol.into(),
            summary: self.profile.md,
            depth: if depth == 0 { 20 } else { depth },
            types: types.into(),
            incremental: get(f, 265) == "1",
            last: 0,
            levels: Levels::new(),
        };
        let msg = sub.snapshot(req, v);
        if get(f, 263) == "1" {
            self.subscriptions.insert(req.into(), sub);
        }
        Ok(vec![msg])
    }
}

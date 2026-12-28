//! Single-session SIMX book. IDs are unique across owners within a book.
use std::collections::{BTreeMap, HashMap, HashSet};
use titan_domain::*;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Buy,
    Sell,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Policy {
    Day,
    Ioc,
    Fok,
    ProtectedMarket,
}
#[derive(Debug, Clone, Copy)]
pub struct Order {
    pub id: OrderId,
    pub owner: Owner,
    pub side: Side,
    pub qty: Qty,
    /// Limit or worst acceptable execution price for a protected market order.
    pub price: Price,
    pub policy: Policy,
}
#[derive(Debug, Clone, Copy)]
pub struct Resting {
    pub order: Order,
    pub remaining: u32,
}
type Key = (i128, u64);
type Queue = BTreeMap<Key, Resting>;
fn key(side: Side, p: Price) -> i128 {
    let v = i128::from(p.cents());
    if side == Side::Buy {
        -v
    } else {
        v
    }
}
pub struct Book {
    listing: Listing,
    bids: Queue,
    asks: Queue,
    index: HashMap<OrderId, (Side, Key)>,
    seen: HashSet<OrderId>,
    generated: Option<u64>,
    clock: u64,
    seq: u64,
    trades: u64,
    closed: bool,
    auction: bool,
}
impl Book {
    pub fn new(listing: Listing) -> Self {
        Self {
            listing,
            bids: Queue::new(),
            asks: Queue::new(),
            index: HashMap::new(),
            seen: HashSet::new(),
            generated: None,
            clock: 0,
            seq: 0,
            trades: 0,
            closed: false,
            auction: false,
        }
    }
    pub fn set_time(&mut self, ms: u64) -> Result<(), &'static str> {
        if ms < self.clock {
            return Err("time reversal");
        }
        self.clock = ms;
        Ok(())
    }
    fn event(&mut self, out: &mut Vec<String>, body: String) {
        out.push(self.notice(body))
    }
    /// Sequence venue notices alongside book events.
    pub fn notice(&mut self, body: String) -> String {
        self.seq += 1;
        format!("{} {} {body}", self.seq, self.clock)
    }
    fn queue(&self, s: Side) -> &Queue {
        match s {
            Side::Buy => &self.bids,
            Side::Sell => &self.asks,
        }
    }
    fn queue_mut(&mut self, s: Side) -> &mut Queue {
        match s {
            Side::Buy => &mut self.bids,
            Side::Sell => &mut self.asks,
        }
    }
    pub fn resting(&self) -> impl Iterator<Item = Resting> + '_ {
        self.bids.values().chain(self.asks.values()).copied()
    }
    pub fn reopen(&mut self) {
        self.closed = false;
    }
    pub fn lookup(&self, id: OrderId) -> Option<Resting> {
        let &(s, k) = self.index.get(&id)?;
        self.queue(s).get(&k).copied()
    }
    pub fn best(&self, s: Side) -> Option<Price> {
        self.queue(s).values().next().map(|r| r.order.price)
    }
    pub fn depth(&self, s: Side) -> Vec<(Price, u128)> {
        let mut levels: Vec<(Price, u128)> = vec![];
        for r in self.queue(s).values() {
            let p = r.order.price;
            if let Some((_, n)) = levels.last_mut().filter(|(price, _)| *price == p) {
                *n += u128::from(r.remaining)
            } else {
                levels.push((p, r.remaining.into()))
            }
        }
        levels
    }
    fn remove(&mut self, id: OrderId) {
        let (s, k) = self.index.remove(&id).unwrap();
        self.queue_mut(s).remove(&k);
    }
    /// Reserve the upper half of the ID space for monotonically increasing
    /// synthetic flow. Only a high-water mark is needed for duplicate checks.
    pub fn simulated(listing: Listing) -> Self {
        Self {
            generated: Some(1 << 63),
            ..Self::new(listing)
        }
    }
    pub fn submit(&mut self, o: Order) -> Result<Vec<String>, &'static str> {
        if self.closed {
            return Err("closed");
        }
        self.listing.validate(o.price)?;
        if self.auction {
            if o.policy != Policy::Day {
                return Err("auction requires DAY");
            }
            self.check_cross(o.owner, o.side, o.price)?;
        }
        if let Some(last) = self.generated.as_mut().filter(|_| o.id.0 >= 1 << 63) {
            if o.id.0 <= *last {
                return Err("duplicate generated id");
            }
            *last = o.id.0;
        } else if !self.seen.insert(o.id) {
            return Err("duplicate id");
        }
        let mut out = vec![];
        self.event(&mut out, format!("ACCEPT {} {}", o.id.0, o.qty.get()));
        self.execute(o, o.qty.get(), &mut out);
        Ok(out)
    }
    fn execute(&mut self, o: Order, mut left: u32, out: &mut Vec<String>) {
        let opposite = if o.side == Side::Buy {
            Side::Sell
        } else {
            Side::Buy
        };
        let bound = key(opposite, o.price);
        // Probe without mutation. Self-trade prevention ends the eligible prefix.
        if o.policy == Policy::Fok {
            let mut need = left;
            for r in self
                .queue(opposite)
                .range(..=(bound, u64::MAX))
                .map(|(_, r)| r)
            {
                if r.order.owner == o.owner {
                    break;
                }
                need = need.saturating_sub(r.remaining);
                if need == 0 {
                    break;
                }
            }
            if need > 0 {
                self.event(out, format!("CANCEL {} {left} FOK", o.id.0));
                return;
            }
        }
        while !self.auction && left > 0 {
            let Some((&k, &maker)) = self.queue(opposite).first_key_value() else {
                break;
            };
            if k.0 > bound {
                break;
            }
            if maker.order.owner == o.owner {
                self.event(out, format!("CANCEL {} {left} SELF", o.id.0));
                return;
            }
            let n = left.min(maker.remaining);
            left -= n;
            if maker.remaining == n {
                self.remove(maker.order.id)
            } else {
                self.queue_mut(opposite).get_mut(&k).unwrap().remaining -= n
            }
            self.trades += 1;
            let trade = ExecutionId(self.trades);
            self.event(
                out,
                format!(
                    "TRADE {} {} {} {n} {}",
                    trade.0, maker.order.id.0, o.id.0, maker.order.price
                ),
            );
        }
        if left > 0 {
            if o.policy == Policy::Day {
                self.event(out, format!("REST {} {left} {}", o.id.0, o.price));
                let k = (key(o.side, o.price), self.seq);
                self.index.insert(o.id, (o.side, k));
                self.queue_mut(o.side).insert(
                    k,
                    Resting {
                        order: o,
                        remaining: left,
                    },
                );
            } else {
                self.event(out, format!("CANCEL {} {left} UNFILLED", o.id.0))
            }
        }
    }
    fn owned(&self, owner: Owner, id: OrderId) -> Result<Resting, &'static str> {
        self.lookup(id)
            .filter(|r| r.order.owner == owner)
            .ok_or("unknown order")
    }
    pub fn cancel(&mut self, owner: Owner, id: OrderId) -> Result<Vec<String>, &'static str> {
        let r = self.owned(owner, id)?;
        self.remove(id);
        let mut out = vec![];
        self.event(&mut out, format!("CANCEL {} {} USER", id.0, r.remaining));
        Ok(out)
    }
    /// Quantity is the replacement total including previous fills.
    pub fn replace(
        &mut self,
        owner: Owner,
        id: OrderId,
        qty: Qty,
        price: Price,
    ) -> Result<Vec<String>, &'static str> {
        let r = self.owned(owner, id)?;
        self.listing.validate(price)?;
        if self.auction {
            self.check_cross(owner, r.order.side, price)?;
        }
        let filled = r.order.qty.get() - r.remaining;
        if qty.get() <= filled {
            return Err("total must exceed fills; use cancel to close");
        }
        let left = qty.get() - filled;
        let o = Order {
            qty,
            price,
            ..r.order
        };
        let mut out = vec![];
        self.event(&mut out, format!("REPLACE {} {} {price}", id.0, qty.get()));
        if price == r.order.price && left <= r.remaining {
            let (s, k) = self.index[&id];
            self.queue_mut(s).insert(
                k,
                Resting {
                    order: o,
                    remaining: left,
                },
            );
        } else {
            self.remove(id);
            self.execute(o, left, &mut out)
        }
        Ok(out)
    }
    pub fn close(&mut self) -> Vec<String> {
        let ids: Vec<_> = self
            .bids
            .values()
            .chain(self.asks.values())
            .map(|r| r.order.id)
            .collect();
        let mut out = vec![];
        self.auction = false;
        self.closed = true;
        for id in ids {
            let n = self.lookup(id).unwrap().remaining;
            self.remove(id);
            self.event(&mut out, format!("EXPIRE {} {n}", id.0))
        }
        out
    }
}

// Batch auction uses the same price/time queues. A crossing self-order
// is rejected on entry so the clearing volume is executable.
impl Book {
    fn check_cross(&self, owner: Owner, side: Side, price: Price) -> Result<(), &'static str> {
        let opp = if side == Side::Buy {
            Side::Sell
        } else {
            Side::Buy
        };
        if self
            .queue(opp)
            .range(..=(key(opp, price), u64::MAX))
            .any(|(_, r)| r.order.owner == owner)
        {
            return Err("auction self-cross");
        }
        Ok(())
    }
    pub fn begin_auction(&mut self) {
        self.auction = true;
    }
    pub fn indicative(&self, reference: u64) -> Option<(Price, u128)> {
        let mut points = BTreeMap::<Price, (u128, u128)>::new();
        let mut demand = 0;
        for (price, n) in self.depth(Side::Buy) {
            points.entry(price).or_default().0 = n;
            demand += n;
        }
        for (price, n) in self.depth(Side::Sell) {
            points.entry(price).or_default().1 = n;
        }
        let mut supply = 0;
        points
            .into_iter()
            .filter_map(|(p, (buys, sells))| {
                supply += sells;
                let vol = demand.min(supply);
                let imbalance = demand.abs_diff(supply);
                demand -= buys;
                (vol > 0).then_some((p, vol, imbalance))
            })
            .min_by_key(|(p, v, i)| (std::cmp::Reverse(*v), *i, p.cents().abs_diff(reference), *p))
            .map(|(p, v, _)| (p, v))
    }
    pub fn uncross(&mut self, reference: u64) -> Vec<String> {
        self.auction = false;
        let mut out = vec![];
        if let Some((price, mut volume)) = self.indicative(reference) {
            while volume > 0 {
                let bid = *self.bids.first_key_value().unwrap().1;
                let ask = *self.asks.first_key_value().unwrap().1;
                let n = bid.remaining.min(ask.remaining);
                debug_assert!(
                    bid.order.price >= price
                        && ask.order.price <= price
                        && bid.order.owner != ask.order.owner
                );
                for r in [bid, ask] {
                    let id = r.order.id;
                    if r.remaining == n {
                        self.remove(id)
                    } else {
                        let (side, k) = self.index[&id];
                        self.queue_mut(side).get_mut(&k).unwrap().remaining -= n;
                    }
                }
                self.trades += 1;
                volume -= u128::from(n);
                self.event(
                    &mut out,
                    format!(
                        "TRADE {} {} {} {n} {price}",
                        self.trades, ask.order.id.0, bid.order.id.0
                    ),
                );
            }
        }
        out
    }
}

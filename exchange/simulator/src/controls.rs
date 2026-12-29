//! Simulator limits per symbol. Zero disables a numeric limit.
use super::*;
use std::collections::{BTreeSet, HashMap};
#[derive(Default)]
struct Activity {
    window: u64,
    accepted: u64,
    orders: u64,
    fills: u64,
}
#[derive(Default)]
pub(super) struct Controls {
    stopped: bool,
    global: bool,
    globally_blocked: BTreeSet<u64>,
    blocked: BTreeSet<u64>,
    activity: HashMap<u64, Activity>,
    owners: BTreeMap<u64, u64>,
    notional: u64,
    open: u64,
    rate: u64,
    ratio: u64,
    collar: u64,
    breaker: u64,
    pub(super) auction: &'static str,
    pub(super) resume: &'static str,
}
impl Controls {
    pub(super) fn frozen(&self) -> bool {
        self.stopped || self.global
    }
    pub(super) fn configure(&mut self, values: &[&str]) -> Result<()> {
        let [notional, open, rate, ratio, collar, breaker] = values else {
            return Err("LIMITS cents open rate ratio collar_bps breaker_bps");
        };
        let (notional, open, rate, ratio, collar, breaker) = (
            number(notional)?,
            number(open)?,
            number(rate)?,
            number(ratio)?,
            number(collar)?,
            number(breaker)?,
        );
        if collar > 10000 || breaker > 10000 {
            return Err("invalid basis points");
        }
        self.notional = notional;
        self.open = open;
        self.rate = rate;
        self.ratio = ratio;
        self.collar = collar;
        self.breaker = breaker;
        Ok(())
    }
    pub(super) fn describe(&self) -> String {
        format!("notional_cents={} open={} rate={} ratio={} collar_bps={} breaker_bps={} killed={} blocked={:?} venue_killed={} venue_blocked={:?}",self.notional,self.open,self.rate,self.ratio,self.collar,self.breaker,self.stopped,self.blocked,self.global,self.globally_blocked)
    }
    pub(super) fn reset_day(&mut self) {
        self.activity.clear()
    }
    pub(super) fn account(&mut self, ms: u64, tenant: u64, id: u64) {
        let a = self.activity.entry(tenant).or_default();
        if a.window != ms / 1000 {
            a.window = ms / 1000;
            a.accepted = 0
        }
        a.accepted += 1;
        a.orders += 1;
        self.owners.insert(id, tenant);
    }
    pub(super) fn fill(&mut self, id: u64) {
        if let Some(t) = self.owners.get(&id) {
            self.activity.entry(*t).or_default().fills += 1
        }
    }
    pub(super) fn trips(&self, reference: u64, p: u64) -> bool {
        self.breaker > 0 && reference.abs_diff(p) * 10000 >= reference * self.breaker
    }
    pub(super) fn price(&self, reference: u64, p: u64, n: u32) -> Result<()> {
        if self.notional != 0 && u128::from(p) * u128::from(n) > u128::from(self.notional) {
            return Err("maximum order notional");
        }
        if self.collar != 0 && reference.abs_diff(p).saturating_mul(10000) > reference * self.collar
        {
            return Err("price collar");
        }
        Ok(())
    }
}
impl Market {
    pub(super) fn check_entry(&self, ms: u64, t: u64, new: bool) -> Result<()> {
        let c = &self.controls;
        if c.frozen() || c.globally_blocked.contains(&t) || c.blocked.contains(&t) {
            return Err("participant or venue disabled");
        }
        if new && c.open != 0 {
            let live = self
                .book
                .resting()
                .filter(|r| r.order.owner.0 == Tenant(t))
                .count()
                + self
                    .stops
                    .iter()
                    .filter(|(o, _)| o.owner.0 == Tenant(t))
                    .count();
            if live as u64 >= c.open {
                return Err("open order cap");
            }
        }
        if let Some(a) = c.activity.get(&t) {
            if c.rate != 0 && a.window == ms / 1000 && a.accepted >= c.rate {
                return Err("rate limit");
            }
            if c.ratio != 0 && a.orders >= c.ratio.saturating_mul(a.fills + 1) {
                return Err("order to trade limit");
            }
        }
        Ok(())
    }
    pub(super) fn revoke(&mut self, t: Option<u64>, kill: bool, global: bool) -> Vec<String> {
        if kill {
            match (t, global) {
                (Some(id), true) => {
                    self.controls.globally_blocked.insert(id);
                }
                (Some(id), false) => {
                    self.controls.blocked.insert(id);
                }
                (None, true) => self.controls.global = true,
                (None, false) => self.controls.stopped = true,
            }
        }
        let matches = |o: Owner| t.is_none_or(|tenant| o.0 == Tenant(tenant));
        let orders = self
            .book
            .resting()
            .filter(|r| matches(r.order.owner))
            .map(|r| r.order)
            .collect::<Vec<_>>();
        let mut out = vec![];
        for o in orders {
            out.extend(self.book.mass_cancel(o.owner, o.id).unwrap())
        }
        for _ in 0..self.stops.len() {
            let (o, p) = self.stops.pop_front().unwrap();
            if matches(o.owner) {
                out.push(
                    self.book
                        .notice(format!("CANCEL {} {} MASS", o.id.0, o.qty.get())),
                )
            } else {
                self.stops.push_back((o, p))
            }
        }
        out
    }
    pub(super) fn release(&mut self, t: Option<u64>, global: bool) {
        match (t, global) {
            (Some(id), true) => {
                self.controls.globally_blocked.remove(&id);
            }
            (Some(id), false) => {
                self.controls.blocked.remove(&id);
            }
            (None, true) => self.controls.global = false,
            (None, false) => self.controls.stopped = false,
        }
    }
}

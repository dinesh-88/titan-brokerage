mod rms;
use std::collections::BTreeMap;
use titan_domain::Price;
use titan_gateway::{field, Application};
type Check<T> = Result<T, &'static str>;
fn num(msg: &str, tag: &str) -> Check<u64> {
    let raw = field(msg, tag).ok_or("missing number")?;
    let n = raw.parse::<u64>().map_err(|_| "invalid number")?;
    if n.to_string() != raw {
        return Err("invalid number");
    }
    Ok(n)
}
fn cents(msg: &str, tag: &str) -> Check<u64> {
    Ok(field(msg, tag)
        .ok_or("missing price")?
        .parse::<Price>()?
        .cents())
}
#[derive(Clone, Copy)]
struct Terms {
    qty: u64,
    price: u64,
}
#[derive(Clone)]
struct Order {
    id: u64,
    symbol: String,
    buy: bool,
    terms: Terms,
    filled: u64,
    state: &'static str,
    // None inside a pending change represents cancellation.
    pending: Option<(u64, Option<Terms>)>,
}
impl Order {
    fn active(&self) -> bool {
        matches!(self.state, "PENDING" | "OPEN" | "PARTIAL")
    }
}
struct Oms {
    opening: u128,
    cash: u128,
    positions: BTreeMap<String, u128>,
    orders: BTreeMap<u64, Order>,
    roots: BTreeMap<u64, u64>,
}
impl Oms {
    fn new(cash: u64) -> Self {
        Self {
            opening: cash.into(),
            cash: cash.into(),
            positions: BTreeMap::new(),
            orders: BTreeMap::new(),
            roots: BTreeMap::new(),
        }
    }
    fn position(&self, s: &str) -> u128 {
        self.positions.get(s).copied().unwrap_or(0)
    }
    fn prepare(&self, msg: &str) -> Check<(u64, u64, Order)> {
        let kind = msg.split('|').next().unwrap();
        let id = num(msg, "11=")?;
        if id == 0 || id >= 1 << 62 || self.roots.contains_key(&id) {
            return Err("invalid or duplicate ID");
        }
        let symbol = field(msg, "55=").ok_or("missing symbol")?;
        if symbol.len() > 12 || !symbol.bytes().all(|c| c.is_ascii_uppercase()) {
            return Err("invalid symbol");
        }
        let buy = match field(msg, "54=") {
            Some("1") => true,
            Some("2") => false,
            _ => return Err("invalid side"),
        };
        let terms = || -> Check<Terms> {
            let qty = num(msg, "38=")?;
            if qty == 0 {
                return Err("zero quantity");
            }
            Ok(Terms {
                qty,
                price: cents(msg, "44=")?,
            })
        };
        if kind == "D" {
            let order = Order {
                id,
                symbol: symbol.into(),
                buy,
                terms: terms()?,
                filled: 0,
                state: "PENDING",
                pending: None,
            };
            self.assess(&order, 0)?;
            return Ok((id, id, order));
        }
        let old = num(msg, "41=")?;
        let root = *self.roots.get(&old).ok_or("unknown order")?;
        let mut order = self.orders[&root].clone();
        if order.id != old
            || order.symbol != symbol
            || order.buy != buy
            || !order.active()
            || order.state == "PENDING"
            || order.pending.is_some()
        {
            return Err("order not amendable");
        }
        let prior = order.reserve();
        if kind == "F" {
            order.pending = Some((id, None))
        } else {
            let next = terms()?;
            if next.qty <= order.filled {
                return Err("total must exceed filled quantity");
            }
            order.pending = Some((id, Some(next)));
            self.assess(&order, prior)?;
        }
        Ok((root, id, order))
    }
    fn report(&mut self, m: &str) -> Check<()> {
        let id = num(m, "11=")?;
        let root = *self
            .roots
            .get(&id)
            .ok_or("untracked execution; reconcile session")?;
        let o = self.orders.get_mut(&root).unwrap();
        let pending = o.pending.filter(|(new, _)| *new == id);
        if field(m, "35=") == Some("9") {
            if pending.is_some() {
                o.pending = None
            }
            return Ok(());
        }
        if id != o.id && pending.is_none() {
            return Ok(());
        }
        let cum = num(m, "14=")?;
        if cum < o.filled || !o.active() {
            return Ok(());
        }
        if field(m, "55=") != Some(&o.symbol) {
            return Err("symbol mismatch");
        }
        let kind = field(m, "150=").ok_or("missing execution type")?;
        if let Some((_, terms)) = pending {
            if let Some(t) = terms {
                o.terms = t
            }
            o.id = id;
            o.pending = None;
        }
        if cum > o.filled {
            let qty = cum - o.filled;
            if kind != "F" || num(m, "32=")? != qty || cum > o.terms.qty {
                return Err("execution gap; reconcile fills");
            }
            let price = cents(m, "31=")?;
            if (o.buy && price > o.terms.price) || (!o.buy && price < o.terms.price) {
                return Err("fill outside limit");
            }
            let value = u128::from(qty) * u128::from(price);
            let shares = self.positions.entry(o.symbol.clone()).or_default();
            if o.buy {
                self.cash = self.cash.checked_sub(value).ok_or("cash mismatch")?;
                *shares += u128::from(qty);
            } else {
                *shares = shares.checked_sub(qty.into()).ok_or("share mismatch")?;
                self.cash += value;
            }
            o.filled = cum;
        }
        if kind == "5" {
            o.terms.qty = num(m, "38=")?;
        }
        o.state = match field(m, "39=") {
            Some("0" | "1") if o.terms.qty > cum => {
                if cum == 0 {
                    "OPEN"
                } else {
                    "PARTIAL"
                }
            }
            Some("2") if cum == o.terms.qty => "FILLED",
            Some("4") => "CANCELLED",
            Some("8") => "REJECTED",
            Some("C") => "EXPIRED",
            _ => return Err("unexpected order status"),
        };
        if !o.active() {
            o.pending = None
        }
        Ok(())
    }
}
impl Application for Oms {
    fn header(&self) -> Option<String> {
        Some(format!("OMS1 {}", self.opening))
    }
    fn check(&self, msg: &str) -> Check<()> {
        if matches!(msg.split('|').next(), Some("D" | "G" | "F")) {
            self.prepare(msg)?;
        }
        Ok(())
    }
    fn event(&mut self, record: &str) -> Check<()> {
        if let Some(msg) = record.strip_prefix("OUT ") {
            if matches!(msg.split('|').next(), Some("D" | "G" | "F")) {
                let (root, id, order) = self.prepare(msg)?;
                self.orders.insert(root, order);
                self.roots.insert(id, root);
            }
        } else if let Some(m) = record.strip_prefix("IN ") {
            if matches!(field(m, "35="), Some("8" | "9")) {
                self.report(m)?;
            }
        }
        Ok(())
    }
    fn query(&self, line: &str) -> bool {
        let line = line.to_ascii_uppercase();
        match line.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["ACCOUNT"] => {
                let held = self.held(None);
                println!(
                    "ACCOUNT cash={} held={} available={} max_qty={} max_value={}",
                    self.cash,
                    held,
                    self.cash - held,
                    rms::MAX_QTY,
                    rms::MAX_VALUE
                )
            }
            ["POSITION", s] => {
                let held = self.held(Some(s));
                println!(
                    "POSITION {s} shares={} held={} available={}",
                    self.position(s),
                    held,
                    self.position(s) - held
                );
            }
            ["ORDERS"] => {
                for (root, o) in &self.orders {
                    println!("ORDER root={root} id={} {} {} qty={} price={} filled={} state={} pending={}",o.id,o.symbol,if o.buy{"BUY"}else{"SELL"},o.terms.qty,o.terms.price,o.filled,o.state,o.pending.map(|(id,_)|id.to_string()).unwrap_or("-".into()));
                }
                println!("ORDERS {}", self.orders.len())
            }
            _ => return false,
        }
        true
    }
}
fn main() -> std::io::Result<()> {
    let cash = std::env::var("OMS_CASH_CENTS")
        .unwrap_or("10000000".into())
        .parse()
        .map_err(std::io::Error::other)?;
    titan_gateway::run(Oms::new(cash))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn open() -> Oms {
        let mut o = Oms::new(10_000);
        o.event("OUT D|11=1|55=ALP|54=1|38=10|44=10").unwrap();
        o.event("IN 35=8|11=1|55=ALP|14=0|150=0|39=0").unwrap();
        o
    }
    #[test]
    fn duplicate_fill_does_not_double_book() {
        let mut o = open();
        let fill = "IN 35=8|11=1|55=ALP|14=3|150=F|39=1|32=3|31=9";
        o.event(fill).unwrap();
        o.event(fill).unwrap();
        assert_eq!((o.cash, o.held(None), o.position("ALP")), (7300, 7000, 3));
    }
    #[test]
    fn pending_change_keeps_old_hold_until_confirmed() {
        let mut o = open();
        o.event("OUT G|11=2|41=1|55=ALP|54=1|38=8|44=9").unwrap();
        assert_eq!(o.held(None), 10000);
        o.event("IN 35=8|11=1|55=ALP|14=2|150=F|39=1|32=2|31=10")
            .unwrap();
        assert_eq!(o.held(None), 8000);
        o.event("IN 35=8|11=2|55=ALP|14=2|150=5|39=1|38=8").unwrap();
        assert_eq!(o.held(None), 5400);
        o.event("OUT F|11=3|41=2|55=ALP|54=1").unwrap();
        assert_eq!(o.held(None), 5400);
        o.event("IN 35=8|11=3|55=ALP|14=2|150=4|39=4").unwrap();
        assert_eq!(o.held(None), 0);
    }
    #[test]
    fn missing_fills_cannot_be_inferred_from_status() {
        let mut o = open();
        assert!(o.event("IN 35=8|11=1|55=ALP|14=3|150=I|39=1").is_err());
        assert_eq!(o.held(None), 10000);
    }
}

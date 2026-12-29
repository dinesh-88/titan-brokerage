//! Synchronous order and risk decisions for one cash account. Prices are cents.
use std::collections::BTreeMap;
pub mod rms;
pub type Check<T> = Result<T, &'static str>;
pub struct Request<'a> {
    pub id: u64,
    pub symbol: &'a str,
    pub buy: bool,
    /// No original ID for new orders. No terms for cancellations.
    pub old: Option<u64>,
    pub terms: Option<Terms>,
}
pub enum Status {
    Working,
    Filled,
    Cancelled,
    Rejected,
    Expired,
}
pub struct Report<'a> {
    pub id: u64,
    pub symbol: &'a str,
    pub rejected_change: bool,
    pub cumulative: u64,
    pub status: Status,
    /// Last fill quantity and price in cents.
    pub fill: Option<(u64, u64)>,
    pub revised_total: Option<u64>,
}
#[derive(Clone, Copy)]
pub struct Terms {
    pub qty: u64,
    pub price: u64,
}
#[derive(Clone)]
pub struct Order {
    pub id: u64,
    pub symbol: String,
    pub buy: bool,
    pub terms: Terms,
    pub filled: u64,
    pub state: &'static str,
    // None inside a pending change represents cancellation.
    pub pending: Option<(u64, Option<Terms>)>,
}
impl Order {
    fn active(&self) -> bool {
        matches!(self.state, "PENDING" | "OPEN" | "PARTIAL")
    }
}
pub struct Oms {
    cash: u128,
    positions: BTreeMap<String, u128>,
    orders: BTreeMap<u64, Order>,
    roots: BTreeMap<u64, u64>,
}
impl Oms {
    pub fn new(cash: u64) -> Self {
        Self {
            cash: cash.into(),
            positions: BTreeMap::new(),
            orders: BTreeMap::new(),
            roots: BTreeMap::new(),
        }
    }
    pub fn position(&self, s: &str) -> u128 {
        self.positions.get(s).copied().unwrap_or(0)
    }
    pub fn cash(&self) -> u128 {
        self.cash
    }
    pub fn orders(&self) -> &BTreeMap<u64, Order> {
        &self.orders
    }
    pub fn validate(&self, request: &Request) -> Check<()> {
        self.prepare(request).map(|_| ())
    }
    pub fn submit(&mut self, request: &Request) -> Check<()> {
        let (root, id, order) = self.prepare(request)?;
        self.orders.insert(root, order);
        self.roots.insert(id, root);
        Ok(())
    }
    fn prepare(&self, request: &Request) -> Check<(u64, u64, Order)> {
        let Request {
            id,
            symbol,
            buy,
            old,
            terms,
        } = *request;
        if id == 0 || id >= 1 << 62 || self.roots.contains_key(&id) {
            return Err("invalid or duplicate ID");
        }
        if symbol.is_empty() || symbol.len() > 12 || !symbol.bytes().all(|c| c.is_ascii_uppercase())
        {
            return Err("invalid symbol");
        }
        if let Some(t) = terms {
            if t.qty == 0 || t.price == 0 {
                return Err("invalid quantity or price");
            }
        }
        if old.is_none() {
            let order = Order {
                id,
                symbol: symbol.into(),
                buy,
                terms: terms.ok_or("missing terms")?,
                filled: 0,
                state: "PENDING",
                pending: None,
            };
            self.assess(&order, 0)?;
            return Ok((id, id, order));
        }
        let old = old.ok_or("missing original ID")?;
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
        if terms.is_none() {
            order.pending = Some((id, None))
        } else {
            let next = terms.ok_or("missing terms")?;
            if next.qty <= order.filled {
                return Err("total must exceed filled quantity");
            }
            order.pending = Some((id, Some(next)));
            self.assess(&order, prior)?;
        }
        Ok((root, id, order))
    }
    pub fn report(&mut self, report: Report) -> Check<()> {
        let id = report.id;
        let root = *self
            .roots
            .get(&id)
            .ok_or("untracked execution; reconcile session")?;
        let o = self.orders.get_mut(&root).unwrap();
        let pending = o.pending.filter(|(new, _)| *new == id);
        if report.rejected_change {
            if pending.is_some() {
                o.pending = None
            }
            return Ok(());
        }
        if id != o.id && pending.is_none() {
            return Ok(());
        }
        let cum = report.cumulative;
        if cum < o.filled || !o.active() {
            return Ok(());
        }
        if report.symbol != o.symbol {
            return Err("symbol mismatch");
        }

        // Validate the entire report before changing reservations or balances.
        let mut terms = pending.and_then(|(_, terms)| terms).unwrap_or(o.terms);
        if let Some(total) = report.revised_total {
            if total > terms.qty || total < cum {
                return Err("invalid revised quantity");
            }
            terms.qty = total;
        }
        let state = match report.status {
            Status::Working if terms.qty > cum => {
                if cum == 0 {
                    "OPEN"
                } else {
                    "PARTIAL"
                }
            }
            Status::Filled if cum == terms.qty => "FILLED",
            Status::Cancelled => "CANCELLED",
            Status::Rejected => "REJECTED",
            Status::Expired => "EXPIRED",
            _ => return Err("unexpected order status"),
        };
        if cum > o.filled {
            let qty = cum - o.filled;
            let (size, price) = report.fill.ok_or("execution gap; reconcile fills")?;
            if size != qty || price == 0 || cum > terms.qty {
                return Err("execution gap; reconcile fills");
            }

            if (o.buy && price > terms.price) || (!o.buy && price < terms.price) {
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
        o.terms = terms;
        o.state = state;
        if pending.is_some() {
            o.id = id;
            o.pending = None;
        }
        if !o.active() {
            o.pending = None
        }
        Ok(())
    }
}

#[test]
fn invalid_report_preserves_reservation_and_cash() {
    let mut oms = Oms::new(10000);
    oms.submit(&Request {
        id: 1,
        symbol: "ALP",
        buy: true,
        old: None,
        terms: Some(Terms {
            qty: 10,
            price: 1000,
        }),
    })
    .unwrap();
    let invalid = Report {
        id: 1,
        symbol: "ALP",
        cumulative: 2,
        status: Status::Filled,
        fill: Some((2, 950)),
        rejected_change: false,
        revised_total: None,
    };
    assert!(oms.report(invalid).is_err());
    assert_eq!(
        (oms.held(None), oms.cash(), oms.position("ALP")),
        (10000, 10000, 0)
    );
}

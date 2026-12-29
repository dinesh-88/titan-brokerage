use super::*;
// All monetary values are integer cents. No leverage or short selling.
pub const MAX_QTY: u64 = 1000;
pub const MAX_VALUE: u128 = 2_500_000;
impl Order {
    pub fn reserve(&self) -> u128 {
        if !self.active() {
            return 0;
        }
        let mut terms = self.terms;
        if let Some((_, Some(next))) = self.pending {
            // A fill can race the replace. Cover either limit until acknowledgement.
            terms.qty = terms.qty.max(next.qty);
            terms.price = terms.price.max(next.price);
        }
        let leaves = u128::from(terms.qty - self.filled);
        if self.buy {
            leaves * u128::from(terms.price)
        } else {
            leaves
        }
    }
}
impl Oms {
    pub fn held(&self, symbol: Option<&str>) -> u128 {
        self.orders
            .values()
            .filter(|o| {
                if let Some(s) = symbol {
                    !o.buy && o.symbol == s
                } else {
                    o.buy
                }
            })
            .map(Order::reserve)
            .sum()
    }
    pub(super) fn assess(&self, order: &Order, prior: u128) -> Check<()> {
        let terms = match order.pending {
            Some((_, Some(t))) => t,
            _ => order.terms,
        };
        if terms.qty > MAX_QTY {
            return Err("quantity limit");
        }
        if u128::from(terms.qty) * u128::from(terms.price) > MAX_VALUE {
            return Err("notional limit");
        }
        if order.buy {
            if self.held(None) - prior + order.reserve() > self.cash {
                return Err("insufficient cash");
            }
        } else if self.held(Some(&order.symbol)) - prior + order.reserve()
            > self.position(&order.symbol)
        {
            return Err("insufficient shares");
        }
        Ok(())
    }
}

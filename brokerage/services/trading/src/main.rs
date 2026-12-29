mod fix;
use titan_connector::Application;
use titan_trading_core::{rms, Check};
struct Oms {
    directory: Option<(titan_structure::Directory, String)>,
    opening: u64,
    account: titan_trading_core::Oms,
}
impl Oms {
    fn new(cash: u64) -> Self {
        Self {
            directory: None,
            opening: cash,
            account: titan_trading_core::Oms::new(cash),
        }
    }
}
impl Application for Oms {
    fn header(&self) -> Option<String> {
        if let Some((directory, session)) = &self.directory {
            let a = directory.assignment(session)?;
            let titan_domain::Owner(titan_domain::Tenant(t), titan_domain::Account(n)) = a.owner;
            return Some(format!(
                "OMS2 {} {session} {t} {} {} {} {n}",
                self.opening, a.branch.0, a.desk.0, a.client.0
            ));
        }
        Some(format!("OMS1 {}", self.opening))
    }
    fn check(&self, msg: &str) -> Check<()> {
        if let Some(order) = fix::order(msg)? {
            self.account.validate(&order)?
        }
        Ok(())
    }
    fn event(&mut self, record: &str) -> Check<()> {
        if let Some(msg) = record.strip_prefix("OUT ") {
            if let Some(order) = fix::order(msg)? {
                self.account.submit(&order)?
            }
        } else if let Some(msg) = record.strip_prefix("IN ") {
            if let Some(report) = fix::report(msg)? {
                self.account.report(report)?
            }
        }
        Ok(())
    }
    fn query(&self, line: &str) -> bool {
        let line = line.to_ascii_uppercase();
        match line.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["STRUCTURE"] => {
                if let Some((directory, session)) = &self.directory {
                    let a = directory.assignment(session).expect("validated session");
                    let titan_domain::Owner(titan_domain::Tenant(t), titan_domain::Account(n)) =
                        a.owner;
                    println!("STRUCTURE tenant={t} company={} branch={} desk={} client={} account={n} name={} session={session}",a.company,a.branch.1,a.desk.1,a.client.1,a.account);
                } else {
                    println!("STRUCTURE unconfigured")
                }
            }
            ["ACCOUNT"] => {
                let held = self.account.held(None);
                println!(
                    "ACCOUNT cash={} held={} available={} max_qty={} max_value={}",
                    self.account.cash(),
                    held,
                    self.account.cash() - held,
                    rms::MAX_QTY,
                    rms::MAX_VALUE
                )
            }
            ["POSITION", s] => {
                let held = self.account.held(Some(s));
                println!(
                    "POSITION {s} shares={} held={} available={}",
                    self.account.position(s),
                    held,
                    self.account.position(s) - held
                );
            }
            ["ORDERS"] => {
                for (root, o) in self.account.orders() {
                    println!("ORDER root={root} id={} {} {} qty={} price={} filled={} state={} pending={}",o.id,o.symbol,if o.buy{"BUY"}else{"SELL"},o.terms.qty,o.terms.price,o.filled,o.state,o.pending.map(|(id,_)|id.to_string()).unwrap_or("-".into()));
                }
                println!("ORDERS {}", self.account.orders().len())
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
    let mut oms = Oms::new(cash);
    if let Some(path) = std::env::var_os("BROKER_STRUCTURE") {
        let directory = titan_structure::Directory::parse(&std::fs::read_to_string(path)?)
            .map_err(std::io::Error::other)?;
        let session = std::env::var("BROKER_ID").unwrap_or("BROKER".into());
        if directory.assignment(&session).is_none() {
            return Err(std::io::Error::other(
                "no broker structure for this FIX session",
            ));
        }
        oms.directory = Some((directory, session));
    }
    titan_connector::run(oms)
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
        assert_eq!(
            (
                o.account.cash(),
                o.account.held(None),
                o.account.position("ALP")
            ),
            (7300, 7000, 3)
        );
    }
    #[test]
    fn pending_change_keeps_old_hold_until_confirmed() {
        let mut o = open();
        o.event("OUT G|11=2|41=1|55=ALP|54=1|38=8|44=9").unwrap();
        assert_eq!(o.account.held(None), 10000);
        o.event("IN 35=8|11=1|55=ALP|14=2|150=F|39=1|32=2|31=10")
            .unwrap();
        assert_eq!(o.account.held(None), 8000);
        o.event("IN 35=8|11=2|55=ALP|14=2|150=5|39=1|38=8").unwrap();
        assert_eq!(o.account.held(None), 5400);
        o.event("OUT F|11=3|41=2|55=ALP|54=1").unwrap();
        assert_eq!(o.account.held(None), 5400);
        o.event("IN 35=8|11=3|55=ALP|14=2|150=4|39=4").unwrap();
        assert_eq!(o.account.held(None), 0);
    }
    #[test]
    fn missing_fills_cannot_be_inferred_from_status() {
        let mut o = open();
        assert!(o.event("IN 35=8|11=1|55=ALP|14=3|150=I|39=1").is_err());
        assert_eq!(o.account.held(None), 10000);
    }
}

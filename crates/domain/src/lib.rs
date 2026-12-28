use std::{fmt, str::FromStr};

macro_rules! ids {
 ($($name:ident),*)=>{$(
 #[derive(Debug,Clone,Copy,PartialEq,Eq,PartialOrd,Ord,Hash)]
 pub struct $name(pub u64);
 )*}
}
ids!(Tenant, Account, OrderId, ExecutionId);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Owner(pub Tenant, pub Account);
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Listing {
    Custom(std::num::NonZeroU64),
    Alp,
    Bet,
}
impl Listing {
    pub fn tick(self) -> u64 {
        match self {
            Self::Alp => 1,
            Self::Bet => 5,
            Self::Custom(n) => n.get(),
        }
    }
    pub fn validate(self, p: Price) -> Result<(), &'static str> {
        if p.0 % self.tick() == 0 {
            Ok(())
        } else {
            Err("off tick")
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Price(u64);
impl Price {
    pub fn cents(self) -> u64 {
        self.0
    }
    pub fn cost(self, qty: Qty, currency: Currency) -> Money {
        Money {
            currency,
            cents: i128::from(self.0) * i128::from(qty.0),
        }
    }
}
impl FromStr for Price {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let (a, b) = s.split_once('.').unwrap_or((s, "00"));
        if a.is_empty()
            || !(1..=2).contains(&b.len())
            || !a.bytes().chain(b.bytes()).all(|x| x.is_ascii_digit())
        {
            return Err("invalid price");
        }
        let frac = b.parse::<u64>().unwrap() * if b.len() == 1 { 10 } else { 1 };
        a.parse::<u64>()
            .ok()
            .and_then(|v| v.checked_mul(100))
            .and_then(|v| v.checked_add(frac))
            .filter(|&v| v > 0)
            .map(Self)
            .ok_or("invalid price")
    }
}
impl fmt::Display for Price {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{:02}", self.0 / 100, self.0 % 100)
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Qty(u32);
impl Qty {
    pub fn new(n: u32) -> Result<Self, &'static str> {
        if n == 0 {
            Err("zero quantity")
        } else {
            Ok(Self(n))
        }
    }
    pub fn get(self) -> u32 {
        self.0
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Currency {
    Usd,
    Eur,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Money {
    pub currency: Currency,
    pub cents: i128,
}
impl Money {
    pub fn checked_add(self, other: Self) -> Option<Self> {
        if self.currency != other.currency {
            return None;
        }
        Some(Self {
            currency: self.currency,
            cents: self.cents.checked_add(other.cents)?,
        })
    }
}
#[test]
fn financial_boundaries() {
    for s in ["0", "-1", "1.003", "1.", "184467440737095516.16"] {
        assert!(s.parse::<Price>().is_err())
    }
    let p = "10.03".parse::<Price>().unwrap();
    assert!(Listing::Alp.validate(p).is_ok() && Listing::Bet.validate(p).is_err());
    assert!(Qty::new(0).is_err());
    let x = p.cost(Qty::new(3).unwrap(), Currency::Usd);
    assert_eq!(x.cents, 3009);
    assert!(x
        .checked_add(Money {
            currency: Currency::Eur,
            ..x
        })
        .is_none());
    assert!(x
        .checked_add(Money {
            cents: i128::MAX,
            ..x
        })
        .is_none());
    assert_eq!(
        Price(u64::MAX).cost(Qty(u32::MAX), Currency::Usd).cents,
        i128::from(u64::MAX) * i128::from(u32::MAX)
    );
}

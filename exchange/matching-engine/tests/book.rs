use titan_domain::*;
use titan_matching::*;

use Side::*;
fn owner(a: u64) -> Owner {
    Owner(Tenant(1), Account(a))
}
fn order(id: u64, s: Side, n: u32, p: &str) -> Order {
    Order {
        id: OrderId(id),
        owner: owner(id),
        side: s,
        qty: Qty::new(n).unwrap(),
        price: p.parse().unwrap(),
        policy: Policy::DAY,
    }
}
fn book() -> Book {
    Book::new(Listing::Alp)
}
#[test]
fn fifo_partial_and_fok() {
    let mut b = book();
    b.submit(order(1, Sell, 30, "10")).unwrap();
    b.submit(order(2, Sell, 50, "10")).unwrap();
    let events = b.submit(order(3, Buy, 60, "11")).unwrap();
    assert!(events[1].ends_with("TRADE 1 1 3 30 10.00"));
    assert!(events[2].ends_with("TRADE 2 2 3 30 10.00"));
    let before = b.depth(Sell);
    assert_eq!(before, vec![("10".parse().unwrap(), 20)]);
    b.submit(Order {
        policy: Policy::FOK,
        ..order(4, Buy, 21, "10")
    })
    .unwrap();
    assert_eq!(b.depth(Sell), before);
    b.submit(Order {
        policy: Policy::FOK,
        ..order(5, Buy, 20, "10")
    })
    .unwrap();
    assert!(b.depth(Sell).is_empty());
}
#[test]
fn amend_priority() {
    for (n, next) in [(9, 1), (11, 2)] {
        let mut b = book();
        for i in 1..=2 {
            b.submit(order(i, Buy, 10, "10")).unwrap();
        }
        b.replace(
            owner(1),
            OrderId(1),
            Qty::new(n).unwrap(),
            "10".parse().unwrap(),
        )
        .unwrap();
        let e = b.submit(order(3, Sell, 5, "9")).unwrap();
        assert!(e[1].ends_with(&format!("TRADE 1 {next} 3 5 10.00")));
        assert!(b
            .replace(
                owner(next),
                OrderId(next),
                Qty::new(4).unwrap(),
                "9".parse().unwrap()
            )
            .is_err());
    }
}
#[test]
fn amend_crosses_only_residual() {
    let mut b = book();
    b.submit(order(1, Buy, 12, "9")).unwrap();
    b.submit(order(2, Sell, 5, "9")).unwrap();
    b.submit(order(3, Sell, 20, "10")).unwrap();
    b.replace(
        owner(1),
        OrderId(1),
        Qty::new(10).unwrap(),
        "10".parse().unwrap(),
    )
    .unwrap();
    assert_eq!(b.lookup(OrderId(3)).unwrap().remaining, 15);
}
#[test]
fn self_match_blocks_fok_and_cancels_residual() {
    let mut b = book();
    b.submit(order(1, Sell, 1, "9")).unwrap();
    b.submit(order(2, Sell, 2, "10")).unwrap();
    for (i, policy) in [(3, Policy::FOK), (4, Policy::DAY)] {
        b.submit(Order {
            owner: owner(2),
            policy,
            ..order(i, Buy, 3, "10")
        })
        .unwrap();
        assert_eq!(b.lookup(OrderId(1)).is_some(), i == 3);
        assert_eq!(b.lookup(OrderId(2)).unwrap().remaining, 2);
        assert!(b.depth(Buy).is_empty());
    }
}
#[test]
fn sweep_with_protection() {
    for policy in [Policy::MARKET, Policy::IOC] {
        let mut b = book();
        for i in [11, 9, 10] {
            b.submit(order(i, Sell, 2, &i.to_string())).unwrap();
        }
        let events = b
            .submit(Order {
                policy,
                ..order(1, Buy, 6, "10")
            })
            .unwrap();
        assert!(events[1].ends_with("2 9.00"));
        assert!(events[2].ends_with("2 10.00"));
        assert_eq!(b.best(Sell), Some("11".parse().unwrap()));
        assert!(b.best(Buy).is_none());
    }
}
#[test]
fn rejects_cancel_and_close() {
    let mut b = book();
    b.set_time(2).unwrap();
    assert!(b.set_time(1).is_err());
    for i in 1..=3 {
        b.submit(order(i, Buy, 3, "10")).unwrap();
    }
    assert!(b.cancel(Owner(Tenant(2), Account(1)), OrderId(1)).is_err());
    b.cancel(owner(2), OrderId(2)).unwrap();
    assert!(b.submit(order(2, Buy, 3, "10")).is_err());
    assert!(b.cancel(owner(2), OrderId(2)).is_err());
    b.submit(order(4, Sell, 3, "10")).unwrap();
    assert!(b.lookup(OrderId(3)).is_some());
    assert_eq!(b.close().len(), 1);
    assert!(b.best(Buy).is_none());
    assert!(b.submit(order(5, Buy, 1, "10")).is_err());
}
#[test]
fn seeded_replay() {
    type Depth = Vec<(Price, u128)>;
    fn trace() -> (Vec<String>, Depth, Depth) {
        let mut b = book();
        let mut seed = 42u64;
        let mut events = vec![];
        let mut totals = [0u128; 2];
        for id in 1..=1000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let side = (seed >> 63) as usize;
            let n = (seed % 17 + 1) as u32;
            totals[side] += n as u128;
            b.set_time(id).unwrap();
            let out = b
                .submit(order(id, [Buy, Sell][side], n, &(9 + seed % 3).to_string()))
                .unwrap();
            for e in &out {
                let fields: Vec<_> = e.split_whitespace().collect();
                if fields[2] == "TRADE" {
                    let qty = fields[6].parse::<u128>().unwrap();
                    for v in &mut totals {
                        *v -= qty;
                    }
                }
            }
            events.extend(out);
            for (i, s) in [Buy, Sell].into_iter().enumerate() {
                assert_eq!(
                    totals[i],
                    b.depth(s).iter().map(|x| x.1).sum::<u128>(),
                    "seed 42 prefix {id}"
                );
            }
        }
        (events, b.depth(Buy), b.depth(Sell))
    }
    assert_eq!(trace(), trace());
}

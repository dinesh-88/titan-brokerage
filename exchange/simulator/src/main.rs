mod access;
mod dashboard;
mod fix;
mod market;
mod server;
mod timetable;
mod venue;
use std::io::{self, BufRead};
use titan_domain::*;
use titan_matching::*;

fn number(s: &str) -> Result<u64, &'static str> {
    s.parse().map_err(|_| "invalid integer")
}
fn owner(t: &str, a: &str) -> Result<Owner, &'static str> {
    Ok(Owner(Tenant(number(t)?), Account(number(a)?)))
}
fn qty(s: &str) -> Result<Qty, &'static str> {
    Qty::new(s.parse().map_err(|_| "invalid quantity")?)
}
fn terms(fields: &[&str]) -> Result<Policy, &'static str> {
    use TimeInForce::*;
    let (kind, rest) = match fields {
        ["MARKET"] => return Ok(Policy::MARKET),
        ["MARKET", tail @ ..] => (OrderType::Market, tail),
        ["LIMIT", tail @ ..] => (OrderType::Limit, tail),
        other => (OrderType::Limit, other),
    };
    let tif = match rest {
        ["DAY"] => Day,
        ["IOC"] => Ioc,
        ["FOK"] => Fok,
        ["GTC"] => Gtc,
        ["GTD" | "GTT", end] => Until(number(end)?),
        ["OPG"] => Opening,
        ["CLS"] => Closing,
        _ => return Err("invalid order type or time in force"),
    };
    Ok(Policy { kind, tif })
}
fn command(book: &mut Book, line: &str) -> Result<Vec<String>, &'static str> {
    let parts: Vec<_> = line.split_whitespace().collect();
    let (time, args) = parts.split_first().ok_or("missing timestamp")?;
    book.set_time(number(time)?)?;
    match args {
        ["NEW", t, a, id, side, q, p, policy @ ..] => book.submit(Order {
            id: OrderId(number(id)?),
            owner: owner(t, a)?,
            side: match *side {
                "BUY" => Side::Buy,
                "SELL" => Side::Sell,
                _ => return Err("invalid side"),
            },
            qty: qty(q)?,
            price: p.parse()?,
            policy: terms(policy)?,
        }),
        ["CANCEL", t, a, id] => book.cancel(owner(t, a)?, OrderId(number(id)?)),
        ["REPLACE", t, a, id, q, p, tail @ ..] => {
            let change = if tail.is_empty() {
                None
            } else {
                let p = terms(tail)?;
                if p.kind != OrderType::Limit {
                    return Err("cannot change order type");
                }
                Some(p)
            };
            book.amend(
                owner(t, a)?,
                OrderId(number(id)?),
                qty(q)?,
                p.parse()?,
                change,
            )
        }
        ["CLOSE"] => Ok(book.close()),
        _ => Err("invalid command"),
    }
}
fn run(reader: impl BufRead, listing: Listing) -> Result<(), String> {
    let mut book = Book::new(listing);
    for (i, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let at = number(line.split_whitespace().next().unwrap())
            .map_err(|e| format!("line {}: {e}", i + 1))?;
        book.set_time(at)
            .map_err(|e| format!("line {}: {e}", i + 1))?;
        for event in book.expire_due() {
            println!("{event}")
        }
        for event in command(&mut book, &line).map_err(|e| format!("line {}: {e}", i + 1))? {
            println!("{event}")
        }
        for side in [Side::Buy, Side::Sell] {
            let levels = book
                .depth(side)
                .into_iter()
                .map(|(p, n)| format!("{n}@{p}"))
                .collect::<Vec<_>>()
                .join(", ");
            println!("{side:?} [{}]", levels);
        }
    }
    Ok(())
}
fn bench() {
    let mut book = Book::new(Listing::Alp);
    let start = std::time::Instant::now();
    for id in 0..100_000 {
        let buy = id % 2 == 1;
        let events = book
            .submit(Order {
                id: OrderId(id),
                owner: Owner(Tenant(1), Account(id % 2)),
                qty: Qty::new(1).unwrap(),
                price: "10".parse().unwrap(),
                side: if buy { Side::Buy } else { Side::Sell },
                policy: Policy::DAY,
            })
            .unwrap();
        std::hint::black_box(events);
    }
    println!("100000 submissions, 50000 matches in {:?}", start.elapsed());
}
fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        None | Some("serve") => server::serve(args.next().as_deref()).map_err(|e| e.to_string()),
        Some("send") => server::send(args.collect::<Vec<_>>().join(" ")).map_err(|e| e.to_string()),
        Some("export")=>{
            let path=args.next().ok_or("expected journal path")?;
            let config=match std::env::var_os("SIMX_CONFIG"){
                Some(p)=>std::fs::read_to_string(p).map_err(|e|e.to_string())?,
                None=>venue::CONFIG.into(),
            };
            venue::Venue::export(&config,&path).map_err(String::from)
        }
        Some("scenario") => scenario(io::stdin().lock()),
        Some("demo") => run(&include_bytes!("../../scenarios/demo.txt")[..], Listing::Alp),
        Some("ALP") => run(io::stdin().lock(), Listing::Alp),
        Some("BET") => run(io::stdin().lock(), Listing::Bet),
        Some("bench") => {
            bench();
            Ok(())
        }
        _ => Err(
            "usage: titan-simulator [serve [ALP|BET]|send COMMAND|demo|export JOURNAL|scenario|ALP|BET|bench]"
                .into(),
        ),
    }
}

fn scenario(reader: impl BufRead) -> Result<(), String> {
    let config = match std::env::var("SIMX_CONFIG") {
        Ok(path) => std::fs::read_to_string(path).map_err(|e| e.to_string())?,
        Err(_) => venue::CONFIG.into(),
    };
    let default = config
        .lines()
        .map(str::trim)
        .find(|s| !s.starts_with('#') && !s.is_empty())
        .and_then(|s| s.split_whitespace().next())
        .ok_or("empty config")?;
    let mut v = venue::Venue::load(&config, default, false, None)?;
    v.paused = true;
    for (i, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let (ts, cmd) = line
            .trim()
            .split_once(char::is_whitespace)
            .ok_or("missing command")?;
        let ms = number(ts)?;
        if ms < v.time()
            || matches!(cmd.trim(), "PLAY" | "PAUSE")
            || cmd.trim().starts_with("STEP ")
        {
            return Err(format!("invalid clock at line {}", i + 1));
        }
        v.set_scenario_time(ms);
        let response = v.request(cmd);
        println!("{ms} {response}");
        if response.starts_with("ERR") {
            return Err(format!("scenario line {}", i + 1));
        }
    }
    Ok(())
}

//! SIMX wire format is translated here before entering the order engine.
use titan_connector::field;
use titan_domain::Price;
use titan_trading_core::{Check, Report, Request, Status, Terms};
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

pub fn order(msg: &str) -> Check<Option<Request<'_>>> {
    let action = msg.split('|').next().unwrap();
    if !matches!(action, "D" | "G" | "F") {
        return Ok(None);
    }
    Ok(Some(Request {
        id: num(msg, "11=")?,
        symbol: field(msg, "55=").ok_or("missing symbol")?,
        buy: match field(msg, "54=") {
            Some("1") => true,
            Some("2") => false,
            _ => return Err("invalid side"),
        },
        old: if action == "D" {
            None
        } else {
            Some(num(msg, "41=")?)
        },
        terms: if action == "F" {
            None
        } else {
            Some(Terms {
                qty: num(msg, "38=")?,
                price: cents(msg, "44=")?,
            })
        },
    }))
}
pub fn report(m: &str) -> Check<Option<Report<'_>>> {
    let rejected_change = match field(m, "35=") {
        Some("8") => false,
        Some("9") => true,
        _ => return Ok(None),
    };
    let kind = field(m, "150=");
    if !rejected_change && kind.is_none() {
        return Err("missing execution type");
    }
    Ok(Some(Report {
        id: num(m, "11=")?,
        symbol: field(m, "55=").unwrap_or(""),
        rejected_change,
        cumulative: if rejected_change { 0 } else { num(m, "14=")? },
        status: match field(m, "39=") {
            _ if rejected_change => Status::Rejected,
            Some("0" | "1") => Status::Working,
            Some("2") => Status::Filled,
            Some("4") => Status::Cancelled,
            Some("8") => Status::Rejected,
            Some("C") => Status::Expired,
            _ => return Err("unexpected order status"),
        },
        fill: if kind == Some("F") {
            Some((num(m, "32=")?, cents(m, "31=")?))
        } else {
            None
        },
        revised_total: if kind == Some("5") {
            Some(num(m, "38=")?)
        } else {
            None
        },
    }))
}

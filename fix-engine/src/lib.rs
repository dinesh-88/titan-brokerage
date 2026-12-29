//! SIMX FIX 4.4 transport shared by initiator and acceptor.
use std::{
    io,
    time::{SystemTime, UNIX_EPOCH},
};
pub fn utc() -> String {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let s = now.as_secs();
    let mut days = s / 86400;
    let mut year = 1970;
    let leap = |y| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    loop {
        let n = if leap(year) { 366 } else { 365 };
        if days < n {
            break;
        }
        days -= n;
        year += 1
    }
    let mut month = 1;
    for n in [
        31,
        if leap(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ] {
        if days < n {
            break;
        }
        days -= n;
        month += 1
    }
    format!(
        "{year:04}{month:02}{:02}-{:02}:{:02}:{:02}.{:03}",
        days + 1,
        s / 3600 % 24,
        s / 60 % 60,
        s % 60,
        now.subsec_millis()
    )
}
fn check(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |a, b| a.wrapping_add(*b))
}
pub fn frame(sender: &str, target: &str, seq: u64, msg: &str, orig: Option<&str>) -> String {
    let (kind, fields) = msg.split_once('|').unwrap_or((msg, ""));
    let mut body = format!("35={kind}|49={sender}|56={target}|34={seq}|");
    if orig.is_some() {
        body.push_str("43=Y|")
    }
    body.push_str(&format!("52={}|", utc()));
    if let Some(ts) = orig {
        body.push_str(&format!("122={ts}|"))
    }
    if !fields.is_empty() {
        body.push_str(fields);
        body.push('|')
    }
    let text = format!("8=FIX.4.4|9={}|{body}", body.len()).replace('|', "\x01");
    format!("{text}10={:03}\x01", check(text.as_bytes()))
}
fn invalid() -> io::Error {
    io::Error::other("invalid FIX frame")
}
pub fn decode(buf: &mut Vec<u8>) -> io::Result<Option<String>> {
    let Some(end) = buf
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == 1)
        .nth(1)
        .map(|p| p.0 + 1)
    else {
        if buf.len() > 40 {
            return Err(invalid());
        }
        return Ok(None);
    };
    let size = std::str::from_utf8(&buf[..end - 1])
        .ok()
        .and_then(|s| s.strip_prefix("8=FIX.4.4\x019="))
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| *n <= 8192)
        .ok_or_else(invalid)?;
    let stop = end + size;
    if buf.len() < stop + 7 {
        return Ok(None);
    }
    if buf[stop - 1] != 1
        || buf[stop..stop + 7] != *format!("10={:03}\x01", check(&buf[..stop])).as_bytes()
    {
        return Err(invalid());
    }
    let body = std::str::from_utf8(&buf[end..stop]).map_err(|_| invalid())?;
    if !body
        .bytes()
        .all(|b| b == 1 || (32..=126).contains(&b) && b != b'|')
    {
        return Err(invalid());
    }
    let body = body.trim_end_matches('\x01').replace('\x01', "|");
    buf.drain(..stop + 7);
    Ok(Some(body))
}
#[test]
fn fragmented_and_coalesced() {
    let msg = frame("SIMX", "BROKER", 1, "W|269=0|269=1", None);
    let mut b = msg.as_bytes()[..15].to_vec();
    assert!(decode(&mut b).unwrap().is_none());
    b.extend_from_slice(&msg.as_bytes()[15..]);
    b.extend_from_slice(msg.as_bytes());
    assert!(decode(&mut b).unwrap().unwrap().ends_with("269=0|269=1"));
    b[18] ^= 1;
    assert!(decode(&mut b).is_err());
}

/// SIMX incremental subscription with bid, ask and most recent trade.
pub fn watch(symbol: &str) -> String {
    format!("V|262={symbol}|263=1|264=5|265=1|267=3|269=0|269=1|269=2|146=1|55={symbol}")
}

pub fn message(line: &str) -> Option<String> {
    let line = line.to_ascii_uppercase();
    let parts: Vec<_> = line.split_whitespace().collect();
    if parts
        .iter()
        .any(|s| s.len() > 24 || !s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'.'))
    {
        return None;
    }
    let side = |s: &str| match s {
        "BUY" => Some(1),
        "SELL" => Some(2),
        _ => None,
    };
    Some(match parts.as_slice() {
        ["WATCH", sym] => {
            format!("V|262={sym}|263=1|264=5|265=1|267=3|269=0|269=1|269=2|146=1|55={sym}")
        }
        ["UNWATCH", sym] => format!("V|262={sym}|263=2"),
        ["STATUS", id, sym] => format!("H|11={id}|55={sym}"),
        ["CANCEL", id, old, sym, dir] => format!("F|11={id}|41={old}|55={sym}|54={}", side(dir)?),
        ["NEW", id, sym, dir, n, p, tif] | ["REPLACE", id, _, sym, dir, n, p, tif] => {
            let prefix = if parts[0] == "NEW" {
                "D".into()
            } else {
                format!("G|41={}", parts[2])
            };
            let policy = match *tif {
                "DAY" => 0,
                "GTC" => 1,
                "IOC" => 3,
                "FOK" => 4,
                "OPG" => 2,
                "CLS" => 7,
                _ => return None,
            };
            format!(
                "{prefix}|11={id}|55={sym}|54={}|38={n}|40=2|44={p}|59={policy}",
                side(dir)?
            )
        }
        _ => return None,
    })
}
#[test]
fn rejects_injection() {
    assert!(message("NEW 1 ALP BUY 3 10|34=7 DAY").is_none());
    assert!(message("REPLACE 2 1 ALP BUY 3 10 DAY")
        .unwrap()
        .starts_with("G|41=1|11=2"));
}

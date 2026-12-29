//! One-shot venue transitions in virtual milliseconds. Replay runs the
//! same transitions from persisted STEP and SWEEP commands.
use crate::{market::Result, number, venue::Venue};
use std::collections::{BTreeMap, VecDeque};

#[derive(Default)]
pub struct Schedule {
    pending: BTreeMap<(u64, u64), String>,
    counter: u64,
    log: VecDeque<String>,
}
impl Schedule {
    pub fn add(&mut self, when: u64, command: String) -> u64 {
        self.counter += 1;
        self.pending.insert((when, self.counter), command);
        self.counter
    }
    pub fn list(&self) -> String {
        self.pending
            .iter()
            .map(|((ms, id), cmd)| format!("{id} {ms} {cmd}"))
            .collect::<Vec<_>>()
            .join(" | ")
    }
    pub fn history(&self) -> String {
        self.log.iter().cloned().collect::<Vec<_>>().join(" | ")
    }
    pub fn due(&self, ms: u64) -> bool {
        self.pending
            .first_key_value()
            .is_some_and(|((when, _), _)| *when <= ms)
    }
    pub fn remove(&mut self, id: u64) -> Result<()> {
        let before = self.pending.len();
        self.pending.retain(|(_, n), _| *n != id);
        if self.pending.len() == before {
            return Err("unknown schedule ID");
        }
        Ok(())
    }
}
impl Venue {
    pub fn schedule_action(
        &mut self,
        ms: u64,
        at: &str,
        symbol: &str,
        args: &[&str],
    ) -> Result<String> {
        let when = number(at)?;
        if when <= ms || !self.markets.contains_key(symbol) {
            return Err("expected future time and listed symbol");
        }
        match args {
            ["OPEN" | "CLOSE" | "HALT" | "RESUME" | "SUSPEND" | "UNSUSPEND" | "UNCROSS" | "TICK"]
            | ["AUCTION", "OPEN" | "CLOSE"]
            | ["AUTO", "ON" | "OFF"] => (),
            _ => return Err("invalid schedule action"),
        }
        let id = self
            .schedule
            .add(when, format!("{symbol} {}", args.join(" ")));
        Ok(format!("SCHEDULED {id}"))
    }
    pub fn advance(&mut self, ms: u64) {
        while self.schedule.due(ms) {
            let ((at, id), cmd) = self.schedule.pending.pop_first().unwrap();
            for m in self.markets.values_mut() {
                m.expire(at)
            }
            let result = match self.change(at, &cmd) {
                Ok(_) => "OK",
                Err(e) => e,
            };
            self.schedule
                .log
                .push_back(format!("{id} {at} {cmd} {result}"));
            if self.schedule.log.len() > 100 {
                self.schedule.log.pop_front();
            }
        }
        for m in self.markets.values_mut() {
            m.expire(ms)
        }
    }
}
#[test]
fn ordered_expiry_auction_and_close() {
    let mut v = Venue::load(crate::venue::CONFIG, "ALP", false, None).unwrap();
    v.paused = true;
    for c in [
        "NEW 1 1 1 BUY 1 10 GTT 50",
        "AT 50 ALP AUCTION CLOSE",
        "AT 55 ALP UNCROSS",
        "AT 55 ALP CLOSE",
        "AT 100 ALP OPEN",
        "AT 110 ALP HALT",
        "UNSCHEDULE 5",
        "STEP 99",
    ] {
        assert!(v.request(c).starts_with("OK"), "{c}")
    }
    assert!(v.request("ORDER 1").contains("50 EXPIRE"));
    assert!(v.request("QUOTE").contains("CLOSED"));
    v.request("STEP 12");
    assert!(v.request("QUOTE").contains("OPEN"));
    assert_eq!(v.request("SCHEDULE"), "OK ");
    assert!(v.request("AT 100 ALP CLOSE").starts_with("ERR"));
    assert!(v.request("AT 500 ALP KILL ALL").starts_with("ERR"));
}

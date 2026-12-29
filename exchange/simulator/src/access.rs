//! Optional, local-only operator and trading-account credentials.
use crate::{owner, venue::Venue};
use std::{
    collections::HashMap,
    io,
    sync::{Arc, Mutex},
};
use titan_domain::Owner;
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Admin,
    Trader(Owner),
}
#[derive(Default)]
pub struct Access(HashMap<String, Role>);
impl Access {
    pub fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub fn load() -> io::Result<Self> {
        let Some(path) = std::env::var_os("SIMX_ACCESS_FILE") else {
            return Ok(Self::default());
        };
        Self::parse(&std::fs::read_to_string(path)?)
    }
    fn parse(data: &str) -> io::Result<Self> {
        let mut map = HashMap::new();
        for line in data
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            let (token, role) = match fields.as_slice() {
                [key, "ADMIN"] => (*key, Role::Admin),
                [key, t, a] => {
                    let who = owner(t, a).map_err(io::Error::other)?;
                    if who.0 .0 == 0 {
                        return Err(io::Error::other("tenant 0 is reserved"));
                    }
                    (*key, Role::Trader(who))
                }
                _ => return Err(io::Error::other("invalid SIMX_ACCESS_FILE")),
            };
            if !(16..=256).contains(&token.len()) || map.insert(token.into(), role).is_some() {
                return Err(io::Error::other("invalid or duplicate token"));
            }
        }
        if !map.values().any(|role| *role == Role::Admin) {
            return Err(io::Error::other("missing ADMIN credential"));
        }
        Ok(Self(map))
    }
}

pub struct Connection<'a> {
    access: &'a Access,
    venue: &'a Arc<Mutex<Venue>>,
    role: Option<Role>,
    cod: bool,
    cleanup: Vec<String>,
}
impl<'a> Connection<'a> {
    pub fn new(access: &'a Access, venue: &'a Arc<Mutex<Venue>>) -> Self {
        Self {
            access,
            venue,
            role: (!access.enabled()).then_some(Role::Admin),
            cod: false,
            cleanup: vec![],
        }
    }
    pub fn admin(&self) -> bool {
        self.role == Some(Role::Admin)
    }
    pub fn control(&mut self, line: &str) -> Option<&'static str> {
        match line.split_whitespace().collect::<Vec<_>>().as_slice() {
            ["AUTH", token] if self.role.is_none() => {
                self.role = self.access.0.get(*token).copied();
                Some(if self.role.is_some() {
                    "OK AUTH"
                } else {
                    "ERR authentication failed"
                })
            }
            _ if self.role.is_none() => Some("ERR authentication required"),
            ["COD", "ON"] => {
                self.cod = true;
                Some("OK COD ON")
            }
            ["COD", "OFF"] => {
                self.cod = false;
                self.cleanup.clear();
                Some("OK COD OFF")
            }
            _ => None,
        }
    }
    pub fn request(&mut self, v: &mut Venue, line: &str) -> String {
        let normalized = line.split_whitespace().collect::<Vec<_>>().join(" ");
        let (symbol, cmd) = v.split(&normalized);
        let args = cmd.split_whitespace().collect::<Vec<_>>();
        let mut cancel = None;
        match args.as_slice() {
            [op @ ("NEW" | "STOP" | "REPLACE" | "AMENDSTOP" | "CANCEL"), t, a, id, ..] => {
                if !self.admin() && !matches!(self.role,Some(Role::Trader(w)) if owner(t,a)==Ok(w))
                {
                    return "ERR account denied".into();
                }
                if self.cod && matches!(*op, "NEW" | "STOP") {
                    cancel = Some(format!("{symbol} CANCEL {t} {a} {id}"))
                }
            }
            ["PING" | "INFO" | "QUOTE" | "DEPTH" | "STATUS" | "INDICATIVE" | "BARS"] => (),
            _ if !self.admin() => return "ERR operator required".into(),
            _ => (),
        }
        let reply = v.request(&normalized);
        if reply.starts_with("OK ") {
            if let Some(c) = cancel {
                self.cleanup.push(c)
            }
        }
        reply
    }
}
impl Drop for Connection<'_> {
    fn drop(&mut self) {
        if self.cleanup.is_empty() {
            return;
        }
        if let Ok(mut venue) = self.venue.lock() {
            for cmd in &self.cleanup {
                venue.request(cmd);
            }
        }
    }
}

#[test]
fn scoped_account_disconnect() {
    let a =
        Access::parse("testonly-admin-credential ADMIN\ntestonly-local-credential 8 9").unwrap();
    let v = Arc::new(Mutex::new(
        Venue::load(crate::venue::CONFIG, "ALP", false, None).unwrap(),
    ));
    {
        let mut c = Connection::new(&a, &v);
        assert_eq!(c.control("PING"), Some("ERR authentication required"));
        assert_eq!(c.control("AUTH testonly-local-credential"), Some("OK AUTH"));
        let mut locked = v.lock().unwrap();
        for cmd in [
            "NEW 8 1 1 BUY 1 10 DAY",
            "VENUE KILL ALL",
            "BET LIMITS 0 0 0 0 0 0",
            "ALP ORDERS",
        ] {
            assert!(c.request(&mut locked, cmd).starts_with("ERR"))
        }
        assert!(c
            .request(&mut locked, "NEW 8 9 2 BUY 1 10 DAY")
            .starts_with("OK"));
        assert_eq!(c.control("COD ON"), Some("OK COD ON"));
        assert!(c
            .request(&mut locked, "NEW 8 9 3 BUY 2 10 GTC")
            .starts_with("OK"));
        assert!(c
            .request(&mut locked, "BET STOP 8 9 4 BUY 1 11 12 LIMIT")
            .starts_with("OK"));
    }
    let mut state = v.lock().unwrap();
    assert_eq!(state.request("DEPTH"), "OK Buy [1@10.00] Sell []");
    assert_eq!(state.request("BET STOPS"), "OK ");
}

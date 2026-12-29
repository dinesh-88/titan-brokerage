//! Immutable broker directory. Numeric IDs are local to their company and record kind.
use std::collections::BTreeMap;
use titan_domain::{Account, Owner, Tenant};

#[derive(Default)]
pub struct Directory {
    companies: BTreeMap<Tenant, Company>,
    sessions: BTreeMap<String, Owner>,
}
#[derive(Default)]
struct Company {
    name: String,
    branches: BTreeMap<u64, String>,
    desks: BTreeMap<u64, Child>,
    clients: BTreeMap<u64, Child>,
    accounts: BTreeMap<Account, Child>,
}
struct Child {
    parent: u64,
    name: String,
}

#[derive(Debug, PartialEq)]
pub struct Assignment<'a> {
    pub owner: Owner,
    pub company: &'a str,
    pub branch: (u64, &'a str),
    pub desk: (u64, &'a str),
    pub client: (u64, &'a str),
    pub account: &'a str,
}

fn id(value: &str) -> Result<u64, &'static str> {
    value
        .parse()
        .ok()
        .filter(|n: &u64| *n > 0 && n.to_string() == value)
        .ok_or("expected positive numeric ID")
}
fn add<K: Ord, V>(map: &mut BTreeMap<K, V>, key: K, value: V) -> Result<(), &'static str> {
    if map.insert(key, value).is_some() {
        return Err("duplicate ID or FIX session");
    }
    Ok(())
}
impl Directory {
    /// Parents must precede children. Reject the entire file on any invalid record.
    pub fn parse(input: &str) -> Result<Self, String> {
        let mut d = Self::default();
        for (index, line) in input.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            d.insert(line)
                .map_err(|why| format!("broker structure line {}: {why}", index + 1))?;
        }
        if d.companies.is_empty() {
            return Err("no companies configured".into());
        }
        Ok(d)
    }
    fn insert(&mut self, line: &str) -> Result<(), &'static str> {
        let mut parts = line.split_whitespace();
        let mut next = || parts.next().ok_or("missing field");
        let kind = next()?;
        let tenant = Tenant(id(next()?)?);
        let local = if kind == "COMPANY" {
            None
        } else {
            Some(id(next()?)?)
        };
        let parent = if matches!(kind, "DESK" | "CLIENT" | "ACCOUNT") {
            Some(id(next()?)?)
        } else {
            None
        };
        let session = if kind == "ACCOUNT" {
            Some(next()?)
        } else {
            None
        };
        let name = parts.collect::<Vec<_>>().join(" ");
        if name.is_empty() || name.chars().any(char::is_control) {
            return Err("invalid or missing name");
        }
        if kind == "COMPANY" {
            return add(
                &mut self.companies,
                tenant,
                Company {
                    name,
                    ..Default::default()
                },
            );
        }
        let c = self.companies.get_mut(&tenant).ok_or("unknown company")?;
        let key = local.ok_or("missing ID")?;
        if kind == "BRANCH" {
            return add(&mut c.branches, key, name);
        }
        let parent = parent.ok_or("unknown record type")?;
        let child = Child { parent, name };
        match kind {
            "DESK" if c.branches.contains_key(&parent) => add(&mut c.desks, key, child),
            "CLIENT" if c.desks.contains_key(&parent) => add(&mut c.clients, key, child),
            "ACCOUNT" if c.clients.contains_key(&parent) => {
                let session = session.ok_or("missing session")?;
                if session.len() > 32
                    || session == "SIMX"
                    || !session
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                {
                    return Err("invalid gateway session");
                }
                let account = Account(key);
                add(&mut c.accounts, account, child)?;
                add(&mut self.sessions, session.into(), Owner(tenant, account))
            }
            _ => Err("parent not found in this company"),
        }
    }
    pub fn assignment(&self, session: &str) -> Option<Assignment<'_>> {
        let owner = *self.sessions.get(session)?;
        let c = self.companies.get(&owner.0)?;
        let a = c.accounts.get(&owner.1)?;
        let client = c.clients.get(&a.parent)?;
        let desk = c.desks.get(&client.parent)?;
        Some(Assignment {
            owner,
            company: &c.name,
            branch: (desk.parent, c.branches.get(&desk.parent)?),
            desk: (client.parent, &desk.name),
            client: (a.parent, &client.name),
            account: &a.name,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = include_str!("../../../config/structure.txt");
    #[test]
    fn matching_names_and_ids_stay_local() {
        let d = Directory::parse(&SAMPLE.replace("Bravo Securities", "Alpha Securities")).unwrap();
        let a = d.assignment("ALPHA").unwrap();
        let b = d.assignment("BRAVO").unwrap();
        assert_eq!(a.company, b.company);
        assert_eq!(a.client, b.client);
        assert_eq!(a.owner, Owner(Tenant(11), Account(1)));
        assert_eq!(b.owner, Owner(Tenant(22), Account(1)));
        assert!(d.assignment("UNKNOWN").is_none());
    }
    #[test]
    fn no_parent_lookup_across_firms() {
        for row in [
            "DESK 33 2 1 Local",
            "CLIENT 33 2 1 Local",
            "ACCOUNT 33 2 1 TEST Local",
        ] {
            assert!(Directory::parse(&format!("{SAMPLE}COMPANY 33 Other\n{row}")).is_err());
        }
    }
    #[test]
    fn invalid_or_duplicate_records_fail() {
        for row in [
            "BRANCH 11 1 Central",
            "COMPANY 0 X",
            "COMPANY 11 Another",
            "BRANCH 11 2",
            "ACCOUNT 22 2 1 ALPHA Extra",
            "ACCOUNT 22 1 1 OTHER Extra",
            "COMPANY 01 X",
            "OTHER 11 1 Name",
        ] {
            assert!(
                Directory::parse(&format!("{SAMPLE}{row}")).is_err(),
                "{row}"
            );
        }
    }
}

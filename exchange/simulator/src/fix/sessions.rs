//! A configured SenderCompID owns one sequence space and one active socket.
use super::*;
#[derive(Default)]
pub(super) struct Profile {
    pub name: String,
    pub source: String,
    pub owner: String,
    pub md: bool,
    password: Option<String>,
}
impl Profile {
    fn binding(&self) -> String {
        if self.md {
            "MD".into()
        } else if self.name == self.source {
            format!("TRADE {}", self.owner)
        } else {
            format!("COPY {}", self.source)
        }
    }
}
fn profiles(cfg: &str) -> io::Result<BTreeMap<String, Profile>> {
    let mut list = BTreeMap::new();
    for row in cfg
        .lines()
        .map(str::trim)
        .filter(|r| !r.is_empty() && !r.starts_with('#'))
    {
        let fields = row.split_whitespace().collect::<Vec<_>>();
        let mut p = Profile::default();
        let (name, password) = match fields.as_slice() {
            [name, "MD", key] => {
                p.md = true;
                p.source = name.to_string();
                (*name, *key)
            }
            [name, "TRADE", tenant, account, key] => {
                let owner = crate::owner(tenant, account).map_err(io::Error::other)?;
                if owner.0 .0 == 0 {
                    return Err(invalid());
                }
                p.source = name.to_string();
                p.owner = format!("{} {}", owner.0 .0, owner.1 .0);
                (*name, *key)
            }
            [name, "COPY", source, key] if name != source => {
                p.source = source.to_string();
                (*name, *key)
            }
            _ => {
                return Err(io::Error::other(
                    "expected CompID TRADE tenant account key or CompID COPY source key or CompID MD key",
                ))
            }
        };
        if name.len() > 32
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
            || name == "SIMX"
        {
            return Err(invalid());
        }
        p.name = name.into();
        if password != "-" {
            if !(16..=256).contains(&password.len())
                || !password.bytes().all(|c| c.is_ascii_graphic() && c != b'|')
            {
                return Err(io::Error::other("invalid local session key"));
            }
            p.password = Some(password.into());
        }
        if list.insert(name.into(), p).is_some() {
            return Err(io::Error::other("duplicate CompID"));
        }
    }
    if list.is_empty()
        || list.values().any(|p| {
            list.get(&p.source)
                .is_none_or(|s| s.source != s.name || (s.md && !p.md))
        })
    {
        return Err(io::Error::other("missing trading session"));
    }
    Ok(list)
}
type Links = BTreeMap<String, Mutex<Link>>;
fn accept(mut s: TcpStream, venue: &Shared, links: &Links) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut input = [0; 4096];
    let mut bytes = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let first = loop {
        let n = s.read(&mut input)?;
        if n == 0 || Instant::now() > deadline || bytes.len() + n > 16384 {
            return Err(invalid());
        }
        bytes.extend_from_slice(&input[..n]);
        if let Some(fields) = parse(&mut bytes.clone())? {
            break fields;
        }
    };
    if get(&first, 35) != "A"
        || get(&first, 98) != "0"
        || !matches!(get(&first, 108).parse::<u64>(), Ok(1..=120))
    {
        return Err(invalid());
    }
    let mut link = links
        .get(get(&first, 49))
        .ok_or_else(invalid)?
        .try_lock()
        .map_err(|_| io::Error::other("session already connected"))?;
    if link
        .profile
        .password
        .as_ref()
        .is_some_and(|p| p != get(&first, 554))
    {
        return Err(io::Error::other("logon denied"));
    }
    let result = connection(&mut s, venue, &mut link, bytes);
    let mut state = venue.lock().unwrap();
    state.recovery.online.remove(&link.profile.name);
    for cmd in link.cleanup.drain(..) {
        if let Err(e) = state.dispatch(&cmd) {
            if e != "unknown order" {
                eprintln!("disconnect cleanup: {e}")
            }
        }
    }
    drop(state);
    drop(link);
    result
}
pub(super) fn start(venue: Shared, require_keys: bool) -> io::Result<()> {
    let port = std::env::var("SIMX_FIX_PORT")
        .unwrap_or_else(|_| "9001".into())
        .parse::<u16>()
        .map_err(io::Error::other)?;
    if port == 0 {
        return Ok(());
    }
    let input = match std::env::var_os("SIMX_FIX_CONFIG") {
        Some(path) => std::fs::read_to_string(path)?,
        None => "BROKER TRADE 1 1 -\nTITAN_MD MD -".to_string(),
    };
    let config = profiles(&input)?;
    if require_keys && config.values().any(|p| p.password.is_none()) {
        return Err(io::Error::other(
            "native access controls require passwords for all configured FIX sessions",
        ));
    }
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    let mut links = Links::new();
    {
        let mut state = venue.lock().unwrap();
        for p in config.values() {
            if state
                .recovery
                .bindings
                .get(&p.name)
                .is_some_and(|prior| prior != &p.binding())
            {
                return Err(io::Error::other(
                    "session identity changed for existing journal",
                ));
            }
        }
        for (name, profile) in config {
            let mut link = state.recovery.links.remove(&name).unwrap_or_default();
            if !state.recovery.bindings.contains_key(&name) {
                let ms = state.time();
                state
                    .persist(ms, &format!("@SESSION {name} @BIND {}", profile.binding()))
                    .map_err(io::Error::other)?;
            }
            state
                .recovery
                .bindings
                .insert(name.clone(), profile.binding());
            link.profile = profile;
            link.store = Some(venue.clone());
            links.insert(name, Mutex::new(link));
        }
    }
    println!(
        "SIMX FIX 4.4 on 127.0.0.1:{port} ({} sessions)",
        links.len()
    );
    let links = Arc::new(links);
    thread::spawn(move || {
        for socket in listener.incoming().flatten() {
            if Arc::strong_count(&links) > 64 {
                continue;
            }
            let shared = venue.clone();
            let peers = links.clone();
            let _ = thread::Builder::new().spawn(move || {
                if let Err(e) = accept(socket, &shared, &peers) {
                    eprintln!("FIX: {e}")
                }
            });
        }
    });
    Ok(())
}
#[test]
fn validate_profiles() {
    assert!(profiles("FEED MD -").is_ok());
    assert!(profiles("FEED MD -\nC COPY FEED -").is_err());
    assert!(profiles("A TRADE 1 1 -\nB COPY A -").is_ok());
    for bad in [
        "A COPY B -",
        "A TRADE 1 2 -\nA TRADE 2 3 -",
        "A TRADE 0 1 -",
        "A COPY A -",
        "A TRADE 1 1 short",
    ] {
        assert!(profiles(bad).is_err())
    }
}

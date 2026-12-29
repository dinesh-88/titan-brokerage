//! Interactive SIMX initiator. One owner per FIX session.
mod commands;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::{self, File, OpenOptions},
    io::{self, BufRead, Read, Seek, Write},
    net::{Ipv4Addr, TcpStream},
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use titan_fix::{decode, frame};
type Result<T> = io::Result<T>;
fn bad() -> io::Error {
    io::Error::other("invalid session data")
}
pub fn field<'a>(msg: &'a str, tag: &str) -> Option<&'a str> {
    msg.split('|').find_map(|x| x.strip_prefix(tag))
}
fn number(s: &str) -> Result<u64> {
    s.parse()
        .ok()
        .filter(|n| (1..u64::MAX).contains(n))
        .ok_or_else(bad)
}

struct Lock(PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}
/// Session callbacks are serialized with the FIX journal and socket.
pub trait Application {
    fn header(&self) -> Option<String> {
        None
    }
    fn query(&self, _line: &str) -> bool {
        false
    }
    fn check(&self, _msg: &str) -> std::result::Result<(), &'static str> {
        Ok(())
    }
    fn event(&mut self, _record: &str) -> std::result::Result<(), &'static str> {
        Ok(())
    }
}
impl Application for () {}
struct Session {
    app: Box<dyn Application>,
    name: String,
    pass: String,
    port: u16,
    tx: u64,
    rx: u64,
    log: File,
    watch: BTreeSet<String>,
    copy: bool,
    failed: bool,
    _lock: Lock,
}
impl Session {
    fn open(mut app: Box<dyn Application>) -> Result<Self> {
        let name = env::var("BROKER_ID").unwrap_or("BROKER".into());
        if name.is_empty()
            || name.len() > 32
            || !name
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        {
            return Err(bad());
        }
        let port = env::var("SIMX_FIX_PORT")
            .unwrap_or("9001".into())
            .parse()
            .map_err(|_| bad())?;
        let pass = env::var("BROKER_PASSWORD").unwrap_or_default();
        if !pass.is_empty()
            && (!(16..=256).contains(&pass.len())
                || !pass.bytes().all(|b| b.is_ascii_graphic() && b != b'|'))
        {
            return Err(bad());
        }
        let dir = PathBuf::from(env::var("BROKER_DATA").unwrap_or("data/gateway".into()));
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{port}-{name}"));
        fs::create_dir(path.with_extension("lock"))
            .map_err(|e| io::Error::other(format!("session lock {}.lock: {e}", path.display())))?;
        let lock = Lock(path.with_extension("lock"));
        let mut log = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path.with_extension("journal"))?;
        let header = app.header();
        if log.metadata()?.len() == 0 {
            if let Some(h) = &header {
                writeln!(log, "APP {h}")?;
                log.sync_data()?;
            }
        }
        let (mut tx, mut rx) = (1, 1);
        log.rewind()?;
        let mut input = io::BufReader::new(&log);
        let mut line = String::new();
        if let Some(h) = header {
            input.read_line(&mut line)?;
            if line != format!("APP {h}\n") {
                return Err(io::Error::other(
                    "OMS requires a matching OMS journal and opening balance",
                ));
            }
            line.clear();
        }
        while input.read_line(&mut line)? > 0 {
            let mut items = line.strip_suffix('\n').ok_or_else(bad)?.splitn(3, ' ');
            tx = number(items.next().ok_or_else(bad)?)?;
            rx = number(items.next().ok_or_else(bad)?)?;
            let rest = items.next().ok_or_else(bad)?;
            if let Some((_, record)) = rest.split_once(' ') {
                app.event(record).map_err(io::Error::other)?;
            }
            line.clear();
        }
        Ok(Self {
            app,
            name,
            pass,
            port,
            tx,
            rx,
            log,
            watch: BTreeSet::new(),
            copy: env::var("BROKER_COPY").as_deref() == Ok("1"),
            failed: false,
            _lock: lock,
        })
    }
    fn record(&mut self, msg: &str) -> Result<()> {
        self.failed = true;
        writeln!(
            self.log,
            "{} {} {} {msg}",
            self.tx,
            self.rx,
            titan_fix::utc()
        )?;
        self.log.sync_data()?;
        self.app.event(msg).map_err(io::Error::other)?;
        self.failed = false;
        Ok(())
    }
    fn send(&mut self, s: &mut TcpStream, msg: &str) -> Result<()> {
        let wire = frame(&self.name, "SIMX", self.tx, msg, None);
        self.tx += 1;
        self.record(&format!("OUT {msg}"))?;
        s.write_all(wire.as_bytes())
    }
    fn connect(&mut self, commands: &Receiver<(Instant, String)>) -> Result<()> {
        let mut s = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port))?;
        s.set_nodelay(true)?;
        s.set_write_timeout(Some(Duration::from_secs(3)))?;
        s.set_read_timeout(Some(Duration::from_millis(25)))?;
        let mut login = format!("A|98=0|108=10|789={}", self.rx);
        if !self.pass.is_empty() {
            login.push_str(&format!("|554={}", self.pass))
        }
        s.write_all(frame(&self.name, "SIMX", self.tx, &login, None).as_bytes())?;
        let mut data = vec![];
        let mut buf = [0; 16384];
        let mut pending = BTreeMap::new();
        let mut logged = false;
        let mut ready = None;
        let mut quit = None::<Instant>;
        let mut gap = None::<Instant>;
        let mut last = Instant::now();
        let mut beat = last;
        let mut tested = false;
        loop {
            match s.read(&mut buf) {
                Ok(0) => return Err(io::Error::other("peer closed")),
                Ok(n) => data.extend_from_slice(&buf[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e),
            }
            while let Some(msg) = decode(&mut data)? {
                if field(&msg, "49=") != Some("SIMX") || field(&msg, "56=") != Some(&self.name) {
                    return Err(bad());
                }
                let seq = number(field(&msg, "34=").ok_or_else(bad)?)?;
                let kind = field(&msg, "35=").ok_or_else(bad)?;
                last = Instant::now();
                tested = false;
                if !logged {
                    if kind == "5" {
                        let expected = number(field(&msg, "789=").ok_or_else(bad)?)?;
                        if expected.abs_diff(self.tx) != 1 || seq < self.rx {
                            self.failed = true;
                            return Err(io::Error::other(
                                "sequence mismatch; check paired journals",
                            ));
                        }
                        self.tx = expected;
                        self.record("LOGON sequence corrected; reconcile outstanding orders")?;
                        return Err(io::Error::other(
                            "sequence corrected; verify outstanding orders with STATUS",
                        ));
                    }
                    if kind != "A" || seq < self.rx {
                        self.failed = true;
                        return Err(io::Error::other("check SIMX and gateway journals"));
                    }
                    logged = true;
                    self.tx += 1;
                    self.record("OUT Logon accepted")?;
                }
                if kind == "5" {
                    if quit.is_some() && seq == self.rx {
                        self.rx += 1;
                        self.record(&format!("IN {msg}"))?;
                        println!("IN {msg}");
                        return Ok(());
                    }
                    return Err(io::Error::other("venue logout; check resend window"));
                }
                if seq < self.rx {
                    if field(&msg, "43=") == Some("Y") {
                        continue;
                    }
                    return Err(bad());
                }
                if seq > self.rx && gap.is_none() {
                    gap = Some(Instant::now());
                    self.send(&mut s, &format!("2|7={}|16={}", self.rx, seq - 1))?;
                }
                pending.insert(seq, msg);
                if pending.len() > 4096 {
                    return Err(bad());
                }
                while let Some(m) = pending.remove(&self.rx) {
                    let k = field(&m, "35=").ok_or_else(bad)?;
                    if k == "4" {
                        let next = number(field(&m, "36=").ok_or_else(bad)?)?;
                        if field(&m, "123=") != Some("Y") || next <= self.rx {
                            return Err(bad());
                        }
                        self.rx = next;
                    } else {
                        self.rx += 1
                    }
                    self.record(&format!("IN {m}"))?;
                    println!("IN {m}");
                    match k {
                        "1" => self.send(
                            &mut s,
                            &format!("0|112={}", field(&m, "112=").ok_or_else(bad)?),
                        )?,
                        "2" => return Err(io::Error::other("venue requests reconciliation")),
                        "Y" => {
                            if let Some(id) = field(&m, "262=") {
                                self.watch.remove(id);
                            }
                        }
                        _ => (),
                    }
                }
                if pending.is_empty() {
                    gap = None
                }
            }
            if quit.is_some_and(|t| t.elapsed().as_secs() > 3) {
                return Ok(());
            }
            if last.elapsed().as_secs() >= 20 || gap.is_some_and(|t| t.elapsed().as_secs() > 10) {
                return Err(io::Error::other("session timeout"));
            }
            if !logged || gap.is_some() || quit.is_some() {
                continue;
            }
            if ready.is_none() {
                for sym in self.watch.clone() {
                    self.send(&mut s, &commands::message(&format!("WATCH {sym}")).unwrap())?;
                }
                ready = Some(Instant::now());
                println!("READY {}", self.name);
            }
            if last.elapsed().as_secs() >= 10 && !tested {
                self.send(&mut s, "1|112=ping")?;
                tested = true
            }
            if beat.elapsed().as_secs() >= 10 {
                self.send(&mut s, "0")?;
                beat = Instant::now()
            }
            match commands.try_recv() {
                Err(TryRecvError::Empty) => (),
                Err(TryRecvError::Disconnected) => return Ok(()),
                Ok((_, line)) if line.trim().eq_ignore_ascii_case("quit") => {
                    self.send(&mut s, "5")?;
                    quit = Some(Instant::now())
                }
                Ok((submitted, line)) => {
                    if ready.is_some_and(|start| submitted < start) {
                        eprintln!("discarded offline command");
                        continue;
                    }
                    if self.copy {
                        eprintln!("read-only drop copy");
                        continue;
                    }
                    if self.app.query(&line) {
                        continue;
                    }
                    let Some(msg) = commands::message(&line) else {
                        eprintln!("invalid command");
                        continue;
                    };
                    if let Err(reason) = self.app.check(&msg) {
                        println!("REJECT {reason}");
                        continue;
                    }
                    if let Some(sym) = field(&msg, "262=") {
                        if field(&msg, "263=") == Some("1") {
                            if !self.watch.insert(sym.into()) {
                                continue;
                            }
                        } else {
                            self.watch.remove(sym);
                        }
                    }
                    self.send(&mut s, &msg)?;
                }
            }
        }
    }
}
pub fn run(app: impl Application + 'static) -> Result<()> {
    let mut session = Session::open(Box::new(app))?;
    let (tx, rx) = mpsc::sync_channel(64);
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send((Instant::now(), line)).is_err() {
                return;
            }
        }
        let _ = tx.send((Instant::now(), "QUIT".into()));
    });
    loop {
        match session.connect(&rx) {
            Ok(()) => return Ok(()),
            Err(e) if session.failed => return Err(e),
            Err(e) => eprintln!("DISCONNECTED {e}; retrying in 1s"),
        }
        while let Ok((_, line)) = rx.try_recv() {
            if line.trim().eq_ignore_ascii_case("quit") {
                return Ok(());
            }
            eprintln!("discarded offline command")
        }
        thread::sleep(Duration::from_secs(1));
    }
}

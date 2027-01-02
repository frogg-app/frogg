//! Daemon side of Frogg Workers. Workers dial in here; Playwright clients connect to a loopback port
//! and are passed to a free worker. CI jobs come in on the same port, over an HTTP API. The `frogg.workers` plugin runs this with `serve --json` and
//! talks to it over stdin and stdout, one JSON object per line.
mod api;
mod build;
mod crates;
mod download;
mod egress;
mod jobs;
mod origin;
mod providers;
mod run;
mod sources;
mod store;
mod toolchain;
mod tools;

use compute_worker::{
    frame::{Frame, Kind, BUILDS, BUILDS_AND_CI, CI, MAX_DATA, SANDBOX, SETTINGS, UPDATE, USAGE},
    keys,
    link::{Link, Writer},
    outbox::Drain,
    pairing, playwright,
    usage::Usage,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{self, BufRead, Read, Write},
    net::{Shutdown, TcpListener, TcpStream},
    sync::{
        atomic::{AtomicU32, AtomicUsize, Ordering},
        mpsc, Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};
use store::{Info, Prefs, Store};

const MAX_CONNECTIONS: usize = 32;
/// What a browser client or build may leave unread. Past it, only that one is cut off.
const UNREAD: usize = 128 << 20;
/// Computers waiting for an answer at once, so strangers on the network can't flood the owner.
const MAX_WAITING: usize = 8;
/// The oldest Frogg Worker this hub still works with. Workers and Frogg are released apart, and this
/// is all that ties them: raise it when the hub drops what an older worker needs.
const MIN_WORKER: &str = "0.3.0";

/// Prints a line, without waiting for whoever reads them: the threads that listen to the computers say
/// things too, and must not stand still while the plugin is busy.
fn print(line: String) {
    static LINES: OnceLock<mpsc::Sender<String>> = OnceLock::new();
    let lines = LINES.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::spawn(move || rx.iter().for_each(|l| println!("{l}")));
        tx
    });
    let _ = lines.send(line);
}

struct Peer {
    conn: u32,
    info: Info,
    /// What this host gives it, of what it takes.
    prefs: Prefs,
    /// Older than [`MIN_WORKER`]: listed, with what it needs, and given no work.
    old: bool,
    writer: Writer,
    /// Browser connections it accepts right now; 0 while paused or not approved.
    slots: usize,
    why: String,
    /// Whole PC, sandbox, limit; as `Kind::Load`.
    load: Option<[u8; 3]>,
    /// How busy its PC is. Older workers don't say.
    knows_usage: bool,
    usage: Option<Usage>,
    /// It can be asked to update, and how that went, in its words.
    knows_update: bool,
    update: Option<String>,
    /// It can run without a sandbox, and its owner lets Frogg turn it off.
    knows_sandbox: bool,
    may_go_bare: bool,
    /// Its own settings can be seen and changed here.
    knows_settings: bool,
    own: BTreeMap<String, u32>,
    streams: HashMap<u32, Drain>,
    /// Playwright versions whose browsers it has, such as `1.66`.
    playwright: Vec<String>,
    /// It takes builds right now, though it may be busy with one.
    builds: bool,
    /// The build it runs, or the last one's project: its sandbox may still have that one's cache.
    build: Option<build::Client>,
    project: Option<[u8; 32]>,
    /// It knows about CI jobs, and takes them right now, though it may be busy.
    knows_ci: bool,
    ci: bool,
    /// The CI job it runs. Only this lets its connections out.
    run: Option<Arc<jobs::Link>>,
}

impl Peer {
    /// Ends all it was doing.
    fn drop_streams(&mut self, why: &str) {
        for (_, s) in self.streams.drain() {
            s.cut();
        }
        if let Some(b) = self.build.take() {
            b.end(why);
        }
        if let Some(r) = self.run.take() {
            r.end(jobs::Why::Worker(why.into()));
        }
    }

    /// Browsers it accepts now and this host gives it.
    fn takes_browsers(&self) -> usize {
        match self.prefs.browsers && !self.prefs.paused {
            true => self.slots,
            false => 0,
        }
    }

    fn takes_builds(&self) -> bool {
        self.builds && self.prefs.builds && !self.prefs.paused
    }

    fn takes_ci(&self) -> bool {
        self.ci && self.prefs.ci && !self.prefs.paused
    }

    /// Whether it can take a CI job now. One needs the computer's sandbox to itself.
    fn ci_state(&self) -> &'static str {
        if self.run.is_some() || self.build.is_some() || !self.streams.is_empty() {
            "busy"
        } else if self.takes_ci() {
            "free"
        } else if self.slots == 0 || self.prefs.paused {
            "paused"
        } else {
            "off"
        }
    }
}

struct Hub {
    store: Store,
    peers: Mutex<BTreeMap<String, Peer>>,
    next: AtomicU32,
    connections: AtomicUsize,
    json: bool,
    printed: Mutex<Value>,
    access: api::Access,
    api_clients: AtomicUsize,
    providers: providers::Providers,
    jobs: jobs::Jobs,
    rules: Arc<egress::Rules>,
    printed_ci: Mutex<Value>,
    /// Where a worker can join with a short code.
    desk: pairing::Desk,
}

fn main() {
    // Runs beside agents, and needs none of the hub's keys.
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") => std::process::exit(run::main(&args[1..])),
        Some("tools") => std::process::exit(tools::main(&args[1..])),
        Some("toolchain") => std::process::exit(toolchain::main(&args[1..])),
        _ => {}
    }
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// Says which port, since that is a setting the owner can change.
fn listen(host: &str, port: &str) -> io::Result<TcpListener> {
    let taken = |e: io::Error| match e.kind() {
        io::ErrorKind::AddrInUse => {
            io::Error::other(format!("port {port} is already in use on this host"))
        }
        _ => io::Error::other(format!("can't listen on port {port}: {e}")),
    };
    TcpListener::bind(format!("{host}:{port}")).map_err(taken)
}

fn run() -> io::Result<()> {
    let store = Store::open()?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = std::env::var("FROGG_WORKERS_PORT").unwrap_or_else(|_| "6970".into());
    let keys = keys::load_or_create(&store.dir.join("hub.key"))?;
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["serve"] => serve(store, keys, &port, false),
        ["serve", "--json"] => serve(store, keys, &port, true),
        ["link", host] => {
            println!(
                "{}",
                keys::make_link(&format!("{host}:{port}"), &keys.public)
            );
            Ok(())
        }
        ["approve", code] if store::is_code(code) => store.approve(code, &Info::default()),
        ["remove", code] => store.remove(code),
        _ => {
            eprintln!("usage: frogg-workers-hub serve [--json] | link <this host> | approve <code> | remove <code> | run ... | toolchain ... | tools ...");
            std::process::exit(2);
        }
    }
}

fn serve(store: Store, keys: keys::Keys, port: &str, json: bool) -> io::Result<()> {
    let client_port = std::env::var("FROGG_WORKERS_CLIENT_PORT").unwrap_or_else(|_| "6971".into());
    let clients = listen("127.0.0.1", &client_port)?;
    let workers = listen("0.0.0.0", port)?;
    let number = |p: &str| p.parse().unwrap_or(0);
    let rules = egress::Rules::new(vec![number(port), number(&client_port)]);
    // Set by a person, in the plugin's settings.
    rules.set(&std::env::var("FROGG_WORKERS_CI_ALLOW").unwrap_or_default());
    let hub = Arc::new(Hub {
        access: api::Access::create(&store.dir, number(&client_port))?,
        api_clients: AtomicUsize::new(0),
        providers: providers::Providers::open(&store.dir),
        jobs: jobs::Jobs::default(),
        rules: Arc::new(rules),
        printed_ci: Mutex::default(),
        store,
        peers: Mutex::default(),
        next: AtomicU32::new(1),
        connections: AtomicUsize::new(0),
        json,
        printed: Mutex::default(),
        desk: pairing::Desk::default(),
    });
    let keys = Arc::new(keys);
    if json {
        print(json!({ "event": "ready", "key": keys::base32(&keys.public) }).to_string());
        let h = hub.clone();
        std::thread::spawn(move || h.commands());
    } else {
        print(format!(
            "workers on port {port}, browsers on ws://127.0.0.1:{client_port}/"
        ));
    }
    hub.report();
    hub.report_ci();
    let h = hub.clone();
    std::thread::spawn(move || h.dispatch());
    let h = hub.clone();
    std::thread::spawn(move || {
        for s in clients.incoming().flatten() {
            let h = h.clone();
            std::thread::spawn(move || h.client(s));
        }
    });
    for s in workers.incoming().flatten() {
        if hub.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            hub.connections.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let (hub, keys) = (hub.clone(), keys.clone());
        std::thread::spawn(move || {
            let s = if download::is_http(&s) {
                download::answer(s).ok().flatten()
            } else {
                Some(s)
            };
            match s {
                Some(s) if pairing::is_pairing(&s) => hub.join(s, &keys),
                Some(s) => {
                    if let Ok(link) = Link::accept(s, &keys) {
                        hub.worker(link);
                    }
                }
                None => {}
            }
            hub.connections.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

impl Hub {
    /// `{ "cmd": "...", "code": "..." }`. Ends with the plugin. These are a person's decisions, so
    /// none of them is in the API.
    fn commands(&self) {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            let v: Value = serde_json::from_str(&line).unwrap_or_default();
            let code = v["code"].as_str().unwrap_or_default();
            let mut value = Value::Null;
            let known = self.peers.lock().unwrap().get(code).map(|p| p.info.clone());
            let done = match v["cmd"].as_str() {
                Some("approve") => match known.or_else(|| self.store.rejected(code)) {
                    Some(info) => self.store.approve(code, &info),
                    None => Err(io::Error::other("That computer is no longer waiting.")),
                },
                Some("pair-code") => self.desk.open().map(|c| value = c.into()),
                Some("reject") => {
                    self.store.reject(code, known.unwrap_or_default());
                    Ok(())
                }
                Some("update") => self.update(code),
                Some("sandbox-on") => self.ask_sandbox(code, true),
                Some("sandbox-off") => self.ask_sandbox(code, false),
                Some("own-settings") => self.ask_settings(code, &v["value"]),
                Some("settings") => self.set_prefs(code, &v["value"]),
                Some("remove") => {
                    let done = self.store.remove(code);
                    // Still connected: it would ask to join again at once.
                    if let (Ok(()), Some(info)) = (&done, known) {
                        self.store.reject(code, info);
                    }
                    done
                }
                Some("provider-allow") => {
                    self.providers.answer(code, Some(providers::State::Allowed))
                }
                Some("provider-block") => {
                    let state = Some(providers::State::Blocked);
                    let done = self.providers.answer(code, state);
                    self.jobs.cancel_all_of(code);
                    done
                }
                Some("provider-remove") => {
                    let done = self.providers.answer(code, None);
                    self.jobs.cancel_all_of(code);
                    done
                }
                Some("cancel-job") => match self.jobs.get(code) {
                    Some(j) => {
                        j.cancel();
                        Ok(())
                    }
                    None => Err(io::Error::other("That job is gone.")),
                },
                Some("ci-allow") => match self.rules.set(code) {
                    bad if bad.is_empty() => Ok(()),
                    bad => Err(io::Error::other(format!("Not usable: {}", bad.join(", ")))),
                },
                _ => Err(io::Error::other("unknown command")),
            };
            let error = done.err().map(|e| e.to_string());
            print(
                json!({ "event": "reply", "id": v["id"], "error": error, "value": value })
                    .to_string(),
            );
            self.report();
            self.report_ci();
        }
        std::process::exit(0);
    }

    /// Prints the providers and their latest jobs when they changed.
    fn report_ci(&self) {
        let all = self.providers.list();
        let providers = all
            .iter()
            .map(|(id, p)| json!({ "id": id, "name": p.name, "state": p.state }));
        let jobs = self.jobs.all();
        let jobs = jobs.iter().rev().take(20).map(|j| j.view());
        let now = json!({ "event": "ci", "providers": providers.collect::<Vec<_>>(),
                          "jobs": jobs.collect::<Vec<_>>() });
        let mut last = self.printed_ci.lock().unwrap();
        if self.json && *last != now {
            print(now.to_string());
            *last = now;
        }
    }

    /// Prints the list of computers when it changed.
    fn report(&self) {
        let mut all: BTreeMap<String, Value> = BTreeMap::new();
        let row = |code: &str, i: &Info, state: &str| {
            let prefs = self.store.prefs(code);
            json!({ "code": code, "name": prefs.name(i), "pcName": i.name, "settings": prefs, "os": i.os, "version": i.version, "state": state,
                    "connected": false, "slots": 0, "jobs": 0, "why": "", "builds": false, "building": false,
                    "ci": false, "ciJob": null, "unsandboxed": i.unsandboxed })
        };
        let approved = self.store.approved();
        for (code, info) in &approved {
            all.insert(code.clone(), row(code, info, "approved"));
        }
        for (code, info) in self.store.all_rejected() {
            all.entry(code.clone())
                .or_insert_with(|| row(&code, &info, "rejected"));
        }
        for (code, p) in self.peers.lock().unwrap().iter() {
            let state = if approved.contains_key(code) {
                "approved"
            } else {
                "waiting"
            };
            let mut v = row(code, &p.info, state);
            v["connected"] = true.into();
            v["slots"] = p.takes_browsers().into();
            v["offers"] = json!({ "slots": p.slots, "builds": p.builds, "ci": p.ci });
            v["jobs"] = p.streams.len().into();
            v["why"] = p.why.clone().into();
            v["builds"] = p.takes_builds().into();
            v["building"] = p.build.is_some().into();
            v["ci"] = p.takes_ci().into();
            v["ciJob"] = p.run.is_some().into();
            v["load"] = p
                .load
                .filter(|_| !p.streams.is_empty() || p.build.is_some() || p.run.is_some())
                .map(|l| l.to_vec())
                .into();
            v["usage"] = json!(p.usage);
            v["canUpdate"] = p.knows_update.into();
            v["update"] = json!(p.update);
            v["sandbox"] = json!({ "known": p.knows_sandbox, "mayTurnOff": p.may_go_bare });
            v["own"] = json!({ "known": p.knows_settings, "values": p.own });
            all.insert(code.clone(), v);
        }
        let list = Value::from_iter(all.into_values());
        let mut last = self.printed.lock().unwrap();
        if *last == list {
            return;
        }
        if self.json {
            print(json!({ "event": "workers", "workers": list }).to_string());
        } else {
            print(format!("workers: {list}"));
        }
        *last = list;
    }

    fn worker(self: &Arc<Self>, mut link: Link) {
        let code = keys::code(&link.peer);
        if self.store.rejected(&code).is_some() {
            let _ = link.writer.send(&Frame::new(Kind::Rejected, 0, []));
            return;
        }
        // Says who it is before it shows up anywhere.
        let Ok(Frame {
            kind: Kind::Hello,
            data,
            ..
        }) = link.reader.recv()
        else {
            return;
        };
        let info = Info::from_hello(&data);
        let old = store::too_old(&info.version);
        let conn = self.next.fetch_add(1, Ordering::SeqCst);
        {
            let mut all = self.peers.lock().unwrap();
            let approved = self.store.approved();
            let waiting = all.keys().filter(|c| !approved.contains_key(*c)).count();
            if !approved.contains_key(&code) && waiting >= MAX_WAITING {
                return;
            }
            let writer = link.writer.clone();
            let why = match old {
                true => format!("needs Frogg Worker {MIN_WORKER} or newer"),
                false => String::new(),
            };
            let peer = Peer {
                conn,
                info,
                prefs: self.store.prefs(&code),
                old,
                writer,
                slots: 0,
                why,
                load: None,
                knows_usage: store::knows(&data, USAGE),
                knows_update: store::knows(&data, UPDATE),
                update: None,
                knows_sandbox: store::knows(&data, SANDBOX),
                may_go_bare: false,
                knows_settings: store::knows(&data, SETTINGS),
                own: BTreeMap::new(),
                usage: None,
                streams: HashMap::new(),
                playwright: store::playwright(&data),
                builds: false,
                build: None,
                project: None,
                knows_ci: store::knows(&data, CI),
                ci: false,
                run: None,
            };
            if let Some(mut old) = all.insert(code.clone(), peer) {
                old.writer.close();
                self.stop_all(&mut old, "that computer connected again");
            }
        }
        self.report();
        let (me, mine, writer) = (self.clone(), code.clone(), link.writer.clone());
        std::thread::spawn(move || me.watch_approval(&mine, &writer));
        let _ = self.read(&code, conn, &mut link);
        link.writer.close();
        let mut all = self.peers.lock().unwrap();
        if all.get(&code).is_some_and(|p| p.conn == conn) {
            let mut p = all.remove(&code).unwrap();
            if let Some(r) = p.run.take() {
                r.end(jobs::Why::Lost);
            }
            self.stop_all(&mut p, "that computer disconnected");
        }
        drop(all);
        self.report();
    }

    /// Checked for as long as the worker is connected, so removing one takes effect.
    fn watch_approval(&self, code: &str, writer: &Writer) {
        let (mut told, mut tick) = (false, 0u32);
        loop {
            let ok = self.store.approved().contains_key(code);
            let old = self.peers.lock().unwrap().get(code).is_some_and(|p| p.old);
            if ok && !told && !old {
                told = true;
                // An older worker takes only the exact word it knows.
                let all = self.peers.lock().unwrap();
                let p = all.get(code);
                let ci = p.is_some_and(|p| p.knows_ci);
                let usage = p.is_some_and(|p| p.knows_usage);
                let sandbox = p.is_some_and(|p| p.knows_sandbox);
                let settings = p.is_some_and(|p| p.knows_settings);
                drop(all);
                let mut knows = if ci { BUILDS_AND_CI } else { BUILDS }.to_vec();
                if usage {
                    knows.extend_from_slice(format!(",{USAGE}").as_bytes());
                }
                if sandbox {
                    knows.extend_from_slice(format!(",{SANDBOX}").as_bytes());
                }
                if settings {
                    knows.extend_from_slice(format!(",{SETTINGS}").as_bytes());
                }
                if writer.send(&Frame::new(Kind::Approved, 0, knows)).is_err() {
                    return;
                }
                self.report();
            } else if (!ok && told) || self.store.rejected(code).is_some() {
                let _ = writer.send(&Frame::new(Kind::Rejected, 0, []));
                return writer.close();
            }
            // Workers before 0.8.2 on Windows drop a tunnel that is quiet for 10 s.
            if tick % 4 == 0 && writer.send(&Frame::new(Kind::Ping, 0, [])).is_err() {
                return;
            }
            tick += 1;
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// Never waits for anything but the worker: what it stops reading for holds up all its jobs.
    fn read(&self, code: &str, conn: u32, link: &mut Link) -> io::Result<()> {
        loop {
            let f = link.reader.recv()?;
            let gated = matches!(
                f.kind,
                Kind::State
                    | Kind::Builds
                    | Kind::Ci
                    | Kind::Usage
                    | Kind::Sandbox
                    | Kind::Settings
            );
            let approved = !gated || self.store.approved().contains_key(code);
            let mut all = self.peers.lock().unwrap();
            let Some(p) = all.get_mut(code).filter(|p| p.conn == conn) else {
                return Ok(());
            };
            let approved = approved && !(gated && p.old);
            match f.kind {
                Kind::State if approved => {
                    p.slots = f.data.first().copied().unwrap_or(0) as usize;
                    p.why = store::plain(&String::from_utf8_lossy(&f.data[f.data.len().min(1)..]));
                    drop(all);
                    self.report();
                }
                Kind::Builds if approved => {
                    p.builds = f.data == [1];
                    drop(all);
                    self.report();
                }
                Kind::Ci if approved => {
                    p.ci = f.data == [1];
                    drop(all);
                    self.report();
                }
                Kind::Data if p.run.as_ref().is_some_and(|r| r.id == f.stream) => {
                    let r = p.run.clone().unwrap();
                    drop(all);
                    r.pass(&f.data);
                }
                // From anything but a CI job, a connection goes nowhere.
                Kind::Net => {
                    let r = p.run.clone();
                    drop(all);
                    if let Some(r) = r {
                        r.egress.handle(&f);
                    }
                }
                Kind::Data if p.build.as_ref().is_some_and(|b| b.id == f.stream) => {
                    let b = p.build.clone().unwrap();
                    drop(all);
                    if let Some(code) = build::exit_code(&f.data) {
                        self.job_ends(b.id, Some(code == 0), &format!("exit code {code}"));
                    }
                    b.pass(&f.data);
                }
                Kind::Data => {
                    if p.streams.get(&f.stream).is_some_and(|s| !s.push(&f.data)) {
                        p.streams.remove(&f.stream);
                    }
                }
                Kind::Load => {
                    p.load = f.data[..].try_into().ok();
                    drop(all);
                    self.report();
                }
                // Only what it was asked for.
                Kind::Update if p.update.is_some() => {
                    p.update = Some(store::plain(&String::from_utf8_lossy(&f.data)));
                    drop(all);
                    self.report();
                }
                Kind::Sandbox if approved => {
                    p.may_go_bare = f.data == [1];
                    drop(all);
                    self.report();
                }
                Kind::Settings if approved => {
                    p.own = store::own_settings(&f.data);
                    drop(all);
                    self.report();
                }
                Kind::Usage if approved => {
                    p.usage = Usage::read(&f.data);
                    drop(all);
                    self.report();
                }
                Kind::Close => {
                    self.log(code, &f.data);
                    if let Some(s) = p.streams.remove(&f.stream) {
                        let why = store::plain(&String::from_utf8_lossy(&f.data));
                        let ok = (!why.is_empty()).then_some(false);
                        self.job_ends(f.stream, ok, &why);
                        s.finish();
                    } else if let Some(r) = p.run.take_if(|r| r.id == f.stream) {
                        drop(all);
                        let why = store::plain(&String::from_utf8_lossy(&f.data));
                        r.end(jobs::Why::Worker(why));
                    } else if let Some(b) = p.build.take_if(|b| b.id == f.stream) {
                        drop(all);
                        let why = store::plain(&String::from_utf8_lossy(&f.data));
                        self.job_ends(b.id, Some(false), &why);
                        b.end(&why);
                    }
                }
                Kind::Reset => {
                    self.log(code, &f.data);
                    p.project = None;
                    self.stop_all(p, &store::plain(&String::from_utf8_lossy(&f.data)));
                }
                _ => {}
            }
        }
    }

    /// Has a worker look for its update now. It decides by itself what it takes, if anything.
    fn update(&self, code: &str) -> io::Result<()> {
        let approved = self.store.approved().contains_key(code);
        let mut all = self.peers.lock().unwrap();
        let p = all
            .get_mut(code)
            .filter(|_| approved)
            .ok_or_else(|| io::Error::other("That computer isn't connected."))?;
        if !p.knows_update {
            return Err(io::Error::other(
                "That worker is too old for this. It updates by itself within 6 hours.",
            ));
        }
        p.update = Some("Asked to update".into());
        let writer = p.writer.clone();
        drop(all);
        writer.send(&Frame::new(Kind::Update, 0, []))
    }

    /// Has a worker turn its sandbox on or off. It connects again once it is done. Before 0.8.14 its
    /// owner had to allow an off first.
    fn ask_sandbox(&self, code: &str, on: bool) -> io::Result<()> {
        let approved = self.store.approved().contains_key(code);
        let all = self.peers.lock().unwrap();
        let p = all
            .get(code)
            .filter(|_| approved)
            .ok_or_else(|| io::Error::other("That computer isn't connected."))?;
        let why = if !p.knows_sandbox {
            "That worker can't change its sandbox from here."
        } else if !on && !p.may_go_bare {
            "Update Frogg Worker on that computer to turn its sandbox off from here."
        } else {
            let writer = p.writer.clone();
            drop(all);
            return writer.send(&Frame::new(Kind::Sandbox, 0, [on.into()]));
        };
        Err(io::Error::other(why))
    }

    /// Has a worker change settings of its own. It keeps them within its limits, and says how they are
    /// then.
    fn ask_settings(&self, code: &str, value: &Value) -> io::Result<()> {
        let asked = store::setting_changes(value)
            .ok_or_else(|| io::Error::other("Those aren't settings of a worker."))?;
        let approved = self.store.approved().contains_key(code);
        let all = self.peers.lock().unwrap();
        let p = all
            .get(code)
            .filter(|_| approved)
            .ok_or_else(|| io::Error::other("That computer isn't connected."))?;
        if !p.knows_settings {
            return Err(io::Error::other(
                "That worker is too old to change its settings from here.",
            ));
        }
        let writer = p.writer.clone();
        drop(all);
        writer.send(&Frame::new(Kind::Settings, 0, serde_json::to_vec(&asked)?))
    }

    /// What a person set for a worker. It counts for the next job.
    fn set_prefs(&self, code: &str, value: &Value) -> io::Result<()> {
        if !self.store.approved().contains_key(code) {
            return Err(io::Error::other("That computer isn't a worker here."));
        }
        // Held throughout, so one that connects meanwhile doesn't keep the old ones.
        let mut all = self.peers.lock().unwrap();
        self.store.set_prefs(code, Prefs::deserialize(value)?)?;
        if let Some(p) = all.get_mut(code) {
            p.prefs = self.store.prefs(code);
        }
        Ok(())
    }

    /// Approves the worker that knows the code a person made. It connects as usual afterwards.
    fn join(&self, s: TcpStream, keys: &keys::Keys) {
        let done = self.desk.accept(s, &keys.public, |key, about| {
            let (code, info) = (keys::code(key), Info::from_hello(about));
            self.store.approve(&code, &info)?;
            if self.json {
                print(json!({ "event": "joined", "code": code, "name": info.name }).to_string());
            }
            Ok(())
        });
        if let Err(e) = done {
            self.log("pairing", e.to_string().as_bytes());
        }
        self.report();
    }

    /// Why a worker refused or stopped a job, in its words.
    fn log(&self, code: &str, why: &[u8]) {
        let why = store::plain(&String::from_utf8_lossy(why));
        if why.is_empty() {
            return;
        }
        if self.json {
            print(json!({ "event": "log", "message": format!("{code}: {why}") }).to_string());
        } else {
            print(format!("{code}: {why}"));
        }
    }

    /// What the plugin keeps of a worker's jobs. It puts together what comes for one `id`; once a job
    /// has ended, nothing changes it.
    fn job(&self, id: u32, what: Value) {
        if self.json {
            print(json!({ "event": "job", "id": id, "job": what }).to_string());
        }
    }

    fn job_starts(&self, id: u32, kind: &str, what: Value) {
        let has = |p: &Peer| {
            p.streams.contains_key(&id)
                || p.build.as_ref().is_some_and(|b| b.id == id)
                || p.run.as_ref().is_some_and(|r| r.id == id)
        };
        let all = self.peers.lock().unwrap();
        let Some(code) = all.iter().find(|(_, p)| has(p)).map(|(c, _)| c.clone()) else {
            return;
        };
        drop(all);
        let mut job = what;
        job["worker"] = code.into();
        job["kind"] = kind.into();
        job["started"] = jobs::now().into();
        self.job(id, job);
    }

    /// `ok` is `None` when nobody can tell, as for a browser.
    fn job_ends(&self, id: u32, ok: Option<bool>, result: &str) {
        self.job(
            id,
            json!({ "ended": jobs::now(), "ok": ok, "result": result }),
        );
    }

    /// Looked up beside the job, which doesn't wait for it.
    fn job_origin(&self, id: u32, from: Option<std::net::SocketAddr>, to: u16) {
        if !self.json {
            return;
        }
        let Some(from) = from else { return };
        std::thread::spawn(move || {
            if let Some(o) = origin::find(from.port(), to) {
                let (title, source) = (store::plain(&o.title), store::plain(&o.source));
                let job = json!({ "title": title, "source": source, "agent": o.agent });
                print(json!({ "event": "job", "id": id, "job": job }).to_string());
            }
        });
    }

    /// Ends all a worker was doing. CI jobs say so themselves.
    fn stop_all(&self, p: &mut Peer, why: &str) {
        for id in p
            .streams
            .keys()
            .copied()
            .chain(p.build.iter().map(|b| b.id))
        {
            self.job_ends(id, Some(false), why);
        }
        p.drop_streams(why);
    }

    fn client(&self, mut s: TcpStream) {
        let _ = s.set_nodelay(true);
        if build::is_build(&s) {
            return self.build(s);
        }
        if api::is_api(&s) {
            return self.api(s);
        }
        // Before a sandbox starts for a browser that couldn't be used.
        let mut head = peek_head(&s);
        let asked = playwright::asked(&head);
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let mut other_version = false;
        let picked = {
            // `slots` stays 0 until a worker is approved, and goes away with it.
            let mut all = self.peers.lock().unwrap();
            let free = all
                .values_mut()
                .filter(|p| p.run.is_none() && p.takes_browsers() > p.streams.len());
            let fits = |p: &&mut Peer| {
                let fits = asked.as_ref().is_none_or(|v| p.playwright.contains(v));
                other_version |= !fits;
                fits
            };
            free.filter(fits)
                .max_by_key(|p| p.takes_browsers() - p.streams.len())
                .and_then(|p| {
                    p.streams
                        .insert(id, Drain::new(s.try_clone().ok()?, UNREAD));
                    Some(p.writer.clone())
                })
        };
        let Some(writer) = picked else {
            let why = if other_version {
                "428 No Frogg Worker has this Playwright version"
            } else {
                "503 No Frogg Worker is free"
            };
            // Closing with it unread would drop the answer too.
            let _ = s.read(&mut head);
            let end = "Content-Length: 0\r\nConnection: close";
            let _ = s.write_all(format!("HTTP/1.1 {why}\r\n{end}\r\n\r\n").as_bytes());
            return;
        };
        self.report();
        self.job_starts(id, "browser", json!({}));
        let port = s.local_addr().map_or(0, |a| a.port());
        self.job_origin(id, s.peer_addr().ok(), port);
        let mut ok = writer.send(&Frame::new(Kind::Open, id, [])).is_ok();
        let mut b = vec![0; MAX_DATA];
        while ok {
            match s.read(&mut b) {
                Ok(n @ 1..) => ok = writer.send(&Frame::new(Kind::Data, id, &b[..n])).is_ok(),
                _ => break,
            }
        }
        let _ = writer.send(&Frame::new(Kind::Close, id, []));
        for p in self.peers.lock().unwrap().values_mut() {
            if let Some(s) = p.streams.remove(&id) {
                s.cut();
            }
        }
        self.job_ends(id, None, "");
        self.report();
    }
}

/// The head of a browser client's request, left in place for the worker.
fn peek_head(s: &TcpStream) -> Vec<u8> {
    let until = Instant::now() + Duration::from_secs(10);
    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
    let mut b = vec![0; playwright::MAX_HEAD];
    let n = loop {
        let n = s.peek(&mut b).unwrap_or(0);
        if n == 0 || n == b.len() || playwright::whole(&b[..n]) || Instant::now() > until {
            break n;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let _ = s.set_read_timeout(None);
    b.truncate(n);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use compute_worker::net::{self, Op};

    fn hub(dir: &std::path::Path, allow: &str) -> Arc<Hub> {
        let rules = egress::Rules::default();
        rules.set(allow);
        Arc::new(Hub {
            access: api::Access::create(dir, 1).unwrap(),
            api_clients: AtomicUsize::new(0),
            providers: providers::Providers::open(dir),
            jobs: jobs::Jobs::default(),
            rules: Arc::new(rules),
            printed_ci: Mutex::default(),
            store: Store::at(dir.into()),
            peers: Mutex::default(),
            next: AtomicU32::new(1),
            connections: AtomicUsize::new(0),
            json: true,
            printed: Mutex::default(),
            desk: pairing::Desk::default(),
        })
    }

    /// An approved worker's end of the link.
    fn worker(hub: &Arc<Hub>, dir: &std::path::Path, hello: &str) -> Link {
        let (ours, theirs) = (dir.join("hub.key"), dir.join("worker.key"));
        let ours = keys::load_or_create(&ours).unwrap();
        let theirs = keys::load_or_create(&theirs).unwrap();
        let code = keys::code(&theirs.public);
        hub.store.approve(&code, &Info::default()).unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (h, public) = (hub.clone(), ours.public.clone());
        std::thread::spawn(move || {
            let link = Link::accept(l.accept().unwrap().0, &ours).unwrap();
            h.worker(link);
        });
        let link = Link::connect(s, &theirs, &public).unwrap();
        link.writer
            .send(&Frame::new(Kind::Hello, 0, hello.as_bytes()))
            .unwrap();
        link
    }

    #[test]
    fn only_a_worker_that_knows_ci_jobs_hears_of_them() {
        for (hello, word) in [
            (r#"{"version":"0.3.1"}"#, BUILDS),
            (r#"{"features":["ci"]}"#, BUILDS_AND_CI),
            (r#"{"features":["ci","usage"]}"#, b"builds,ci,usage"),
            (r#"{"features":["ci","sandbox"]}"#, b"builds,ci,sandbox"),
            (r#"{"features":["ci","settings"]}"#, b"builds,ci,settings"),
        ] {
            let d = tempfile::tempdir().unwrap();
            let mut link = worker(&hub(d.path(), ""), d.path(), hello);
            let f = link.reader.recv().unwrap();
            assert_eq!((f.kind, &f.data[..]), (Kind::Approved, word));
        }
    }

    #[test]
    fn a_worker_older_than_the_hub_works_with_gets_no_work() {
        assert!(store::too_old("0.2.9") && !store::too_old(MIN_WORKER));
        assert!(!store::too_old("0.10.0") && !store::too_old(""));
        let d = tempfile::tempdir().unwrap();
        let hub = hub(d.path(), "");
        let link = worker(&hub, d.path(), r#"{"version":"0.2.0"}"#);
        // It is approved, and still what it says about itself counts for nothing.
        link.writer
            .send(&Frame::new(Kind::State, 0, [4, b'x']))
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let all = hub.peers.lock().unwrap();
        let p = all.values().next().unwrap();
        assert_eq!(p.slots, 0);
        assert!(p.why.contains(MIN_WORKER));
    }

    #[test]
    fn a_sandbox_goes_off_only_where_the_owner_allows_it() {
        let d = tempfile::tempdir().unwrap();
        let hub = hub(d.path(), "");
        let mut link = worker(&hub, d.path(), r#"{"features":["sandbox"]}"#);
        assert_eq!(link.reader.recv().unwrap().kind, Kind::Approved);
        let code = hub.store.approved().into_keys().next().unwrap();
        assert!(hub.ask_sandbox(&code, false).is_err());
        hub.ask_sandbox(&code, true).unwrap();
        let mut next = || loop {
            let f = link.reader.recv().unwrap();
            if f.kind == Kind::Sandbox {
                return f.data;
            }
        };
        assert_eq!(next(), [1]);
        link.writer
            .send(&Frame::new(Kind::Sandbox, 0, [1]))
            .unwrap();
        let until = Instant::now() + Duration::from_secs(10);
        while hub.ask_sandbox(&code, false).is_err() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(next(), [0]);
        hub.peers
            .lock()
            .unwrap()
            .get_mut(&code)
            .unwrap()
            .knows_sandbox = false;
        assert!(hub.ask_sandbox(&code, true).is_err());
    }

    #[test]
    fn a_workers_own_settings_change_from_here() {
        let d = tempfile::tempdir().unwrap();
        let hub = hub(d.path(), "");
        let mut link = worker(&hub, d.path(), r#"{"features":["settings"]}"#);
        assert_eq!(link.reader.recv().unwrap().kind, Kind::Approved);
        let code = hub.store.approved().into_keys().next().unwrap();
        let ask = |v: Value| hub.ask_settings(&code, &v);
        let says = br#"{"idleCpuPercent":80,"acceptCi":0,"odd":1}"#;
        link.writer
            .send(&Frame::new(Kind::Settings, 0, &says[..]))
            .unwrap();
        ask(json!({ "idleCpuPercent": 90, "acceptCi": 1 })).unwrap();
        let f = loop {
            let f = link.reader.recv().unwrap();
            if f.kind == Kind::Settings {
                break f;
            }
        };
        let got: Value = serde_json::from_slice(&f.data).unwrap();
        assert_eq!(got, json!({ "idleCpuPercent": 90, "acceptCi": 1 }));
        for bad in [
            json!({ "noSandbox": 1 }),
            json!({ "idleMinutes": "x" }),
            json!([]),
        ] {
            assert!(ask(bad).is_err());
        }
        let want = json!({ "known": true, "values": { "idleCpuPercent": 80, "acceptCi": 0 } });
        let until = Instant::now() + Duration::from_secs(10);
        while hub.printed.lock().unwrap()[0]["own"] != want {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        // One that doesn't know of it is not asked.
        let set = |on| {
            hub.peers
                .lock()
                .unwrap()
                .get_mut(&code)
                .unwrap()
                .knows_settings = on
        };
        set(false);
        assert!(ask(json!({ "idleCpuPercent": 90 })).is_err());
    }

    #[test]
    fn a_person_can_keep_jobs_from_a_worker() {
        let d = tempfile::tempdir().unwrap();
        let hub = hub(d.path(), "");
        let mut link = worker(&hub, d.path(), r#"{"name":"PC"}"#);
        assert_eq!(link.reader.recv().unwrap().kind, Kind::Approved);
        let code = hub.store.approved().into_keys().next().unwrap();
        let takes = |set: Value| {
            hub.set_prefs(&code, &set).unwrap();
            let mut all = hub.peers.lock().unwrap();
            let p = all.get_mut(&code).unwrap();
            (p.slots, p.builds, p.ci) = (2, true, true);
            (p.takes_browsers(), p.takes_builds(), p.ci_state())
        };
        assert_eq!(takes(json!({})), (2, true, "free"));
        assert_eq!(takes(json!({ "paused": true })), (0, false, "paused"));
        let some = json!({ "name": "Den", "browsers": false, "ci": false });
        assert_eq!(takes(some), (0, true, "off"));
        hub.report();
        let shown = hub.printed.lock().unwrap()[0].clone();
        // `approve` in this test gives no name.
        assert_eq!(
            (&shown["name"], &shown["pcName"]),
            (&json!("Den"), &json!("PC"))
        );
        assert_eq!(shown["offers"]["slots"], 2);
        assert!(hub.set_prefs("aaaaa-bbbbb", &json!({})).is_err());
    }

    #[test]
    fn a_worker_says_how_busy_its_pc_is() {
        let d = tempfile::tempdir().unwrap();
        let hub = hub(d.path(), "");
        let mut link = worker(&hub, d.path(), r#"{"features":["usage"]}"#);
        assert_eq!(link.reader.recv().unwrap().kind, Kind::Approved);
        let sent = r#"{"cpu":70,"gpu":null,"memory":[8000,32000],"disk":[9,10]}"#;
        link.writer
            .send(&Frame::new(Kind::Usage, 0, sent.as_bytes()))
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let shown = hub.printed.lock().unwrap().clone();
        let sent: Value = serde_json::from_str(sent).unwrap();
        assert_eq!(shown[0]["usage"], sent, "{shown}");
    }

    #[test]
    fn a_browser_goes_only_to_a_worker_with_its_playwright() {
        for (hello, version, goes) in [
            (r#"{"playwright":["1.63","1.66"]}"#, "1.66.1", true),
            (r#"{"playwright":["1.63","1.66"]}"#, "1.58.2", false),
            // Before 0.5.
            (r#"{"version":"0.4.0"}"#, "1.63.0", true),
            (r#"{"version":"0.4.0"}"#, "1.66.1", false),
        ] {
            let d = tempfile::tempdir().unwrap();
            let hub = hub(d.path(), "");
            let mut link = worker(&hub, d.path(), hello);
            assert_eq!(link.reader.recv().unwrap().kind, Kind::Approved);
            hub.peers.lock().unwrap().values_mut().next().unwrap().slots = 1;
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
            let served = l.accept().unwrap().0;
            let h = hub.clone();
            std::thread::spawn(move || h.client(served));
            let head = format!("GET / HTTP/1.1\r\nUser-Agent: Playwright/{version}\r\n\r\n");
            client.write_all(head.as_bytes()).unwrap();
            if goes {
                assert_eq!(link.reader.recv().unwrap().kind, Kind::Open);
                let f = link.reader.recv().unwrap();
                assert_eq!((f.kind, &f.data[..]), (Kind::Data, head.as_bytes()));
            } else {
                let mut answer = String::new();
                client.read_to_string(&mut answer).unwrap();
                assert!(answer.starts_with("HTTP/1.1 428 "), "{answer}");
            }
        }
    }

    /// Whatever runs in a sandbox, or a hostile worker, may send any message.
    #[test]
    fn a_connection_goes_nowhere_without_a_ci_job() {
        let d = tempfile::tempdir().unwrap();
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        // Allowed even, so nothing but the missing job stops it.
        let to = target.local_addr().unwrap().to_string();
        let hub = hub(d.path(), &to);
        let mut link = worker(&hub, d.path(), r#"{"features":["ci"]}"#);
        assert_eq!(link.reader.recv().unwrap().kind, Kind::Approved);
        for f in [
            Frame::new(Kind::State, 0, [4]),
            Frame::new(Kind::Builds, 0, [1]),
            Frame::new(Kind::Ci, 0, [1]),
            net::frame(1, Op::Open, to.as_bytes()),
            net::frame(1, Op::Data, b"x"),
        ] {
            link.writer.send(&f).unwrap();
        }
        std::thread::sleep(Duration::from_millis(500));
        assert!(target.accept().is_err());
        assert_eq!(hub.peers.lock().unwrap().len(), 1);

        // The same with a job, to know that this test would notice.
        let w = hub
            .peers
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .writer
            .clone();
        let egress = egress::Egress::new(Some(hub.rules.clone()), move |f| w.send(&f));
        let run = Arc::new(jobs::Link::new(7, egress).0);
        hub.peers.lock().unwrap().values_mut().next().unwrap().run = Some(run);
        let open = net::frame(2, Op::Open, to.as_bytes());
        link.writer.send(&open).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(target.accept().is_ok());
    }

    #[test]
    fn a_code_approves_the_worker_that_knows_it() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(dir.path(), "");
        let keys = keys::load_or_create(&dir.path().join("hub.key")).unwrap();
        let shown = hub.desk.open().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let s = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let theirs = l.accept().unwrap().0;
        // Someone said no to it before.
        let code = keys::code(&[9; 32]);
        hub.store.reject(&code, Info::default());
        let got = std::thread::scope(|t| {
            t.spawn(|| hub.join(theirs, &keys));
            let about = br#"{"name":"DESK","os":"linux","version":"0.8.8"}"#;
            pairing::join(s, &pairing::tidy(&shown).unwrap(), &[9; 32], about)
        });
        assert_eq!(got.unwrap(), keys.public);
        assert_eq!(hub.store.approved()[&code].name, "DESK");
        assert!(hub.store.rejected(&code).is_none());
    }

    #[test]
    fn only_a_worker_that_can_be_asked_hears_of_an_update() {
        let dir = tempfile::tempdir().unwrap();
        let hub = hub(dir.path(), "");
        let mut link = worker(&hub, dir.path(), r#"{"features":["update"]}"#);
        let code = hub.store.approved().into_keys().next().unwrap();
        assert!(hub.update("aaaaa-bbbbb").is_err());
        // It is there once it was told that it is approved.
        while link.reader.recv().unwrap().kind != Kind::Approved {}
        hub.update(&code).unwrap();
        assert_eq!(link.reader.recv().unwrap().kind, Kind::Update);
        link.writer
            .send(&Frame::new(Kind::Update, 0, "Getting the update"))
            .unwrap();
        let says = || hub.peers.lock().unwrap()[&code].update.clone();
        let until = Instant::now() + Duration::from_secs(10);
        while says().as_deref() != Some("Getting the update") {
            assert!(Instant::now() < until, "{:?}", says());
            std::thread::sleep(Duration::from_millis(5));
        }
        hub.peers
            .lock()
            .unwrap()
            .get_mut(&code)
            .unwrap()
            .knows_update = false;
        assert!(hub.update(&code).is_err());
    }
}

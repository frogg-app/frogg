//! Everything the worker does, apart from how it shows itself.
use crate::{
    builds::{self, Build},
    config::{self, Config},
    feature, pc,
    policy::{Policy, Verdict},
    sandbox::{self, Sandbox},
    say,
};
use compute_worker::{
    frame::{Frame, Kind, BUILDS, CI, SANDBOX, SETTINGS, UPDATE, USAGE},
    keys,
    link::{Link, Writer},
    outbox::Outbox,
    pairing, ws,
};
use std::{
    collections::HashSet,
    fs, io,
    net::{TcpStream, ToSocketAddrs},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub struct Job {
    pub sandbox: Option<Sandbox>,
    /// Browsers.
    pub streams: HashSet<u32>,
    /// A build, or a CI job.
    pub build: Option<Build>,
    /// Whose build the sandbox has run. Another project gets a new sandbox.
    pub project: Option<[u8; 32]>,
    pub last_used: Instant,
}

impl Job {
    fn active(&self) -> bool {
        !self.streams.is_empty() || self.build.is_some()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Offline,
    Waiting,
    Approved,
    Declined,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Look {
    Off,
    Attention,
    Ready,
    Working,
}

pub struct App {
    pub config: Mutex<Config>,
    keys: keys::Keys,
    /// The daemon's address and key, once paired.
    hub: Mutex<Option<(String, Vec<u8>)>>,
    runtime: PathBuf,
    pub job: Mutex<Job>,
    link: Mutex<Option<Writer>>,
    stage: Mutex<Stage>,
    /// The latest look at the PC.
    now: Mutex<pc::Snapshot>,
    /// Percent of memory and graphics card in use, from `watch_usage`.
    load: Mutex<(Option<u8>, Option<u8>)>,
    pub verdict: Mutex<Verdict>,
    /// The hub knows about builds. An older one would hang up on a message it doesn't know.
    hub_builds: AtomicBool,
    hub_ci: AtomicBool,
    hub_usage: AtomicBool,
    hub_sandbox: AtomicBool,
    hub_settings: AtomicBool,
    /// The running CI job's label. Outside `job`, which is locked while a sandbox starts.
    pub ci: Mutex<Option<String>>,
    /// The sandbox runs a CI job now, so its connections may pass.
    pub connects: AtomicBool,
    owner_paused: AtomicBool,
    /// Set while no work may run, so a sandbox that is still starting gives up.
    halt: AtomicBool,
    /// Outside `job`, so a hung sandbox can't delay stopping it.
    stopper: Mutex<Option<Arc<AtomicBool>>>,
    joining: Mutex<Joining>,
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn pc_name() -> String {
    let var = if cfg!(windows) {
        "COMPUTERNAME"
    } else {
        "HOSTNAME"
    };
    let file = || fs::read_to_string("/etc/hostname").ok();
    let name = std::env::var(var).ok().or_else(file).unwrap_or_default();
    name.trim().to_string()
}

fn connect(address: &str) -> io::Result<TcpStream> {
    let mut last = io::Error::other("address not found");
    for a in address.to_socket_addrs()? {
        match TcpStream::connect_timeout(&a, Duration::from_secs(5)) {
            Ok(s) => match ws::web_host(address) {
                Some(host) => return ws::connect(s, host),
                None => return Ok(s),
            },
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Whether this build can run jobs without a sandbox.
const CAN_GO_BARE: bool = cfg!(any(windows, target_os = "linux"));

/// What this PC says about itself.
fn about(no_sandbox: bool) -> serde_json::Value {
    let mut features = vec![CI, USAGE, UPDATE, SETTINGS];
    if CAN_GO_BARE {
        features.push(SANDBOX);
    }
    serde_json::json!({
        "name": pc_name(), "os": std::env::consts::OS, "version": env!("CARGO_PKG_VERSION"),
        "arch": std::env::consts::ARCH, "features": features,
        // Frogg shows it, so nobody sends a job here thinking it is contained.
        "unsandboxed": no_sandbox,
    })
}

/// Pairs with the host at `address` by a code its owner made in Frogg, and gives the link that says the
/// same. The host has let this PC in by then.
pub fn join(address: &str, code: &str, keys: &keys::Keys, no_sandbox: bool) -> io::Result<String> {
    let code = pairing::tidy(code)
        .ok_or_else(|| io::Error::other("The code has 8 letters and digits, such as K7QF-2M9P."))?;
    let about = about(no_sandbox).to_string();
    let mut failed = None;
    for a in pairing::addresses(address) {
        let done =
            connect(&a).and_then(|s| pairing::join(s, &code, &keys.public, about.as_bytes()));
        match done {
            Ok(hub) => return Ok(keys::make_link(&a, &hub)),
            // The right host, the wrong code: no other address would do better.
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Err(e),
            Err(e) => {
                say!("pairing at {a}: {e}");
                failed.get_or_insert(e);
            }
        }
    }
    Err(match failed {
        Some(e) => io::Error::other(format!("Couldn't pair with {}: {e}", address.trim())),
        None => io::Error::other("That isn't an address. Type it as Frogg shows it."),
    })
}

/// How pairing from the status window goes.
#[derive(Default)]
struct Joining {
    busy: bool,
    problem: Option<String>,
}

impl App {
    pub fn new(config: Config, keys: keys::Keys, runtime: PathBuf) -> Self {
        Self {
            hub: Mutex::new(keys::parse_link(&config.link)),
            config: Mutex::new(config),
            keys,
            runtime,
            job: Mutex::new(Job {
                sandbox: None,
                streams: HashSet::new(),
                build: None,
                project: None,
                last_used: Instant::now(),
            }),
            link: Mutex::new(None),
            stage: Mutex::new(Stage::Offline),
            now: Mutex::default(),
            load: Mutex::default(),
            verdict: Mutex::new(Verdict::Pause("starting")),
            hub_builds: AtomicBool::new(false),
            hub_ci: AtomicBool::new(false),
            hub_usage: AtomicBool::new(false),
            hub_sandbox: AtomicBool::new(false),
            hub_settings: AtomicBool::new(false),
            ci: Mutex::new(None),
            connects: AtomicBool::new(false),
            owner_paused: AtomicBool::new(false),
            halt: AtomicBool::new(true),
            stopper: Mutex::new(None),
            joining: Mutex::default(),
        }
    }

    /// A job runs, or one is starting.
    #[cfg(target_os = "linux")]
    pub fn runtime(&self) -> &std::path::Path {
        &self.runtime
    }

    pub fn busy(&self) -> bool {
        self.job.try_lock().map_or(true, |j| j.active())
    }

    pub fn paired(&self) -> bool {
        self.hub.lock().unwrap().is_some()
    }

    pub fn code(&self) -> String {
        keys::code(&self.keys.public)
    }

    pub fn paused(&self) -> bool {
        self.owner_paused.load(Ordering::Relaxed)
    }

    pub fn toggle_pause(&self) {
        let paused = !self.owner_paused.fetch_xor(true, Ordering::Relaxed);
        say!("{}", if paused { "pausing" } else { "resuming" });
    }

    fn stage(&self, s: Stage) {
        *self.stage.lock().unwrap() = s;
    }

    /// How to look, a short state and a line about it.
    fn state(&self) -> (Look, &'static str, String) {
        if !self.paired() {
            return (
                Look::Attention,
                "Not paired",
                "Pair this PC with Frogg to start".into(),
            );
        }
        match *self.stage.lock().unwrap() {
            Stage::Offline => {
                return (
                    Look::Off,
                    "Not connected",
                    "Can't reach Frogg, still trying".into(),
                )
            }
            Stage::Declined => {
                return (
                    Look::Off,
                    "Not allowed",
                    "Declined or removed in Frogg".into(),
                )
            }
            Stage::Waiting => {
                return (
                    Look::Attention,
                    "Waiting for approval",
                    format!("Approve {} in Frogg", self.code()),
                )
            }
            Stage::Approved => {}
        }
        let bare = self.config.lock().unwrap().no_sandbox;
        if let Some((title, detail)) = feature::read().problem().filter(|_| !bare) {
            return (Look::Attention, title, detail);
        }
        let (look, title, detail) = self.working();
        // Said wherever the state is, so that it can't be forgotten.
        let detail = if bare {
            detail + ", no sandbox"
        } else {
            detail
        };
        (look, title, detail)
    }

    /// The state of a PC that may run jobs.
    fn working(&self) -> (Look, &'static str, String) {
        // Busy starting the sandbox when locked.
        let (jobs, build) = self
            .job
            .try_lock()
            .map_or((0, None), |j| (j.streams.len(), Some(j.build.is_some())));
        match &*self.verdict.lock().unwrap() {
            Verdict::Pause(why) => (Look::Off, "Paused", capital(why)),
            Verdict::Run { cpu, .. } if self.ci.lock().unwrap().is_some() => {
                let label = self.ci.lock().unwrap().clone().unwrap_or_default();
                let detail = format!("{label}, up to {cpu}% CPU");
                (Look::Working, "Running a CI job", detail)
            }
            Verdict::Run { cpu, .. } if jobs > 0 || build != Some(false) => {
                let mut what = match jobs {
                    0 => String::new(),
                    1 => "1 browser, ".into(),
                    n => format!("{n} browsers, "),
                };
                if build == Some(true) {
                    what += "1 build, ";
                }
                (
                    Look::Working,
                    "Working",
                    capital(&format!("{what}up to {cpu}% CPU")),
                )
            }
            Verdict::Run { cpu, why, .. } => {
                (Look::Ready, "Ready", format!("{why}, up to {cpu}% CPU"))
            }
        }
    }

    /// One line for the tray or status bar, and how it should look.
    pub fn status(&self) -> (Look, String) {
        let (look, title, detail) = self.state();
        (look, format!("{title}: {detail}"))
    }

    /// Everything the status window shows.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn view(&self) -> serde_json::Value {
        let (look, title, detail) = self.state();
        let config = self.config.lock().unwrap().clone();
        let now = *self.now.lock().unwrap();
        let (limit, most) = match *self.verdict.lock().unwrap() {
            Verdict::Run { cpu, browsers, .. } => (cpu, browsers),
            Verdict::Pause(_) => (0, 0),
        };
        let joining = self.joining.lock().unwrap();
        let host = self.hub.lock().unwrap().as_ref().map(|h| h.0.clone());
        serde_json::json!({
            "look": format!("{look:?}").to_lowercase(), "title": title, "detail": detail,
            "waiting": self.paired() && *self.stage.lock().unwrap() == Stage::Waiting,
            "paired": self.paired(), "paused": self.paused(), "name": pc_name(), "code": self.code(),
            "joining": joining.busy, "joinProblem": joining.problem,
            "host": host, "cpu": now.cpu.round(), "worker": now.sandbox_cpu.map(f64::round),
            "limit": limit, "jobs": self.job.try_lock().ok().map(|j| j.streams.len()), "most": most,
            "builds": config.accept_builds, "ci": config.accept_ci,
            "ciJob": self.ci.lock().unwrap().clone(),
            "turnOn": cfg!(windows) && !config.no_sandbox && feature::read().can_turn_on(),
            "settings": config.shown(pc::memory_mb()), "activity": crate::log::recent(),
        })
    }

    /// Changes one setting, from the status window.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn set(&self, key: &str, value: u32) -> io::Result<()> {
        let mut config = self.config.lock().unwrap();
        let mut new = config.clone();
        if !new.set(key, value) {
            return Err(io::Error::other("unknown setting"));
        }
        config::save(&new)?;
        *config = new;
        Ok(())
    }

    /// Whether it takes build and CI jobs.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn takes(&self) -> (bool, bool) {
        let config = self.config.lock().unwrap();
        (config.accept_builds, config.accept_ci)
    }

    /// Turns build jobs on or off, from the status window.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn toggle_builds(&self) -> io::Result<()> {
        let mut config = self.config.lock().unwrap();
        config.accept_builds = !config.accept_builds;
        config::save(&config)?;
        say!(
            "build jobs turned {}",
            if config.accept_builds { "on" } else { "off" }
        );
        Ok(())
    }

    /// Turns CI jobs on or off, from the status window.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn toggle_ci(&self) -> io::Result<()> {
        let mut config = self.config.lock().unwrap();
        config.accept_ci = !config.accept_ci;
        config::save(&config)?;
        say!(
            "CI jobs turned {}",
            if config.accept_ci { "on" } else { "off" }
        );
        Ok(())
    }

    /// Turns the sandbox off or on again, from the status window. `watch_pc` ends what runs the old way.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn toggle_sandbox(&self) -> io::Result<()> {
        let mut config = self.config.lock().unwrap();
        config.no_sandbox = !config.no_sandbox;
        config::save(&config)?;
        say!(
            "the sandbox was turned {}",
            if config.no_sandbox { "OFF" } else { "on" }
        );
        Ok(())
    }

    /// Turns on or off whether Frogg may turn the sandbox off, from the status window.
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn toggle_remote_sandbox(&self) -> io::Result<()> {
        let mut config = self.config.lock().unwrap();
        config.remote_sandbox = !config.remote_sandbox;
        config::save(&config)?;
        say!(
            "Frogg may {} turn the sandbox off",
            if config.remote_sandbox {
                "now"
            } else {
                "no longer"
            }
        );
        Ok(())
    }

    /// A person in Frogg turned the sandbox on or off. `watch_pc` does the rest, as for the owner.
    fn ask_sandbox(&self, on: bool) {
        let mut config = self.config.lock().unwrap();
        let mut new = config.clone();
        let done = match new.ask_sandbox(on) {
            Ok(false) => return,
            Ok(true) => config::save(&new).map_err(|e| e.to_string()),
            Err(why) => Err(why.into()),
        };
        match done {
            Ok(()) => {
                *config = new;
                say!("Frogg turned the sandbox {}", if on { "on" } else { "OFF" });
            }
            Err(e) => say!("the sandbox stays as it is: {e}"),
        }
    }

    /// A person in Frogg changed settings. They count as if the owner had changed them here.
    fn ask_settings(&self, asked: &[u8]) {
        let mut config = self.config.lock().unwrap();
        let mut new = config.clone();
        let done = new.ask_settings(asked).map_err(String::from);
        match done.and_then(|c| config::save(&new).map(|()| c).map_err(|e| e.to_string())) {
            Ok(changed) => {
                *config = new;
                for c in changed {
                    say!("Frogg changed a setting: {c}");
                }
            }
            Err(e) => say!("the settings stay as they are: {e}"),
        }
        drop(config);
        self.tell_state();
    }

    /// Uses a pairing link from now on. False when it isn't one.
    pub fn pair(&self, link: &str) -> io::Result<bool> {
        let Some(hub) = keys::parse_link(link) else {
            return Ok(false);
        };
        let mut config = self.config.lock().unwrap();
        config.link = link.trim().to_string();
        config::save(&config)?;
        *self.hub.lock().unwrap() = Some(hub);
        drop(config);
        if let Some(w) = self.link.lock().unwrap().take() {
            w.close();
        }
        Ok(true)
    }

    /// Pairs from the status window: a link, or an address and a code with a space between. The window
    /// hears how it went from [`view`](Self::view).
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    pub fn pair_typed(self: &Arc<Self>, typed: &str) {
        let mut now = self.joining.lock().unwrap();
        if now.busy {
            return;
        }
        *now = Joining {
            busy: true,
            problem: None,
        };
        drop(now);
        let (app, typed) = (self.clone(), typed.trim().to_owned());
        std::thread::spawn(move || {
            let link = match typed.split_once(char::is_whitespace) {
                Some((address, code)) => {
                    let no_sandbox = app.config.lock().unwrap().no_sandbox;
                    join(address, code, &app.keys, no_sandbox)
                }
                None => Ok(typed),
            };
            let done = link.and_then(|l| match app.pair(&l)? {
                true => Ok(say!("paired")),
                false => Err(io::Error::other("Type the code from Frogg too.")),
            });
            *app.joining.lock().unwrap() = Joining {
                busy: false,
                problem: done.err().map(|e| e.to_string()),
            };
        });
    }

    /// Picks up edits to settings.json. The link only changes by pairing.
    fn reload_settings(&self) {
        let mut config = self.config.lock().unwrap();
        match config::load() {
            Ok(new) => {
                let link = config.link.clone();
                *config = Config { link, ..new };
            }
            Err(e) => say!("keeping the old settings: {e}"),
        }
    }

    pub fn quit(&self) -> ! {
        self.halt.store(true, Ordering::Relaxed);
        self.stop_sandbox("the worker was closed");
        let _ = std::fs::remove_file(crate::config::dir().join(crate::RUNNING));
        std::process::exit(0);
    }

    /// Stays connected to the hub, for as long as the program runs.
    pub fn run_network(self: &Arc<Self>) {
        let mut wait = 2;
        loop {
            let Some((address, hub)) = self.hub.lock().unwrap().clone() else {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            };
            let t = Instant::now();
            let end = connect(&address)
                .and_then(|s| Link::connect(s, &self.keys, &hub))
                .and_then(|l| self.serve(l))
                .unwrap_err();
            *self.link.lock().unwrap() = None;
            let mut stage = self.stage.lock().unwrap();
            if *stage != Stage::Declined {
                *stage = Stage::Offline;
            }
            drop(stage);
            self.drop_streams();
            if t.elapsed() > Duration::from_secs(60) {
                wait = 2;
            }
            say!("not connected to Frogg ({end}), retrying in {wait} s");
            let until = Instant::now() + Duration::from_secs(wait);
            // A new pairing link counts at once.
            while Instant::now() < until
                && self
                    .hub
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|h| h.0 == address && h.1 == hub)
            {
                std::thread::sleep(Duration::from_millis(250));
            }
            wait = (wait * 2).min(30);
        }
    }

    fn serve(self: &Arc<Self>, mut link: Link) -> io::Result<()> {
        self.stage(Stage::Waiting);
        say!("connected to Frogg, waiting for approval");
        let no_sandbox = self.config.lock().unwrap().no_sandbox;
        let mut hello = about(no_sandbox);
        hello["playwright"] = compute_worker::playwright::versions(&self.runtime)
            .into_iter()
            .map(|(v, _)| v)
            .collect::<Vec<_>>()
            .into();
        link.writer
            .send(&Frame::new(Kind::Hello, 0, hello.to_string()))?;
        let mut approved = false;
        *self.link.lock().unwrap() = Some(link.writer.clone());
        loop {
            let f = link.reader.recv()?;
            match f.kind {
                Kind::Approved => {
                    approved = true;
                    let knows = |what: &[u8]| f.data.split(|b| *b == b',').any(|w| w == what);
                    self.hub_builds.store(knows(BUILDS), Ordering::Relaxed);
                    self.hub_ci.store(knows(CI.as_bytes()), Ordering::Relaxed);
                    self.hub_usage
                        .store(knows(USAGE.as_bytes()), Ordering::Relaxed);
                    let sandbox = CAN_GO_BARE && knows(SANDBOX.as_bytes());
                    self.hub_sandbox.store(sandbox, Ordering::Relaxed);
                    self.hub_settings
                        .store(knows(SETTINGS.as_bytes()), Ordering::Relaxed);
                    self.stage(Stage::Approved);
                    say!("approved, ready for work");
                    self.tell_state();
                }
                Kind::Rejected => {
                    self.stage(Stage::Declined);
                    return Err(io::Error::other("this PC was declined or removed in Frogg"));
                }
                Kind::Update if approved => crate::update::look_now(),
                Kind::Sandbox if approved && CAN_GO_BARE => self.ask_sandbox(f.data == [1]),
                Kind::Settings if approved => self.ask_settings(&f.data),
                Kind::Open if approved => {
                    if let Err(e) = self.open(f.stream) {
                        say!("refused a browser job: {e}");
                        let why = e.to_string();
                        link.writer.send(&Frame::new(Kind::Close, f.stream, why))?;
                    }
                }
                Kind::Build if approved => {
                    if let Err(e) = self.open_build(f.stream, &f.data) {
                        say!("refused a build: {e}");
                        let why = e.to_string();
                        link.writer.send(&Frame::new(Kind::Close, f.stream, why))?;
                    }
                }
                Kind::Run if approved => {
                    if let Err(e) = self.open_ci(f.stream, &f.data) {
                        say!("refused a CI job: {e}");
                        let why = e.to_string();
                        link.writer.send(&Frame::new(Kind::Close, f.stream, why))?;
                    }
                }
                Kind::Net if approved => self.pass_connection(&f),
                Kind::Data | Kind::Close if approved => self.pass(&f),
                // Nothing else from the daemon means anything here, on purpose.
                _ => {}
            }
        }
    }

    pub fn reply(&self, f: &Frame) {
        let w = self.link.lock().unwrap().clone();
        if let Some(w) = w {
            let _ = w.send(f);
        }
    }

    pub fn tell_state(&self) {
        let (runs, mut n, mut why) = match &*self.verdict.lock().unwrap() {
            Verdict::Run { browsers, why, .. } => (true, *browsers, *why),
            Verdict::Pause(why) => (false, 0, *why),
        };
        let builds = n > 0;
        // It has the PC to itself.
        if runs && self.ci.lock().unwrap().is_some() {
            (n, why) = (0, "running a CI job");
        }
        let mut data = vec![n];
        data.extend_from_slice(why.as_bytes());
        self.reply(&Frame::new(Kind::State, 0, data));
        if self.hub_builds.load(Ordering::Relaxed) {
            let on = builds && self.config.lock().unwrap().accept_builds;
            self.reply(&Frame::new(Kind::Builds, 0, [on.into()]));
        }
        if self.hub_ci.load(Ordering::Relaxed) {
            let on = runs && self.config.lock().unwrap().accept_ci;
            self.reply(&Frame::new(Kind::Ci, 0, [on.into()]));
        }
        if self.hub_sandbox.load(Ordering::Relaxed) {
            let may = self.config.lock().unwrap().remote_sandbox;
            self.reply(&Frame::new(Kind::Sandbox, 0, [may.into()]));
        }
        if self.hub_settings.load(Ordering::Relaxed) {
            let config = self.config.lock().unwrap();
            let now = serde_json::to_vec(&config.remote()).unwrap_or_default();
            drop(config);
            self.reply(&Frame::new(Kind::Settings, 0, now));
        }
    }

    fn open(self: &Arc<Self>, stream: u32) -> io::Result<()> {
        let mut job = self.job.lock().unwrap();
        let (cpu, browsers) = match *self.verdict.lock().unwrap() {
            Verdict::Run { cpu, browsers, .. } => (cpu, browsers as usize),
            Verdict::Pause(why) => return Err(io::Error::other(why)),
        };
        if self.ci.lock().unwrap().is_some() {
            return Err(io::Error::other("running a CI job"));
        }
        if job.streams.len() >= browsers {
            return Err(io::Error::other("already at the browser limit"));
        }
        self.start_sandbox(&mut job, cpu)?;
        job.streams.insert(stream);
        job.last_used = Instant::now();
        say!("browser job started ({} running)", job.streams.len());
        job.sandbox
            .as_mut()
            .unwrap()
            .push(Frame::new(Kind::Open, stream, []))
    }

    /// Does nothing when it already runs.
    pub fn start_sandbox(self: &Arc<Self>, job: &mut Job, cpu: u8) -> io::Result<()> {
        if job.sandbox.is_none() {
            let config = self.config.lock().unwrap().clone();
            say!(
                "starting {}",
                if config.no_sandbox {
                    "without a sandbox"
                } else {
                    "the sandbox"
                }
            );
            let packs = (config.accept_builds || config.accept_ci).then(builds::packs_dir);
            if let Some(p) = &packs {
                fs::create_dir_all(p)?;
            }
            let (s, mut from) = sandbox::start(
                &self.runtime,
                packs.as_deref(),
                &config::dir(),
                config.sandbox_memory(pc::memory_mb()),
                cpu,
                config.no_sandbox,
                &self.halt,
            )?;
            let broken = s.broken();
            job.project = None;
            *self.stopper.lock().unwrap() = Some(s.stopper());
            let sent = s.limit_cpu(cpu);
            job.sandbox = Some(s);
            sent?;
            let app = self.clone();
            std::thread::spawn(move || {
                let mut repeats = 0;
                loop {
                    let f = match from.recv() {
                        Ok(f) => f,
                        // Also when the sandbox was stopped, which nobody asks about then.
                        Err(e) => return broken.set(&format!("reading from it: {e}")),
                    };
                    if from.repeats() != repeats {
                        repeats = from.repeats();
                        say!("sandbox channel: {repeats} messages written again so far");
                    }
                    match f.kind {
                        Kind::Data => app.reply(&f),
                        Kind::Net if app.may_connect() => app.reply(&f),
                        Kind::Close => {
                            app.job.lock().unwrap().streams.remove(&f.stream);
                            let ended = app.end_build(Some(f.stream));
                            app.reply(&f);
                            if ended {
                                app.tell_state();
                            }
                        }
                        Kind::Log => {
                            let t = String::from_utf8_lossy(&f.data);
                            say!(
                                "  [sandbox] {}",
                                t.chars().filter(|c| !c.is_control()).collect::<String>()
                            );
                        }
                        _ => {}
                    }
                }
            });
        }
        Ok(())
    }

    fn pass(&self, f: &Frame) {
        let mut job = self.job.lock().unwrap();
        if f.kind == Kind::Close {
            job.streams.remove(&f.stream);
        }
        match job.build.as_ref().filter(|b| b.stream == f.stream) {
            Some(b) => {
                // Never waits: the client's window keeps this far from full.
                let kept = b.inbox.as_ref().map(|i| i.try_send(f.data.clone()).is_ok());
                if f.kind == Kind::Close || kept == Some(false) {
                    let was = self.finish(&mut job);
                    if was.is_some_and(|b| b.until.is_some()) {
                        drop(job);
                        return self.tell_state();
                    }
                }
                if kept.is_some() {
                    return;
                }
            }
            None if f.kind == Kind::Data && !job.streams.contains(&f.stream) => return,
            None => {}
        }
        job.last_used = Instant::now();
        let Some(to) = job.sandbox.as_ref().map(|s| s.outbox()) else {
            return;
        };
        drop(job);
        Self::hand_over(&to, f);
    }

    /// Never call it with the job locked, see `Sandbox::outbox`. It only fails when the sandbox is
    /// ending, which `watch_pc` sees too, and knows why.
    pub fn hand_over(to: &Outbox, f: &Frame) {
        let _ = if f.kind == Kind::Close {
            to.push(f.clone())
        } else {
            to.send(f.clone())
        };
    }

    fn drop_streams(&self) {
        let mut job = self.job.lock().unwrap();
        job.streams.clear();
        self.finish(&mut job);
        if let Some(s) = &mut job.sandbox {
            let _ = s.push(Frame::new(Kind::Reset, 0, []));
        }
    }

    pub fn stop_sandbox(&self, why: &str) {
        if let Some(s) = self.stopper.lock().unwrap().take() {
            s.store(true, Ordering::Relaxed);
        }
        let mut job = self.job.lock().unwrap();
        job.streams.clear();
        let build = self.finish(&mut job).is_some();
        if self.take_down(&mut job) || build {
            drop(job);
            self.reply(&Frame::new(Kind::Reset, 0, why));
            self.tell_state();
        }
    }

    /// Ends the sandbox and all that is in it. False when there was none.
    pub fn take_down(&self, job: &mut Job) -> bool {
        self.stopper.lock().unwrap().take();
        *self.ci.lock().unwrap() = None;
        self.connects.store(false, Ordering::Relaxed);
        job.project = None;
        job.sandbox.take().map(|s| s.stop(&config::dir())).is_some()
    }

    /// Measures how busy this PC is, for `watch_pc` and for the hub. Apart from `watch_pc`, which must not wait for Windows'
    /// performance counters.
    pub fn watch_usage(&self) {
        let mut meter = crate::usage::Meter::default();
        loop {
            std::thread::sleep(Duration::from_secs(5));
            // No work comes without a link.
            if self.link.lock().unwrap().is_none() {
                continue;
            }
            let cpu = self.now.lock().unwrap().cpu;
            let usage = meter.read(cpu);
            *self.load.lock().unwrap() = (usage.memory_percent(), usage.gpu);
            // Off until an approving hub asks for it, and again once the link is lost.
            if !self.hub_usage.load(Ordering::Relaxed) {
                continue;
            }
            let now = serde_json::to_vec(&usage).unwrap_or_default();
            self.reply(&Frame::new(Kind::Usage, 0, now));
        }
    }

    pub fn watch_pc(&self) {
        let (mut monitor, mut policy) = (pc::Monitor::default(), Policy::default());
        let (mut told_cpu, mut told) = (0, None);
        let mut bare = self.config.lock().unwrap().no_sandbox;
        monitor.read(bare);
        for tick in 0u64.. {
            std::thread::sleep(Duration::from_secs(1));
            if tick % 5 == 0 {
                self.reload_settings();
            }
            let config = self.config.lock().unwrap().clone();
            let mut now = monitor.read(config.no_sandbox);
            (now.memory, now.gpu) = *self.load.lock().unwrap();
            // Locked while a job starts.
            now.working = self.job.try_lock().map_or(true, |j| j.sandbox.is_some());
            *self.now.lock().unwrap() = now;
            let mut verdict =
                policy.decide(&config, &now, self.owner_paused.load(Ordering::Relaxed));
            if !config.no_sandbox && feature::read() != feature::Feature::On {
                verdict = Verdict::Pause(feature::OFF);
            }
            if config.no_sandbox != bare {
                bare = config.no_sandbox;
                // Nothing goes on the old way, and Frogg hears which way it is now.
                self.stop_sandbox("the sandbox setting changed");
                if let Some(w) = self.link.lock().unwrap().take() {
                    w.close();
                }
            }
            let changed =
                std::mem::replace(&mut *self.verdict.lock().unwrap(), verdict.clone()) != verdict;
            self.halt
                .store(matches!(verdict, Verdict::Pause(_)), Ordering::Relaxed);
            let accepts = (
                config.accept_builds,
                config.accept_ci,
                config.remote_sandbox,
                config.remote(),
            );
            if changed || told.as_ref() != Some(&accepts) || tick % 10 == 0 {
                self.tell_state();
            }
            self.stop_unwanted(accepts.0, accepts.1);
            told = Some(accepts);
            match verdict {
                Verdict::Pause(why) => {
                    if changed {
                        say!("paused: {why}");
                    }
                    self.stop_sandbox(why);
                }
                Verdict::Run { cpu, why, .. } => {
                    if changed {
                        say!("{why}: up to {cpu}% CPU");
                    }
                    // Busy means a job is starting or sending. Look again in a second.
                    let Ok(mut job) = self.job.try_lock() else {
                        continue;
                    };
                    let idle = !job.active()
                        && job.last_used.elapsed().as_secs() >= config.keep_warm_minutes * 60;
                    let mut stop = None;
                    let late = |b: &Build| b.until.is_some_and(|t| Instant::now() > t);
                    if job.build.as_ref().is_some_and(late) {
                        stop = Some("the CI job reached its time limit".into());
                    }
                    if let Some(s) = &mut job.sandbox {
                        if tick % 5 == 0 {
                            let part = now.sandbox_cpu.map_or(255, |c| c.round() as u8);
                            let load = [now.cpu.round() as u8, part, cpu];
                            self.reply(&Frame::new(Kind::Load, 0, load));
                        }
                        if told_cpu != cpu {
                            told_cpu = cpu;
                            if let Err(e) = s.limit_cpu(cpu) {
                                say!("could not set the CPU limit: {e}");
                            }
                        }
                        if s.bare() != config.no_sandbox {
                            // One that was still starting when the setting changed.
                            stop = Some("the sandbox setting changed".into());
                        } else if let Some(said) = s.ended() {
                            stop = Some(format!("the sandbox failed: {said}"));
                        } else if policy.over_limit(&now, cpu) {
                            stop = Some("a job went over the CPU limit".into());
                        } else if idle && stop.is_none() {
                            stop = Some("no work left".into());
                        } else if tick % 15 == 0 {
                            let part = now
                                .sandbox_cpu
                                .map_or("not measurable".into(), |c| format!("{c:.0}%"));
                            say!("CPU: PC {:.0}%, sandbox {part}", now.cpu);
                        }
                    }
                    drop(job);
                    if let Some(why) = stop {
                        say!("stopping the sandbox: {why}");
                        self.stop_sandbox(&why);
                    }
                }
            }
        }
    }
}

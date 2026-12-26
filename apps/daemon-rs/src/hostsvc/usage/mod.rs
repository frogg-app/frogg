//! What is using this host (`daemon.host.get_usage`), advisories about it, the one system
//! setting Frogg may change (`daemon.host.apply_fix`) and the `daemon.host.pressure` push.
//!
//! There is one sampler. A request reuses a sample younger than [`FRESH`], so clients with the
//! Host page open cause one pass every few seconds between them. With none open the monitor
//! looks every [`IDLE_INTERVAL`], and reads the process table only while agents are live or the
//! host is short of something.
//!
//! The breakdown needs `/proc`: Linux. Elsewhere the reply says it is not available.

mod advise;
mod fix;
mod procs;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::agents::Hub;
use crate::workspaces::host_counters::{self, CpuTimes};
use advise::{Culprit, Facts, Memory};
use procs::{Group, Lead, Table, Tracker};

/// A little under the clients' 5 s, so a poll that comes early does not skip a turn.
const FRESH: Duration = Duration::from_millis(4500);
const IDLE_INTERVAL: Duration = Duration::from_secs(30);
/// CPU times older than this say nothing about now; a short window is measured instead.
const STALE: Duration = Duration::from_secs(60);
const SHORT_WINDOW: Duration = Duration::from_millis(500);
/// Counting watches reads every open file of every process Frogg started.
const WATCH_COUNT_INTERVAL: Duration = Duration::from_secs(300);
/// Percent in use at which the host is under pressure.
const HIGH_CPU: f64 = 90.0;
/// How long a shortage has to last before clients are told: a spike is no news.
const PRESSURE_SECS: f64 = 10.0;
/// How often the monitor reads the host's own figures (a few small files), to see that.
const HOST_INTERVAL: Duration = Duration::from_secs(5);
const PRESSURE_INTERVAL: Duration = Duration::from_secs(60 * 60);

/// How long something has been true, counting the window it was first seen in.
#[derive(Default)]
struct Lasting(Option<Instant>);

impl Lasting {
    fn update(&mut self, now: Instant, window: Duration, is: bool) -> f64 {
        if !is {
            self.0 = None;
            return 0.0;
        }
        let since = *self
            .0
            .get_or_insert_with(|| now.checked_sub(window).unwrap_or(now));
        now.duration_since(since).as_secs_f64()
    }
}

/// The process table part of a sample.
struct Breakdown {
    leads: Vec<Lead>,
    table: Table,
    window: Option<f64>,
}

#[derive(Default)]
struct Sampler {
    tracker: Tracker,
    /// When the process table was last read.
    table_at: Option<Instant>,
    cpu_at: Option<(Instant, CpuTimes)>,
    breakdown: Option<Breakdown>,
    sampled_at: i64,
    cpu: Option<f64>,
    memory: Memory,
    browser_cpu: Option<f64>,
    browser_secs: f64,
    browsers_busy: Lasting,
    cpu_high: Lasting,
    memory_low: Lasting,
    watching: Option<(Instant, u64, u64)>,
    told: Option<Instant>,
    /// The shortage clients were told of, until they are told it is over.
    pressing: Option<&'static str>,
}

fn sampler() -> &'static Mutex<Sampler> {
    static S: OnceLock<Mutex<Sampler>> = OnceLock::new();
    S.get_or_init(Mutex::default)
}

static HUB: OnceLock<Arc<Hub>> = OnceLock::new();

fn cores() -> f64 {
    std::thread::available_parallelism().map_or(1, |n| n.get()) as f64
}

fn unit(name: UnitOf) -> f64 {
    #[cfg(unix)]
    // SAFETY: sysconf has no preconditions.
    return unsafe {
        libc::sysconf(match name {
            UnitOf::Tick => libc::_SC_CLK_TCK,
            UnitOf::Page => libc::_SC_PAGESIZE,
        })
    }
    .max(1) as f64;
    #[cfg(not(unix))]
    match name {
        UnitOf::Tick => 100.0,
        UnitOf::Page => 4096.0,
    }
}

#[derive(Clone, Copy)]
enum UnitOf {
    Tick,
    Page,
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Percent of the whole host's CPU, None without a window.
fn cpu_share(ticks: u64, window: Option<f64>) -> Option<f64> {
    let secs = window.filter(|w| *w > 0.0)?;
    let share = ticks as f64 / unit(UnitOf::Tick) / secs / cores() * 100.0;
    Some(round1(share.clamp(0.0, 100.0)))
}

/// The number after `key` in a `key: number kB` file, in bytes.
fn kb(text: &str, key: &str) -> u64 {
    text.lines()
        .find_map(|l| {
            l.strip_prefix(key)?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
        .unwrap_or(0)
        * 1024
}

/// `some avg60` of a `/proc/pressure` file.
fn pressure(text: &str) -> Option<f64> {
    let line = text.lines().find(|l| l.starts_with("some "))?;
    line.split_whitespace()
        .find_map(|f| f.strip_prefix("avg60="))?
        .parse()
        .ok()
}

fn read_memory() -> Memory {
    let (total, available) = host_counters::memory();
    let mut m = Memory {
        total,
        available,
        ..Memory::default()
    };
    if cfg!(target_os = "linux") {
        let info = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
        m.swap_total = kb(&info, "SwapTotal:");
        m.swap_used = m.swap_total.saturating_sub(kb(&info, "SwapFree:"));
        m.pressure = std::fs::read_to_string("/proc/pressure/memory")
            .ok()
            .and_then(|t| pressure(&t));
    } else if cfg!(target_os = "macos") {
        // macOS keeps memory full on purpose; what it calls free says nothing about need.
        m.available = total;
    }
    m
}

/// Whether programs can render on a GPU here (`/dev/dri/renderD*`).
fn has_gpu() -> Option<bool> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let nodes = std::fs::read_dir("/dev/dri");
    Some(nodes.is_ok_and(|d| {
        d.flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("renderD"))
    }))
}

/// (watches, instances) of these processes: one fdinfo line per watch.
#[cfg(target_os = "linux")]
fn count_watches(pids: &[i32]) -> (u64, u64) {
    use std::io::BufRead;
    let (mut watches, mut instances) = (0, 0);
    let mut line = Vec::new();
    for pid in pids {
        let Ok(dir) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            continue;
        };
        for fd in dir.flatten() {
            let target = std::fs::read_link(fd.path());
            if !target.is_ok_and(|t| t.as_os_str() == "anon_inode:inotify") {
                continue;
            }
            instances += 1;
            let info = format!("/proc/{pid}/fdinfo/{}", fd.file_name().to_string_lossy());
            let Ok(file) = std::fs::File::open(info) else {
                continue;
            };
            let mut file = std::io::BufReader::new(file);
            line.clear();
            while file.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                watches += u64::from(line.starts_with(b"inotify "));
                line.clear();
            }
        }
    }
    (watches, instances)
}

/// The live agents, with their process and folder.
fn leads() -> Vec<Lead> {
    let Some(hub) = HUB.get() else {
        return Vec::new();
    };
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let live = hub.live_processes();
    live.iter()
        .filter_map(|p| {
            let agent_id = p["agentId"].as_str()?.to_owned();
            Some(Lead {
                title: text(&p["title"]),
                provider: text(&p["provider"]),
                pid: p["pid"].as_i64().and_then(|n| i32::try_from(n).ok()),
                cwd: hub.agent_place(&agent_id).map(|(cwd, _)| cwd),
                agent_id,
            })
        })
        .collect()
}

impl Sampler {
    /// The host's own figures: a few small reads.
    fn read_host(&mut self, now: Instant) {
        let times = host_counters::cpu_times();
        let mut window = Duration::ZERO;
        if let Some((at, before)) = self.cpu_at {
            window = now.duration_since(at);
            let total = times.total.saturating_sub(before.total);
            let idle = times.idle.saturating_sub(before.idle);
            self.cpu = (total > 0)
                .then(|| round1(total.saturating_sub(idle) as f64 / total as f64 * 100.0));
        }
        self.cpu_at = Some((now, times));
        self.memory = read_memory();
        // A window longer than the monitor's own is a gap (the machine slept).
        let window = window.min(IDLE_INTERVAL);
        self.cpu_high
            .update(now, window, self.cpu.is_some_and(|c| c > HIGH_CPU));
        self.memory_low.update(
            now,
            window,
            self.memory.available_percent() < advise::LOW_MEMORY,
        );
    }

    #[cfg(target_os = "linux")]
    fn read_table(&mut self, now: Instant, leads: Vec<Lead>) {
        let home = std::env::var("HOME").ok();
        let table = self.tracker.pass(
            &mut procs::SystemProc,
            std::process::id() as i32,
            &leads,
            home.as_deref(),
        );
        let gap = self.table_at.map(|at| now.duration_since(at));
        let window = gap.filter(|_| table.timed).map(|g| g.as_secs_f64());
        self.table_at = Some(now);
        self.browser_cpu = cpu_share(table.browsers.ticks, window);
        self.browser_secs = self.browsers_busy.update(
            now,
            gap.unwrap_or_default().min(IDLE_INTERVAL),
            advise::browsers_busy(self.browser_cpu),
        );
        self.breakdown = Some(Breakdown {
            leads,
            table,
            window,
        });
    }

    #[cfg(not(target_os = "linux"))]
    fn read_table(&mut self, now: Instant, _leads: Vec<Lead>) {
        self.table_at = Some(now);
    }

    fn sample(&mut self) {
        let now = Instant::now();
        self.read_host(now);
        self.read_table(now, leads());
        self.sampled_at = crate::agents::lifecycle::now_ms();
    }

    /// For a client that is looking.
    fn refresh(&mut self) {
        let age = self.table_at.map(|at| at.elapsed());
        if age.is_some_and(|a| a < FRESH) {
            return;
        }
        if age.is_none_or(|a| a > STALE) {
            self.sample();
            std::thread::sleep(SHORT_WINDOW);
        }
        self.sample();
        #[cfg(target_os = "linux")]
        if let Some(b) = &self.breakdown {
            if self
                .watching
                .is_none_or(|(at, ..)| at.elapsed() > WATCH_COUNT_INTERVAL)
            {
                let (watches, instances) = count_watches(&b.table.tree);
                self.watching = Some((Instant::now(), watches, instances));
            }
        }
    }

    /// The monitor's turn. Returns the push, when one is due: a shortage that has lasted, or
    /// `kind: "none"` once the one clients were told of is over.
    fn tick(&mut self) -> Option<Value> {
        let now = Instant::now();
        // A client's requests keep the sample fresh; the figures below follow it.
        if self
            .cpu_at
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() > FRESH)
        {
            self.read_host(now);
        }
        let short = self.cpu_high.0.is_some() || self.memory_low.0.is_some();
        let quiet = self.told.is_some_and(|at| at.elapsed() < PRESSURE_INTERVAL);
        // The process table costs more: seldom, except to name the cause of what is about to be
        // told.
        let table_age = if short && !quiet {
            FRESH
        } else {
            IDLE_INTERVAL - HOST_INTERVAL / 2
        };
        if self.table_at.is_none_or(|at| at.elapsed() > table_age) {
            let leads = leads();
            if short || !leads.is_empty() {
                self.read_table(now, leads);
                self.sampled_at = crate::agents::lifecycle::now_ms();
            }
        }
        if self.over() {
            self.pressing = None;
            return Some(json!({ "kind": "none", "percent": self.cpu.unwrap_or(0.0),
                                "topCause": null }));
        }
        let secs = |l: &Lasting| l.0.map_or(0.0, |at| at.elapsed().as_secs_f64());
        let kind = pressure_kind(secs(&self.memory_low), secs(&self.cpu_high))?;
        if quiet {
            return None;
        }
        self.told = Some(now);
        self.pressing = Some(kind);
        let percent = match kind {
            "memory" => 100.0 - self.memory.available_percent(),
            _ => self.cpu.unwrap_or(100.0),
        };
        Some(json!({ "kind": kind, "percent": round1(percent),
                     "topCause": self.breakdown.as_ref().and_then(|b| b.top(kind)) }))
    }

    /// Whether the shortage clients were told of has passed.
    fn over(&self) -> bool {
        match self.pressing {
            Some("memory") => self.memory_low.0.is_none(),
            Some(_) => self.cpu_high.0.is_none(),
            None => false,
        }
    }

    fn facts(&self) -> Facts {
        let mut f = Facts {
            cpu: self.cpu,
            gpu: has_gpu(),
            memory: self.memory,
            limits: fix::Limits::read(),
            watching: self.watching.map(|(_, w, i)| (w, i)),
            ..Facts::default()
        };
        let Some(b) = &self.breakdown else { return f };
        f.browsers = b.table.browsers.trees;
        f.browser_cpu = self.browser_cpu;
        f.browser_cpu_secs = self.browser_secs;
        f.software_gl = b.table.browsers.software_gl;
        f.browser_agent = b
            .agents()
            .filter(|(_, g)| g.browsers > 0)
            .max_by_key(|(_, g)| (g.browsers, g.ticks))
            .map(|(lead, _)| Culprit {
                agent_id: lead.agent_id.clone(),
                title: title(lead),
            });
        let building = || b.agents().filter(|(_, g)| g.compilers > 0);
        f.compiler_agents = building().count() as u32;
        f.compilers = building().map(|(_, g)| g.compilers).sum::<u32>()
            + b.table.daemon.compilers
            + b.table.other.compilers;
        f
    }

    fn report(&self) -> Value {
        let rows = self.breakdown.as_ref().map(Breakdown::rows);
        let m = &self.memory;
        json!({
            "sampledAt": crate::push::time::format_iso_ms(self.sampled_at),
            "windowSeconds": self.breakdown.as_ref().and_then(|b| b.window).map(round1),
            "unavailable": rows.is_none().then_some(
                "Load per agent is not available on this host's system yet."),
            "rows": rows.unwrap_or_default(),
            "swap": cfg!(target_os = "linux")
                .then(|| json!({ "totalBytes": m.swap_total, "usedBytes": m.swap_used })),
            "advisories": advise::advisories(&self.facts()),
        })
    }
}

/// Which shortage has lasted; memory first, since it ends in killed programs.
fn pressure_kind(memory_secs: f64, cpu_secs: f64) -> Option<&'static str> {
    if memory_secs >= PRESSURE_SECS {
        Some("memory")
    } else if cpu_secs >= PRESSURE_SECS {
        Some("cpu")
    } else {
        None
    }
}

fn title(lead: &Lead) -> String {
    let title = lead.title.as_deref().map(str::trim);
    title
        .filter(|t| !t.is_empty())
        .unwrap_or("Untitled session")
        .to_owned()
}

impl Breakdown {
    fn agents(&self) -> impl Iterator<Item = (&Lead, &Group)> {
        self.leads.iter().zip(&self.table.agents)
    }

    fn rows(&self) -> Vec<Value> {
        let row = |kind: &str, group: Option<&Group>| {
            json!({
                "kind": kind, "agentId": null, "title": null, "provider": null, "sharedWith": [],
                "cpuPercent": group.and_then(|g| cpu_share(g.ticks, self.window)),
                "memoryBytes": group.map(|g| g.pages as f64 * unit(UnitOf::Page)),
                "processCount": group.map(|g| g.processes),
                "compilerCount": group.map(|g| g.compilers),
                "browserCount": group.map(|g| g.browsers),
            })
        };
        let mut agents: Vec<(u64, u64, Value)> = Vec::new();
        for (i, (lead, group)) in self.agents().enumerate() {
            let same = |l: &&Lead| l.pid.is_some() && l.pid == lead.pid;
            // Counted in the first agent of that process.
            if self.leads[..i].iter().any(|l| same(&l)) {
                continue;
            }
            // An agent without a process of its own may still have left some behind.
            let known = lead.pid.is_some() || group.processes > 0;
            let mut out = row("agent", known.then_some(group));
            out["agentId"] = json!(lead.agent_id);
            out["title"] = json!(title(lead));
            out["provider"] = json!(lead.provider);
            let shared = self.leads[i + 1..].iter().filter(same).map(title);
            out["sharedWith"] = json!(shared.collect::<Vec<_>>());
            agents.push((group.ticks, group.pages, out));
        }
        agents.sort_by_key(|(ticks, pages, _)| std::cmp::Reverse((*ticks, *pages)));
        agents
            .into_iter()
            .map(|(.., v)| v)
            .chain([
                row("daemon", Some(&self.table.daemon)),
                row("other", Some(&self.table.other)),
            ])
            .collect()
    }

    /// The largest consumer in words: `one agent (12 compilers)`.
    fn top(&self, kind: &str) -> Option<String> {
        let load = |g: &Group| if kind == "memory" { g.pages } else { g.ticks };
        let (name, group) = self
            .agents()
            // Not its title: this goes to every connected device, viewers included,
            // and the Host page names it for those who may see sessions.
            .map(|(_, g)| ("one agent".to_owned(), g))
            .chain([
                ("the Frogg daemon".to_owned(), &self.table.daemon),
                ("programs outside Frogg".to_owned(), &self.table.other),
            ])
            .max_by_key(|(_, g)| load(g))
            .filter(|(_, g)| load(g) > 0)?;
        let count = |n: u32, one: &str| {
            (n > 0).then(|| format!("{n} {one}{}", if n == 1 { "" } else { "s" }))
        };
        let what: Vec<_> = [
            count(group.compilers, "compiler"),
            count(group.browsers, "browser"),
        ]
        .into_iter()
        .flatten()
        .collect();
        Some(if what.is_empty() {
            name
        } else {
            format!("{name} ({})", what.join(", "))
        })
    }
}

/// Starts the monitor. Without a worker only: the push goes out over this front's broadcast.
pub fn start(hub: Option<Arc<Hub>>) {
    if let Some(hub) = hub {
        let _ = HUB.set(hub);
    }
    tokio::spawn(async {
        loop {
            tokio::time::sleep(HOST_INTERVAL).await;
            let push = tokio::task::spawn_blocking(|| lock().tick()).await;
            if let Ok(Some(payload)) = push {
                if payload["kind"] == "none" {
                    tracing::info!("this host is no longer short of CPU or memory");
                } else {
                    tracing::warn!(%payload, "this host is short of CPU or memory");
                }
                let message = json!({ "type": "daemon.host.pressure", "payload": payload });
                crate::fanout::send(json!({ "type": "session", "message": message }).to_string());
            }
        }
    });
}

fn lock() -> std::sync::MutexGuard<'static, Sampler> {
    sampler().lock().unwrap_or_else(|e| e.into_inner())
}

/// A cheap look before parsing.
pub fn may_claim(raw: &str) -> bool {
    raw.contains("\"daemon.host.get_usage") || raw.contains("\"daemon.host.apply_fix")
}

pub fn claims(message: &Value) -> bool {
    matches!(
        message["type"].as_str(),
        Some("daemon.host.get_usage.request" | "daemon.host.apply_fix.request")
    )
}

/// Answers `daemon.host.get_usage` and `daemon.host.apply_fix`.
pub async fn handle(message: &Value) -> Option<Value> {
    let id = message["requestId"].as_str().unwrap_or("");
    match message["type"].as_str()? {
        "daemon.host.get_usage.request" => {
            let usage = tokio::task::spawn_blocking(|| {
                let mut s = lock();
                s.refresh();
                s.report()
            })
            .await;
            let error = usage
                .is_err()
                .then_some("This host's load could not be read.");
            Some(
                json!({ "type": "daemon.host.get_usage.response", "payload": {
                "requestId": id, "usage": usage.ok(), "error": error } }),
            )
        }
        "daemon.host.apply_fix.request" => {
            let mut payload = fix::apply(message["fix"].as_str().unwrap_or("")).await;
            payload["requestId"] = json!(id);
            Some(json!({ "type": "daemon.host.apply_fix.response", "payload": payload }))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lasting_counts_from_the_window_it_began_in() {
        let mut l = Lasting::default();
        let start = Instant::now() + Duration::from_secs(1000);
        let step = Duration::from_secs(30);
        assert_eq!(l.update(start, step, true), 30.0);
        assert_eq!(l.update(start + step, step, true), 60.0);
        assert_eq!(l.update(start + step * 2, step, false), 0.0);
        assert_eq!(l.update(start + step * 3, step, true), 30.0);
    }

    #[test]
    fn a_short_spike_is_no_pressure() {
        assert_eq!(pressure_kind(9.9, 9.9), None);
        assert_eq!(pressure_kind(0.0, 10.0), Some("cpu"));
        assert_eq!(pressure_kind(10.0, 10.0), Some("memory"));
    }

    #[test]
    fn pressure_is_over_once_its_own_kind_passes() {
        let now = Instant::now();
        let mut s = Sampler::default();
        assert!(!s.over(), "nothing was told");
        s.pressing = Some("cpu");
        s.cpu_high.update(now, HOST_INTERVAL, true);
        assert!(!s.over());
        s.cpu_high.update(now, HOST_INTERVAL, false);
        s.memory_low.update(now, HOST_INTERVAL, true);
        assert!(s.over());
        s.pressing = Some("memory");
        assert!(!s.over());
    }

    #[test]
    fn reads_swap_and_pressure() {
        let info = "MemTotal: 5 kB\nSwapCached: 9 kB\nSwapTotal:   2 kB\nSwapFree: 1 kB\n";
        assert_eq!(
            (kb(info, "SwapTotal:"), kb(info, "SwapFree:")),
            (2048, 1024)
        );
        let psi = "some avg10=1.00 avg60=2.50 avg300=0.00 total=1\nfull avg10=0 avg60=9 total=1";
        assert_eq!(pressure(psi), Some(2.5));
        assert_eq!(pressure(""), None);
    }

    fn breakdown() -> Breakdown {
        let lead = |id: &str, pid: Option<i32>| Lead {
            agent_id: id.into(),
            title: (id != "b").then(|| id.to_uppercase()),
            pid,
            ..Lead::default()
        };
        let group = |ticks, pages, compilers| Group {
            ticks,
            pages,
            processes: 1,
            compilers,
            browsers: 0,
        };
        Breakdown {
            leads: vec![
                lead("a", Some(1)),
                lead("b", Some(1)),
                lead("c", Some(2)),
                lead("d", None),
            ],
            table: Table {
                agents: vec![
                    group(1, 9, 0),
                    Group::default(),
                    group(8, 1, 2),
                    Group::default(),
                ],
                daemon: group(2, 2, 0),
                other: group(3, 3, 0),
                timed: true,
                ..Table::default()
            },
            window: Some(5.0),
        }
    }

    #[test]
    fn rows_put_the_busiest_agent_first() {
        let rows = breakdown().rows();
        let ids: Vec<_> = rows
            .iter()
            .map(|r| {
                r["agentId"]
                    .as_str()
                    .unwrap_or(r["kind"].as_str().unwrap())
                    .to_owned()
            })
            .collect();
        assert_eq!(ids, ["c", "a", "d", "daemon", "other"]);
        assert_eq!(rows[1]["sharedWith"], json!(["Untitled session"]));
        // No process known: unknown, not zero.
        assert!(rows[2]["cpuPercent"].is_null() && rows[2]["memoryBytes"].is_null());
        assert!(rows[0]["cpuPercent"].is_number());
    }

    #[test]
    fn no_window_means_no_cpu_figure() {
        let mut b = breakdown();
        b.window = None;
        assert!(b.rows().iter().all(|r| r["cpuPercent"].is_null()));
        assert!(b.rows()[0]["memoryBytes"].is_number());
    }

    #[test]
    fn names_the_top_cause() {
        assert_eq!(
            breakdown().top("cpu").as_deref(),
            Some("one agent (2 compilers)")
        );
        assert_eq!(breakdown().top("memory").as_deref(), Some("one agent"));
    }

    #[tokio::test]
    async fn answers_a_request_as_the_schema_has_it() {
        let ask = json!({ "type": "daemon.host.get_usage.request", "requestId": "r1" });
        let reply = handle(&ask).await.unwrap();
        assert_eq!(reply["payload"]["requestId"], "r1");
        let usage = &reply["payload"]["usage"];
        let linux = cfg!(target_os = "linux");
        assert_eq!(usage["unavailable"].is_null(), linux);
        assert_eq!(usage["rows"].as_array().unwrap().len() >= 2, linux);
        let parsed: Result<frogg_protocol::outbound::SessionMessage, _> =
            serde_json::from_value(reply);
        assert!(parsed.is_ok(), "{parsed:?}");
        assert!(handle(&json!({ "type": "x" })).await.is_none());
    }
}

//! Advisories: what is wrong with this host now, and what the user can do about it.

use serde_json::{json, Value};

use super::fix::{self, Limits};

/// Browsers running at once that are worth a word.
const MANY_BROWSERS: u32 = 6;
/// Percent of the host's CPU, for [`SUSTAINED_SECS`].
const BROWSER_CPU: f64 = 25.0;
const MANY_COMPILERS: u32 = 3;
/// Percent of CPU at which compilers get in each other's way.
const SATURATED: f64 = 85.0;
/// Percent of memory left.
pub const LOW_MEMORY: f64 = 10.0;
const HIGH_SWAP: f64 = 50.0;
/// Percent of the last minute something waited for memory.
const HIGH_MEMORY_PRESSURE: f64 = 10.0;
pub const SUSTAINED_SECS: f64 = 60.0;

pub const BROWSER_TEXT: &str = "The browsers you run are overloading this machine. Please change \
how you use them, now and for the rest of this session:\n\
- Launch one browser and reuse it: open a new context (browser.newContext()) per page or test \
instead of a new browser.\n\
- Turn animations off: pass reducedMotion: \"reduce\" to newContext().\n\
- Run Playwright with 1 or 2 workers (--workers=1).\n\
- Close every context and browser as soon as you are done, also when a script fails, and stop \
the ones you left running.";

const SWAP_COMMAND: &str = "sudo fallocate -l 8G /swapfile.frogg && sudo chmod 600 \
/swapfile.frogg && sudo mkswap /swapfile.frogg && sudo swapon /swapfile.frogg && echo \
'/swapfile.frogg none swap sw 0 0' | sudo tee -a /etc/fstab";

/// The agent a problem is mostly about.
#[derive(Clone, Debug, PartialEq)]
pub struct Culprit {
    pub agent_id: String,
    pub title: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// `some avg60` of `/proc/pressure/memory`.
    pub pressure: Option<f64>,
}

fn percent(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64 * 100.0
    }
}

impl Memory {
    pub fn available_percent(&self) -> f64 {
        if self.total == 0 {
            100.0
        } else {
            percent(self.available, self.total)
        }
    }
}

/// What the rules look at.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub cpu: Option<f64>,
    pub browsers: u32,
    pub browser_cpu: Option<f64>,
    /// How long browsers have been above [`BROWSER_CPU`].
    pub browser_cpu_secs: f64,
    /// A browser was started with a software renderer.
    pub software_gl: bool,
    /// Whether the host has a GPU programs can render on; None when not known.
    pub gpu: Option<bool>,
    pub browser_agent: Option<Culprit>,
    pub compilers: u32,
    pub compiler_agents: u32,
    pub memory: Memory,
    pub limits: Option<Limits>,
    /// (watches, instances) the daemon and its agents hold.
    pub watching: Option<(u64, u64)>,
}

/// Whether browsers use enough CPU to start [`Facts::browser_cpu_secs`].
pub fn browsers_busy(cpu: Option<f64>) -> bool {
    cpu.is_some_and(|c| c > BROWSER_CPU)
}

fn copy(label: &str, text: &str) -> Value {
    json!({ "kind": "copy", "label": label, "text": text })
}

fn recheck() -> Value {
    json!({ "kind": "recheck", "label": "Check again" })
}

fn plural(n: u32, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// The worst first.
pub fn advisories(f: &Facts) -> Vec<Value> {
    let mut out: Vec<Value> = [memory(f), browsers(f), builds(f), inotify(f), gpu(f)]
        .into_iter()
        .flatten()
        .collect();
    out.sort_by_key(|a| match a["severity"].as_str() {
        Some("critical") => 0,
        Some("warning") => 1,
        _ => 2,
    });
    out
}

fn browsers_fire(f: &Facts) -> bool {
    f.browsers >= MANY_BROWSERS
        || (browsers_busy(f.browser_cpu) && f.browser_cpu_secs >= SUSTAINED_SECS)
}

fn browsers(f: &Facts) -> Option<Value> {
    if !browsers_fire(f) {
        return None;
    }
    let mut detail = match f.browser_cpu {
        Some(cpu) => format!("Together they use {cpu:.0}% of this host's CPU."),
        None => "Each one renders pages of its own.".into(),
    };
    if f.gpu == Some(false) {
        detail += " There is no GPU here, so they draw every frame on the CPU.";
    } else if f.software_gl {
        detail += " They were started with software rendering, so they draw on the CPU.";
    }
    detail += " One browser with several contexts does the same work for much less.";
    let mut actions = vec![copy("Copy instructions", BROWSER_TEXT)];
    if let Some(who) = &f.browser_agent {
        detail += &format!(" Most belong to “{}”.", who.title);
        actions.push(json!({ "kind": "ask_agent", "label": "Ask agent to fix",
                             "agentId": who.agent_id, "text": BROWSER_TEXT }));
    }
    Some(json!({
        "id": "headless-browsers", "severity": "warning",
        "title": format!("Agents are running {}", plural(f.browsers, "browser")),
        "detail": detail, "actions": actions,
    }))
}

fn builds(f: &Facts) -> Option<Value> {
    if f.compilers < MANY_COMPILERS || f.cpu.is_none_or(|c| c < SATURATED) {
        return None;
    }
    let across = match f.compiler_agents {
        0 => String::new(),
        n => format!(" across {}", plural(n, "agent")),
    };
    Some(json!({
        "id": "parallel-builds", "severity": "warning",
        "title": format!("{} at once{across}", plural(f.compilers, "compiler")),
        "detail": "The CPU is full, so parallel builds slow each other down and add up their \
                   memory. A limit on build parallelism applies to agents started from then on.",
        "actions": [{ "kind": "setting", "label": "Limit build parallelism",
                      "setting": "resources.buildJobs" }],
    }))
}

fn memory(f: &Facts) -> Option<Value> {
    let m = &f.memory;
    let left = m.available_percent();
    let swap = percent(m.swap_used, m.swap_total);
    let waiting = m.pressure.is_some_and(|p| p >= HIGH_MEMORY_PRESSURE);
    let low = left < LOW_MEMORY;
    if !low && !waiting && swap <= HIGH_SWAP {
        return None;
    }
    let gib = |b: u64| b as f64 / (1u64 << 30) as f64;
    let (severity, title) = if left < LOW_MEMORY / 2.0 {
        ("critical", "This host is almost out of memory")
    } else if low {
        ("warning", "This host is low on memory")
    } else if waiting {
        ("warning", "Programs are waiting for memory")
    } else {
        ("info", "Swap is filling up")
    };
    let mut detail = format!(
        "{:.1} of {:.1} GiB is available.",
        gib(m.available),
        gib(m.total)
    );
    if m.swap_total > 0 {
        detail += &format!(
            " Swap: {:.1} of {:.1} GiB used.",
            gib(m.swap_used),
            gib(m.swap_total)
        );
    }
    if severity == "info" {
        detail += " Old pages can stay in swap without harm; more swap leaves room for the next \
                   peak.";
    } else {
        detail += " When memory runs out the system kills programs, agents among them.";
    }
    let mut actions = Vec::new();
    if cfg!(target_os = "linux") {
        detail += " The command adds an 8 GiB swap file (not for Btrfs or ZFS).";
        actions.push(copy("Copy command to add swap", SWAP_COMMAND));
    }
    Some(
        json!({ "id": "memory", "severity": severity, "title": title, "detail": detail,
                 "actions": actions }),
    )
}

fn inotify(f: &Facts) -> Option<Value> {
    let limits = f.limits.filter(|l| l.low())?;
    let near = f.watching.is_some_and(|(watches, instances)| {
        percent(watches, limits.watches) >= 80.0 || percent(instances, limits.instances) >= 80.0
    });
    let mut detail = format!(
        "This host allows {} watched files and {} watchers per user.",
        limits.watches, limits.instances
    );
    if let Some((watches, instances)) = f.watching {
        detail += &format!(" Frogg and its agents use {watches} and {instances}.");
    }
    detail += " Past a limit, dev servers fail to start and file changes go unnoticed.";
    Some(json!({
        "id": fix::INOTIFY,
        "severity": if near { "warning" } else { "info" },
        "title": if near { "File watching is close to its limit" }
                 else { "File-watch limits are low" },
        "detail": detail,
        "actions": [
            { "kind": "apply", "label": "Raise limits", "fix": fix::INOTIFY,
              "changes": fix::changes(limits) },
            copy("Copy command", &fix::command(limits)),
            recheck(),
        ],
    }))
}

fn gpu(f: &Facts) -> Option<Value> {
    // The browser advisory already says it.
    if f.gpu != Some(false) || browsers_fire(f) {
        return None;
    }
    Some(json!({
        "id": "no-gpu", "severity": "info",
        "title": "No GPU for browsers on this host",
        "detail": "Browsers agents start here draw on the CPU, so animated pages are costly. Ask \
                   agents to use one browser and reduced motion.",
        "actions": [copy("Copy instructions", BROWSER_TEXT)],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calm() -> Facts {
        Facts {
            cpu: Some(40.0),
            gpu: Some(true),
            memory: Memory {
                total: 100,
                available: 50,
                swap_total: 100,
                swap_used: 10,
                pressure: Some(0.0),
            },
            limits: Some(Limits {
                watches: fix::TARGET_WATCHES,
                instances: fix::TARGET_INSTANCES,
            }),
            ..Facts::default()
        }
    }

    fn ids(f: &Facts) -> Vec<String> {
        let list = advisories(f);
        list.iter()
            .map(|a| a["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn a_calm_host_has_none() {
        assert!(ids(&calm()).is_empty());
        // Nothing known is nothing wrong.
        assert!(ids(&Facts::default()).is_empty());
    }

    #[test]
    fn browsers_by_number_or_by_lasting_load() {
        let mut f = calm();
        f.browsers = 5;
        f.browser_cpu = Some(60.0);
        f.browser_cpu_secs = 59.0;
        assert!(ids(&f).is_empty());
        f.browser_cpu_secs = 60.0;
        assert_eq!(ids(&f), ["headless-browsers"]);
        f.browser_cpu = Some(25.0);
        assert!(ids(&f).is_empty());
        f.browsers = 6;
        f.gpu = Some(false);
        assert_eq!(ids(&f), ["headless-browsers"], "the GPU is said there");
        f.browser_agent = Some(Culprit {
            agent_id: "a".into(),
            title: "Fix".into(),
        });
        let actions = advisories(&f)[0]["actions"].clone();
        assert_eq!(actions[0]["kind"], "copy");
        assert_eq!(actions[1]["agentId"], "a");
        assert!(actions[1]["text"]
            .as_str()
            .unwrap()
            .contains("reducedMotion"));
    }

    #[test]
    fn builds_only_matter_when_the_cpu_is_full() {
        let mut f = calm();
        f.compilers = 12;
        f.compiler_agents = 3;
        assert!(ids(&f).is_empty());
        f.cpu = Some(97.0);
        let list = advisories(&f);
        assert_eq!(list[0]["title"], "12 compilers at once across 3 agents");
        assert_eq!(list[0]["actions"][0]["setting"], "resources.buildJobs");
        f.compilers = 2;
        assert!(ids(&f).is_empty());
        f.compilers = 12;
        f.cpu = None;
        assert!(ids(&f).is_empty());
    }

    #[test]
    fn memory_levels() {
        let level = |available, swap_used, pressure| {
            let mut f = calm();
            f.memory.available = available;
            f.memory.swap_used = swap_used;
            f.memory.pressure = Some(pressure);
            advisories(&f)
                .first()
                .map(|a| a["severity"].as_str().unwrap().to_owned())
        };
        assert_eq!(level(10, 50, 0.0), None);
        assert_eq!(level(9, 0, 0.0).as_deref(), Some("warning"));
        assert_eq!(level(4, 0, 0.0).as_deref(), Some("critical"));
        assert_eq!(level(50, 51, 0.0).as_deref(), Some("info"));
        assert_eq!(level(50, 0, 20.0).as_deref(), Some("warning"));
    }

    #[test]
    fn low_watch_limits() {
        let mut f = calm();
        f.limits = Some(Limits {
            watches: 1000,
            instances: 128,
        });
        f.watching = Some((700, 20));
        let list = advisories(&f);
        assert_eq!(list[0]["severity"], "info");
        let kinds: Vec<_> = list[0]["actions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["apply", "copy", "recheck"]);
        f.watching = Some((100, 110));
        assert_eq!(advisories(&f)[0]["severity"], "warning");
    }

    #[test]
    fn the_worst_comes_first() {
        let mut f = calm();
        f.gpu = Some(false);
        f.memory.available = 1;
        f.cpu = Some(99.0);
        f.compilers = 4;
        assert_eq!(ids(&f), ["memory", "parallel-builds", "no-gpu"]);
    }
}

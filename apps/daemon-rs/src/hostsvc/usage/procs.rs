//! One pass over the process table, attributed to agents, the daemon or neither.
//!
//! Reads `/proc/<pid>/stat` and `statm` for every process; `cmdline` once per program for the
//! few programs whose name does not say what they are. The table comes through [`Proc`], so the
//! tests run on a made-up one.

use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum What {
    Stat,
    Statm,
    Cmdline,
    Environ,
}

/// Where processes are read from.
pub trait Proc: Send {
    fn pids(&mut self, out: &mut Vec<i32>);
    /// Replaces `buf` with the file; false when the process is gone or not ours to read.
    fn read(&mut self, pid: i32, what: What, buf: &mut Vec<u8>) -> bool;
    fn cwd(&mut self, pid: i32) -> Option<String>;
}

/// A live agent, as far as attribution needs it.
#[derive(Clone, Debug, Default)]
pub struct Lead {
    pub agent_id: String,
    pub title: Option<String>,
    pub provider: Option<String>,
    pub pid: Option<i32>,
    pub cwd: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    Plain,
    Compiler,
    Browser,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Kind {
    class: Class,
    headless: bool,
    software_gl: bool,
}

/// What is remembered of a process between passes.
struct Seen {
    start: u64,
    comm: Comm,
    ticks: u64,
    kind: Kind,
    /// Read once, and only for the head of a tree nobody claims.
    cwd: Option<Option<String>>,
    /// `FROGG_AGENT_ID` in its environment, read once.
    agent: Option<Option<String>>,
    pass: u64,
}

type Comm = [u8; 16];

#[derive(Clone, Copy)]
struct Row {
    pid: i32,
    ppid: i32,
    /// CPU time in this window; None on the first look at an older process.
    delta: Option<u64>,
    pages: u64,
    comm: Comm,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Owner {
    Agent(usize),
    Daemon,
    Other,
}

/// The load of one owner.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Group {
    pub ticks: u64,
    pub pages: u64,
    pub processes: u32,
    /// Compilers at work, counting a driver and its children once.
    pub compilers: u32,
    /// Browsers, counting one with all its helper processes once.
    pub browsers: u32,
}

/// The browsers agents run: under an agent, or headless wherever they ended up.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Browsers {
    pub trees: u32,
    pub ticks: u64,
    pub software_gl: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    /// Same order as the leads given.
    pub agents: Vec<Group>,
    pub daemon: Group,
    pub other: Group,
    pub browsers: Browsers,
    /// Whether the CPU figures cover a window; false on the first pass.
    pub timed: bool,
    /// The daemon's own tree, agents included.
    pub tree: Vec<i32>,
}

#[derive(Default)]
pub struct Tracker {
    seen: HashMap<i32, Seen>,
    pass: u64,
    /// Start time (ticks since boot) of the newest process of the last pass.
    newest: u64,
    pids: Vec<i32>,
    rows: Vec<Row>,
    buf: Vec<u8>,
}

fn number(b: &[u8]) -> Option<u64> {
    std::str::from_utf8(b).ok()?.parse().ok()
}

struct Stat {
    comm: Comm,
    ppid: i32,
    ticks: u64,
    start: u64,
}

/// `/proc/<pid>/stat`. The name may hold spaces and brackets, so it ends at the last one.
fn parse_stat(b: &[u8]) -> Option<Stat> {
    let open = b.iter().position(|c| *c == b'(')?;
    let close = b.iter().rposition(|c| *c == b')')?;
    let name = b.get(open + 1..close)?;
    let mut comm = [0u8; 16];
    let n = name.len().min(comm.len());
    comm[..n].copy_from_slice(&name[..n]);
    let mut fields = b[close + 1..]
        .split(|c| c.is_ascii_whitespace())
        .filter(|f| !f.is_empty());
    // state ppid … utime(12th) stime … starttime(20th)
    let ppid = number(fields.nth(1)?)? as i32;
    let ticks = number(fields.nth(9)?)? + number(fields.next()?)?;
    let start = number(fields.nth(6)?)?;
    Some(Stat {
        comm,
        ppid,
        ticks,
        start,
    })
}

/// Resident pages that are not shared (`statm`: size resident shared …), so twenty browsers
/// do not count one copy of Chromium twenty times.
fn parse_statm(b: &[u8]) -> Option<u64> {
    let mut f = b.split(|c| c.is_ascii_whitespace()).skip(1);
    let resident = number(f.next()?)?;
    Some(resident.saturating_sub(number(f.next()?)?))
}

fn has(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn name(comm: &Comm) -> &[u8] {
    let end = comm.iter().position(|c| *c == 0).unwrap_or(comm.len());
    &comm[..end]
}

/// What a program is. `cmdline` is only called for names that need it.
fn classify(comm: &Comm, mut cmdline: impl FnMut() -> Vec<u8>) -> Kind {
    let kind = |class| Kind {
        class,
        headless: false,
        software_gl: false,
    };
    let n = name(comm);
    let browser = (n.starts_with(b"chrome") && !n.starts_with(b"chrome_crash"))
        || n.starts_with(b"chromium")
        || n.starts_with(b"headless_shell")
        || n.starts_with(b"msedge")
        || n.starts_with(b"firefox")
        || n.starts_with(b"WebKitWeb")
        || n.starts_with(b"WPEWeb")
        || n == b"MiniBrowser";
    if browser {
        let args = cmdline();
        return Kind {
            class: Class::Browser,
            headless: n.starts_with(b"headless_shell")
                || n.starts_with(b"chrome-headless")
                || has(&args, b"-headless"),
            software_gl: has(&args, b"--use-angle=swiftshader")
                || has(&args, b"--use-gl=swiftshader")
                || has(&args, b"--enable-unsafe-swiftshader"),
        };
    }
    let compiler = match n {
        b"rustc" | b"cc1" | b"cc1plus" | b"tsc" | b"tsgo" | b"esbuild" | b"javac" => true,
        _ if n == b"clang" || n.starts_with(b"clang-") || n.starts_with(b"clang++") => {
            !n.starts_with(b"clang-format") && !n.starts_with(b"clang-tidy")
        }
        b"go" => cmdline()
            .split(|c| *c == 0)
            .nth(1)
            .is_some_and(|a| matches!(a, b"build" | b"install" | b"test" | b"vet" | b"run")),
        // The script is the first argument that is not a flag.
        _ if n.starts_with(b"node") || n == b"MainThread" => cmdline()
            .split(|c| *c == 0)
            .skip(1)
            .find(|a| !a.starts_with(b"-"))
            .and_then(|a| a.rsplit(|c| *c == b'/').next())
            .is_some_and(|a| matches!(a, b"tsc" | b"tsc.js")),
        _ => false,
    };
    kind(if compiler {
        Class::Compiler
    } else {
        Class::Plain
    })
}

/// `FROGG_AGENT_ID` of an environment block.
fn agent_id(environ: &[u8]) -> Option<String> {
    let value = environ
        .split(|b| *b == 0)
        .find_map(|v| v.strip_prefix(b"FROGG_AGENT_ID="))?;
    let value = std::str::from_utf8(value).ok()?;
    (!value.is_empty()).then(|| value.to_owned())
}

/// Whether `dir` is `root` or inside it.
fn inside(dir: &str, root: &str) -> bool {
    dir.strip_prefix(root)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// An agent working in the home folder or above it must not claim everything started there.
fn too_wide(root: &str, home: Option<&str>) -> bool {
    root.is_empty() || home.is_some_and(|h| inside(h.trim_end_matches('/'), root))
}

impl Tracker {
    /// Reads every process and sums the load per owner.
    pub fn pass(
        &mut self,
        proc: &mut dyn Proc,
        daemon: i32,
        leads: &[Lead],
        home: Option<&str>,
    ) -> Table {
        self.pass += 1;
        let timed = self.pass > 1;
        self.read_rows(proc, timed);
        let owners = self.owners(proc, daemon, leads, home);
        let mut out = Table {
            agents: vec![Group::default(); leads.len()],
            timed,
            ..Table::default()
        };
        for (i, row) in self.rows.iter().enumerate() {
            let owner = owners[i];
            let group = match owner {
                Owner::Agent(a) => &mut out.agents[a],
                Owner::Daemon => &mut out.daemon,
                Owner::Other => &mut out.other,
            };
            let ticks = row.delta.unwrap_or(0);
            group.ticks += ticks;
            group.pages += row.pages;
            group.processes += 1;
            if owner != Owner::Other {
                out.tree.push(row.pid);
            }
            let working = row.delta != Some(0);
            if row.kind.class == Class::Compiler
                && working
                && self.above(i, Class::Compiler).is_none()
            {
                group.compilers += 1;
            }
            let top = self.above(i, Class::Browser);
            let root = match (top, row.kind.class) {
                (Some(t), _) => t,
                (None, Class::Browser) => i,
                _ => continue,
            };
            if root == i {
                group.browsers += 1;
            }
            let root = &self.rows[root];
            if matches!(owner, Owner::Agent(_)) || root.kind.headless {
                out.browsers.ticks += ticks;
                out.browsers.trees += u32::from(root.pid == row.pid);
                out.browsers.software_gl |= row.kind.software_gl;
            }
        }
        out
    }

    fn read_rows(&mut self, proc: &mut dyn Proc, timed: bool) {
        self.rows.clear();
        self.pids.clear();
        proc.pids(&mut self.pids);
        let mut newest = self.newest;
        for &pid in &self.pids {
            if !proc.read(pid, What::Stat, &mut self.buf) {
                continue;
            }
            let Some(stat) = parse_stat(&self.buf) else {
                continue;
            };
            // Kernel threads.
            if pid == 2 || stat.ppid == 2 {
                continue;
            }
            let pages = if proc.read(pid, What::Statm, &mut self.buf) {
                parse_statm(&self.buf).unwrap_or(0)
            } else {
                0
            };
            newest = newest.max(stat.start);
            let old = self.seen.get_mut(&pid).filter(|s| s.start == stat.start);
            let delta = match &old {
                Some(s) => Some(stat.ticks.saturating_sub(s.ticks)),
                // Started since the last pass: all of its time is in this window.
                None => (timed && stat.start >= self.newest).then_some(stat.ticks),
            };
            let kind = match old {
                Some(s) if s.comm == stat.comm => {
                    s.ticks = stat.ticks;
                    s.pass = self.pass;
                    s.kind
                }
                // New, or it became another program.
                _ => {
                    let kind = classify(&stat.comm, || {
                        let mut args = Vec::new();
                        proc.read(pid, What::Cmdline, &mut args);
                        args
                    });
                    self.seen.insert(
                        pid,
                        Seen {
                            start: stat.start,
                            comm: stat.comm,
                            ticks: stat.ticks,
                            kind,
                            cwd: None,
                            agent: None,
                            pass: self.pass,
                        },
                    );
                    kind
                }
            };
            self.rows.push(Row {
                pid,
                ppid: stat.ppid,
                delta,
                pages,
                comm: stat.comm,
                kind,
            });
        }
        self.newest = newest;
        let pass = self.pass;
        self.seen.retain(|_, s| s.pass == pass);
        self.rows.sort_unstable_by_key(|r| r.pid);
    }

    fn at(&self, pid: i32) -> Option<usize> {
        self.rows.binary_search_by_key(&pid, |r| r.pid).ok()
    }

    /// The topmost process of `class` above `i`.
    fn above(&self, i: usize, class: Class) -> Option<usize> {
        let mut found = None;
        let mut at = i;
        // A table read while processes come and go may hold a loop.
        for _ in 0..64 {
            let Some(parent) = self.at(self.rows[at].ppid) else {
                break;
            };
            if self.rows[parent].kind.class == class {
                found = Some(parent);
            }
            at = parent;
        }
        found
    }

    fn owners(
        &mut self,
        proc: &mut dyn Proc,
        daemon: i32,
        leads: &[Lead],
        home: Option<&str>,
    ) -> Vec<Owner> {
        let mut owners: Vec<Option<Owner>> = vec![None; self.rows.len()];
        let mut path = Vec::new();
        for i in 0..self.rows.len() {
            path.clear();
            let mut at = i;
            let owner = loop {
                if let Some(known) = owners[at] {
                    break known;
                }
                path.push(at);
                let row = self.rows[at];
                // Agents sharing one process: the first carries it.
                if let Some(a) = leads.iter().position(|l| l.pid == Some(row.pid)) {
                    break Owner::Agent(a);
                }
                if row.pid == daemon {
                    break Owner::Daemon;
                }
                if let Some(a) = self.started_by(proc, row.pid, leads) {
                    break Owner::Agent(a);
                }
                let parent = self.at(row.ppid).filter(|p| {
                    // Orphans land on init or the user's service manager.
                    let r = &self.rows[*p];
                    r.pid != 1 && name(&r.comm) != b"systemd"
                });
                match parent {
                    Some(p) if path.len() < 64 => at = p,
                    _ => break self.orphan(proc, row.pid, leads, home),
                }
            };
            for p in &path {
                owners[*p] = Some(owner);
            }
        }
        owners
            .into_iter()
            .map(|o| o.unwrap_or(Owner::Other))
            .collect()
    }

    /// The agent a process says it belongs to. Claude's sessions share one sidecar, so the
    /// daemon knows no process of theirs; what they start inherits the variable.
    fn started_by(&mut self, proc: &mut dyn Proc, pid: i32, leads: &[Lead]) -> Option<usize> {
        let seen = self.seen.get_mut(&pid)?;
        let buf = &mut self.buf;
        let agent = seen.agent.get_or_insert_with(|| {
            proc.read(pid, What::Environ, buf)
                .then(|| agent_id(buf))
                .flatten()
        });
        let agent = agent.as_deref()?;
        leads.iter().position(|l| l.agent_id == agent)
    }

    /// The agent whose folder an unclaimed tree runs in: browsers and servers that outlive the
    /// command that started them.
    fn orphan(
        &mut self,
        proc: &mut dyn Proc,
        pid: i32,
        leads: &[Lead],
        home: Option<&str>,
    ) -> Owner {
        let Some(seen) = self.seen.get_mut(&pid).filter(|_| pid != 1) else {
            return Owner::Other;
        };
        let cwd = seen.cwd.get_or_insert_with(|| proc.cwd(pid));
        let Some(cwd) = cwd.as_deref() else {
            return Owner::Other;
        };
        leads
            .iter()
            .enumerate()
            .filter_map(|(i, l)| Some((i, l.cwd.as_deref()?.trim_end_matches('/'))))
            .filter(|(_, root)| !too_wide(root, home) && inside(cwd, root))
            // The first of the longest.
            .rev()
            .max_by_key(|(_, root)| root.len())
            .map_or(Owner::Other, |(i, _)| Owner::Agent(i))
    }
}

/// This machine's `/proc`.
#[cfg(target_os = "linux")]
pub struct SystemProc;

#[cfg(target_os = "linux")]
impl Proc for SystemProc {
    fn pids(&mut self, out: &mut Vec<i32>) {
        let Ok(dir) = std::fs::read_dir("/proc") else {
            return;
        };
        out.extend(
            dir.flatten()
                .filter_map(|e| e.file_name().to_str()?.parse::<i32>().ok()),
        );
    }

    fn read(&mut self, pid: i32, what: What, buf: &mut Vec<u8>) -> bool {
        use std::io::Read;
        buf.clear();
        let file = match what {
            What::Stat => "stat",
            What::Statm => "statm",
            What::Cmdline => "cmdline",
            What::Environ => "environ",
        };
        // A command line can be megabytes long; the flags looked for come early. A variable
        // may come last.
        let most = if what == What::Environ { 256 } else { 16 } * 1024;
        std::fs::File::open(format!("/proc/{pid}/{file}"))
            .and_then(|f| f.take(most).read_to_end(buf))
            .is_ok()
    }

    fn cwd(&mut self, pid: i32) -> Option<String> {
        std::fs::read_link(format!("/proc/{pid}/cwd"))
            .ok()?
            .into_os_string()
            .into_string()
            .ok()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[derive(Clone, Default)]
    pub struct Fake {
        pub procs: Vec<FakeProc>,
        pub cmdline_reads: usize,
    }

    #[derive(Clone, Default)]
    pub struct FakeProc {
        pub pid: i32,
        pub ppid: i32,
        pub comm: &'static str,
        pub args: &'static str,
        pub ticks: u64,
        pub start: u64,
        pub cwd: Option<&'static str>,
        pub env: &'static str,
    }

    pub fn p(pid: i32, ppid: i32, comm: &'static str, ticks: u64) -> FakeProc {
        FakeProc {
            pid,
            ppid,
            comm,
            ticks,
            start: 1,
            ..FakeProc::default()
        }
    }

    impl FakeProc {
        fn args(mut self, a: &'static str) -> Self {
            self.args = a;
            self
        }
        fn cwd(mut self, a: &'static str) -> Self {
            self.cwd = Some(a);
            self
        }
    }

    impl Fake {
        fn get(&self, pid: i32) -> Option<&FakeProc> {
            self.procs.iter().find(|p| p.pid == pid)
        }
    }

    impl Proc for Fake {
        fn pids(&mut self, out: &mut Vec<i32>) {
            out.extend(self.procs.iter().map(|p| p.pid));
        }
        fn read(&mut self, pid: i32, what: What, buf: &mut Vec<u8>) -> bool {
            self.cmdline_reads += usize::from(what == What::Cmdline);
            let Some(p) = self.get(pid) else { return false };
            *buf = match what {
                What::Stat => format!(
                    "{pid} ({}) S {} 1 1 0 -1 0 0 0 0 0 {} 0 7 7 20 0 1 0 {} 0 0",
                    p.comm, p.ppid, p.ticks, p.start
                ),
                What::Statm => "100 30 10 1 0 1 0".into(),
                What::Cmdline => p.args.replace(' ', "\0"),
                What::Environ => p.env.replace(' ', "\0"),
            }
            .into_bytes();
            true
        }
        fn cwd(&mut self, pid: i32) -> Option<String> {
            self.get(pid)?.cwd.map(str::to_owned)
        }
    }

    fn lead(id: &str, pid: i32, cwd: &str) -> Lead {
        Lead {
            agent_id: id.into(),
            pid: Some(pid),
            cwd: Some(cwd.into()),
            ..Lead::default()
        }
    }

    const DAEMON: i32 = 100;

    fn host() -> Fake {
        Fake {
            procs: vec![
                p(1, 0, "systemd", 5),
                p(2, 0, "kthreadd", 5),
                p(3, 2, "kworker/0:1", 5),
                p(50, 1, "systemd", 0),
                p(DAEMON, 50, "frogg-daemond", 10),
                p(110, DAEMON, "bash", 1),
                p(200, DAEMON, "claude", 10),
                p(210, 200, "cargo (x) y", 0),
                p(211, 210, "rustc", 100),
                p(212, 210, "rustc", 100),
                // Its own session, still a descendant.
                p(220, 200, "chrome-headless", 40).args("chrome-headless-shell --headless"),
                p(221, 220, "chrome-headless", 40)
                    .args("chrome-headless-shell --type=gpu-process --use-angle=swiftshader-webgl"),
                p(300, DAEMON, "codex", 1),
                p(310, 300, "node", 7).args("/usr/bin/node --max=1 /r/node_modules/.bin/tsc -b"),
                // Left behind by an agent, taken over by the service manager.
                p(400, 50, "node", 9).cwd("/w/two/app").args("node vite"),
                p(410, 400, "esbuild", 3),
                // Someone else's.
                p(500, 1, "chrome", 70).cwd("/home/u"),
                p(501, 500, "chrome", 30),
            ],
            cmdline_reads: 0,
        }
    }

    fn leads() -> Vec<Lead> {
        vec![lead("one", 200, "/w/one"), lead("two", 300, "/w/two/")]
    }

    #[test]
    fn agents_that_share_a_sidecar_are_told_apart() {
        let env = |mut p: FakeProc, env: &'static str| {
            p.env = env;
            p
        };
        let one = "HOME=/home/u FROGG_AGENT_ID=one PATH=/bin";
        let mut proc = Fake {
            procs: vec![
                p(1, 0, "systemd", 0),
                // A daemon an agent started: its own agents are not that one's.
                env(p(DAEMON, 1, "frogg-daemond", 0), "FROGG_AGENT_ID=gone"),
                p(150, DAEMON, "node", 0),
                env(p(200, 150, "claude", 0), one),
                env(p(210, 200, "bash", 0), one),
                env(p(300, 150, "claude", 0), "FROGG_AGENT_ID=two"),
                // Outlived what started it, outside the agent's folder.
                env(p(400, 1, "vite", 0), one),
                env(p(500, 1, "claude", 0), "FROGG_AGENT_ID=elsewhere"),
            ],
            cmdline_reads: 0,
        };
        let leads = ["one", "two"].map(|id| Lead {
            agent_id: id.into(),
            ..Lead::default()
        });
        let table = Tracker::default().pass(&mut proc, DAEMON, &leads, None);
        let counts = table.agents.iter().map(|g| g.processes);
        assert_eq!(counts.collect::<Vec<_>>(), [3, 1]);
        assert_eq!((table.daemon.processes, table.other.processes), (2, 2));
    }

    #[test]
    fn processes_go_to_the_agent_that_started_them() {
        let mut t = Tracker::default();
        let mut proc = host();
        let first = t.pass(&mut proc, DAEMON, &leads(), Some("/home/u"));
        assert!(!first.timed);
        assert_eq!(first.agents[0].ticks, 0, "no window yet");
        let reads = proc.cmdline_reads;
        for p in &mut proc.procs {
            p.ticks += 10;
        }
        let table = t.pass(&mut proc, DAEMON, &leads(), Some("/home/u"));
        assert!(table.timed);
        assert_eq!(proc.cmdline_reads, reads, "a program is looked at once");
        assert_eq!(
            table.agents[0],
            Group {
                ticks: 60,
                pages: 120,
                processes: 6,
                compilers: 2,
                browsers: 1
            }
        );
        assert_eq!(
            table.agents[1],
            Group {
                ticks: 40,
                pages: 80,
                processes: 4,
                compilers: 2,
                browsers: 0
            }
        );
        assert_eq!((table.daemon.processes, table.daemon.ticks), (2, 20));
        // init, the service manager and the user's browser; no kernel threads.
        assert_eq!((table.other.processes, table.other.browsers), (4, 1));
        assert_eq!(
            table.browsers,
            Browsers {
                trees: 1,
                ticks: 20,
                software_gl: true
            },
            "the user's own browser is not one agents run"
        );
        assert!(table.tree.contains(&211) && !table.tree.contains(&500));
    }

    #[test]
    fn new_and_reused_pids_count_only_their_own_time() {
        let mut t = Tracker::default();
        let mut proc = host();
        t.pass(&mut proc, DAEMON, &leads(), None);
        // 211 ended and its number went to a new process; 213 is new.
        let reused = proc.procs.iter_mut().find(|p| p.pid == 211).unwrap();
        (reused.start, reused.ticks) = (9, 4);
        proc.procs.push(FakeProc {
            start: 9,
            ..p(213, 210, "rustc", 6)
        });
        let table = t.pass(&mut proc, DAEMON, &leads(), None);
        assert_eq!(table.agents[0].ticks, 10);
        // 212 did nothing in this window.
        assert_eq!(table.agents[0].compilers, 2);
    }

    #[test]
    fn an_agent_in_the_home_folder_claims_no_orphans() {
        let mut proc = host();
        let wide = vec![lead("home", 200, "/home/u"), lead("root", 300, "/")];
        let table = Tracker::default().pass(&mut proc, DAEMON, &wide, Some("/home/u"));
        assert_eq!(table.agents[0].processes, 6);
        assert_eq!(table.agents[1].processes, 2);
        assert!(!inside("/w/twofold", "/w/two"));
    }

    #[test]
    fn a_shared_process_is_counted_once() {
        let mut proc = host();
        let shared = vec![lead("a", 200, "/w/a"), lead("b", 200, "/w/b")];
        let table = Tracker::default().pass(&mut proc, DAEMON, &shared, None);
        assert_eq!(table.agents[0].processes, 6);
        assert_eq!(table.agents[1].processes, 0);
    }

    #[test]
    fn a_loop_in_the_table_ends() {
        let mut proc = Fake {
            procs: vec![p(10, 11, "a", 1), p(11, 10, "b", 1)],
            cmdline_reads: 0,
        };
        let table = Tracker::default().pass(&mut proc, DAEMON, &[], None);
        assert_eq!(table.other.processes, 2);
    }

    #[test]
    fn programs_are_told_apart() {
        let class = |comm: &str, args: &str| {
            let mut c = [0u8; 16];
            c[..comm.len()].copy_from_slice(comm.as_bytes());
            classify(&c, || args.replace(' ', "\0").into_bytes()).class
        };
        assert_eq!(class("go", "go build ./..."), Class::Compiler);
        assert_eq!(class("go", "go env"), Class::Plain);
        assert_eq!(class("node", "node /a/tsc-watch.js"), Class::Plain);
        assert_eq!(class("node", "node server.js /a/tsc"), Class::Plain);
        assert_eq!(class("MainThread", "node /a/tsc"), Class::Compiler);
        assert_eq!(class("clang-17", ""), Class::Compiler);
        assert_eq!(class("clang-format", ""), Class::Plain);
        assert_eq!(class("chrome_crashpad", ""), Class::Plain);
        assert_eq!(class("firefox", ""), Class::Browser);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_this_machine() {
        let me = std::process::id() as i32;
        let mut t = Tracker::default();
        let table = t.pass(&mut SystemProc, me, &[], None);
        assert!(table.daemon.processes >= 1 && table.daemon.pages > 0);
        assert!(table.tree.contains(&me));
    }
}

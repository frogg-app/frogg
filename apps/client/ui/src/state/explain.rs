//! What a pending approval would do, in plain words: "Delete /home/user/project3" for
//! `rm -rf /home/user/project3`. Works from the request alone, with no model and no network.
//!
//! A person approves from this text, so it leans towards saying too much. Every part of a command
//! becomes a step, anything unknown is shown as run rather than guessed at, and a command is only
//! called read-only when each part of it is known to be.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use super::shell_words::{self, Part, Seg, Word};

/// What a step can do, mildest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Risk {
    /// Looks at something.
    Read,
    /// Changes something that can be changed back.
    Change,
    /// Runs something this can't see into.
    Run,
    /// Deletes, overwrites or is otherwise hard to undo.
    Danger,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub text: String,
    pub risk: Risk,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Explained {
    /// Never empty.
    pub steps: Vec<Step>,
    /// What the scripts it runs appear to do, for those whose code is in the request.
    pub scripts: Vec<String>,
}

impl Explained {
    fn one(text: impl Into<String>, risk: Risk) -> Self {
        let text = text.into();
        Self {
            steps: vec![Step { text, risk }],
            scripts: vec![],
        }
    }

    pub fn risk(&self) -> Risk {
        self.steps.iter().map(|s| s.risk).max().unwrap_or(Risk::Run)
    }

    /// One line for all of it, led by the step that matters most.
    pub fn headline(&self) -> String {
        if let [only] = self.steps.as_slice() {
            return only.text.clone();
        }
        let risk = self.risk();
        if risk == Risk::Read {
            let files = ["Read ", "Search ", "List ", "Count ", "Find ", "Compare "];
            let all = |s: &Step| files.iter().any(|f| s.text.starts_with(f));
            return if self.steps.iter().all(all) {
                "Read and search files".into()
            } else {
                "Look things up".into()
            };
        }
        let mut top = self.steps.iter().filter(|s| s.risk == risk);
        let first = top.next().map(|s| s.text.clone()).unwrap_or_default();
        match top.count() {
            0 => first,
            n => format!("{first}, and {n} more like it"),
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
}

/// The shell command a request carries.
pub fn command_of(p: &Value) -> Option<String> {
    let from = |v: &Value| match v.get("command").or_else(|| v.get("cmd"))? {
        Value::String(c) if !c.trim().is_empty() => Some(c.clone()),
        Value::Array(a) => {
            let words: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            // `["bash", "-lc", script]` reads as the script.
            match words.as_slice() {
                [sh, flag, script]
                    if is_shell(sh.rsplit('/').next().unwrap_or(sh))
                        && flag.starts_with('-')
                        && flag.ends_with('c') =>
                {
                    Some((*script).to_owned())
                }
                [] => None,
                w => Some(
                    w.iter()
                        .map(|w| shell_words::quote(w))
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
            }
        }
        _ => None,
    };
    p.get("input")
        .and_then(from)
        .or_else(|| p.get("detail").and_then(from))
}

/// The exact request behind the summary, for the folded part of the card.
pub fn raw_of(p: &Value) -> Option<String> {
    if let Some(c) = command_of(p) {
        return Some(c);
    }
    let i = p.get("input")?;
    let lines = |t: &str, sign: &str| {
        t.lines()
            .map(|l| format!("{sign} {l}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    if let (Some(old), Some(new)) = (
        i.get("old_string").and_then(Value::as_str),
        i.get("new_string").and_then(Value::as_str),
    ) {
        let path = s(i, "file_path").unwrap_or("");
        return Some(format!("{path}\n{}\n{}", lines(old, "-"), lines(new, "+")));
    }
    if let (Some(path), Some(text)) = (s(i, "file_path"), i.get("content").and_then(Value::as_str))
    {
        return Some(format!("{path}\n\n{text}"));
    }
    let empty = match i {
        Value::Null => true,
        Value::Object(o) => o.values().all(Value::is_null),
        _ => false,
    };
    (!empty)
        .then(|| serde_json::to_string_pretty(i).ok())
        .flatten()
}

/// The agent's own words for the call, when it gave any that say more than the command does.
pub fn agent_note(p: &Value) -> Option<String> {
    let cmd = command_of(p).unwrap_or_default();
    let flat = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
    let cmd = flat(&cmd);
    let echoes = |t: &str| {
        let t = flat(t);
        let t = t.trim_end_matches('…').trim_end_matches("...");
        !cmd.is_empty() && cmd.starts_with(t)
    };
    p.get("input")
        .and_then(|i| s(i, "description"))
        .or_else(|| s(p, "description"))
        .filter(|t| !echoes(t))
        .map(str::to_owned)
}

/// Explains a pending permission request.
pub fn request(p: &Value) -> Explained {
    if let Some(c) = command_of(p) {
        return shell(&c);
    }
    let name = s(p, "name").unwrap_or("");
    let null = Value::Null;
    let i = p.get("input").unwrap_or(&null);
    let path = s(i, "file_path")
        .or_else(|| s(i, "filePath"))
        .or_else(|| s(i, "notebook_path"))
        .or_else(|| s(i, "path"));
    if let Some(rest) = name.strip_prefix("mcp__") {
        let (server, tool) = rest.split_once("__").unwrap_or(("", rest));
        let words = |t: &str| t.replace(['_', '-'], " ").trim().to_owned();
        let tool = words(tool);
        return Explained::one(
            if server.is_empty() {
                format!("Use “{tool}”")
            } else {
                format!("Use “{tool}” from {}", words(server))
            },
            Risk::Run,
        );
    }
    let known = match (name, path) {
        ("Edit" | "MultiEdit" | "NotebookEdit" | "edit", Some(f)) => {
            Some((format!("Edit {f}"), Risk::Change))
        }
        ("Write" | "write", Some(f)) => Some((format!("Write {f}"), Risk::Change)),
        ("Read" | "read", Some(f)) => Some((format!("Read {f}"), Risk::Read)),
        ("LS" | "Glob" | "Grep", f) => {
            let place = f.map(|f| format!(" in {f}")).unwrap_or_default();
            Some(match s(i, "pattern") {
                Some(q) => (format!("Search for {}{place}", quoted(q)), Risk::Read),
                None => (format!("List files{place}"), Risk::Read),
            })
        }
        ("WebFetch", _) => s(i, "url").map(|u| (format!("Open {u}"), Risk::Read)),
        ("WebSearch", _) => {
            s(i, "query").map(|q| (format!("Search the web for {}", quoted(q)), Risk::Read))
        }
        _ => None,
    };
    if let Some((text, risk)) = known {
        return Explained::one(text, risk);
    }
    let text = s(p, "title")
        .filter(|t| *t != "Permission required")
        .map(str::to_owned)
        .or_else(|| (!name.is_empty()).then(|| format!("Use {name}")))
        .unwrap_or_else(|| "Use a tool".into());
    Explained::one(text, Risk::Run)
}

/// Why the agent's own checks stopped to ask, when the daemon passed that on.
pub fn why(p: &Value) -> Option<String> {
    let m = p.get("metadata")?;
    let path = s(m, "blockedPath");
    let text = match (s(m, "reason"), s(m, "reasonType")) {
        (Some(r), Some("classifier")) => format!("Auto mode’s check stopped it: {r}"),
        (Some(r), _) => r.to_owned(),
        (None, kind) => match kind {
            Some("rule") => "One of your permission rules asks before this",
            Some("mode") => "The current mode asks before this",
            Some("hook") => "A hook asked for your approval",
            Some("sandboxOverride") => "It runs outside the sandbox",
            Some("workingDir") => "It reaches outside the project folder",
            Some("safetyCheck") => "A safety check flagged it",
            Some("classifier") => "Auto mode’s check didn’t clear it",
            Some("subcommandResults") => "At least one part of the command needs approval",
            _ if path.is_some() => "It touches a protected path",
            _ => return None,
        }
        .to_owned(),
    };
    Some(match path.filter(|f| !text.contains(f)) {
        Some(f) => format!("{text} ({f})"),
        None => text,
    })
}

/// What a script appears to do, worst first, from the calls its code names. It can miss things,
/// so it says nothing rather than calling a script harmless.
fn code_gist(code: &str) -> Option<String> {
    const SIGNS: &[(&str, &[&str])] = &[
        (
            "deletes files",
            &[
                "unlink(",
                "unlinkSync(",
                "rmSync(",
                "fs.rm(",
                "rmdir(",
                "rmdirSync(",
                "rmtree(",
                "os.remove(",
            ],
        ),
        (
            "runs other programs",
            &[
                "child_process",
                "subprocess",
                "os.system(",
                "os.popen(",
                "execSync(",
                "spawnSync(",
            ],
        ),
        ("stops processes", &["process.kill(", "os.kill("]),
        (
            "uses the network",
            &[
                "fetch(",
                "http.request(",
                "https.request(",
                "http.get(",
                "https.get(",
                "axios",
                "requests.",
                "urllib",
                "httpx",
                "WebSocket(",
                "socket.",
            ],
        ),
        ("opens a browser", &["playwright", "puppeteer", "selenium"]),
        ("takes screenshots", &[".screenshot("]),
        (
            "writes files",
            &[
                "writeFile",
                "appendFile",
                "createWriteStream(",
                "write_text(",
                "write_bytes(",
                ".write(",
                "copyFile",
                "renameSync(",
                "shutil.copy",
                "shutil.move",
            ],
        ),
        (
            "reads files",
            &[
                "readFile",
                "createReadStream(",
                "read_text(",
                "read_bytes(",
                "open(",
            ],
        ),
        (
            "uses a database",
            &["sqlite", "psycopg", "mysql", "mongodb"],
        ),
        (
            "reads environment variables",
            &["process.env", "os.environ", "os.getenv("],
        ),
    ];
    let found: Vec<String> = SIGNS
        .iter()
        .filter(|(_, signs)| signs.iter().any(|x| code.contains(x)))
        .map(|(what, _)| (*what).to_owned())
        .collect();
    (!found.is_empty()).then(|| join(&found, 10))
}

/// Explains a shell command.
pub fn shell(cmd: &str) -> Explained {
    let mut e = Eval::default();
    e.script(cmd, 0);
    if e.steps.is_empty() {
        e.steps.append(&mut e.quiet);
    }
    if e.steps.is_empty() {
        return Explained::one(format!("Run {}", clip(cmd, 80)), Risk::Run);
    }
    // Something here can change what an ordinary command does: no longer known to be harmless.
    if e.opaque && e.steps.iter().all(|s| s.risk == Risk::Read) {
        for s in &mut e.steps {
            s.risk = Risk::Run;
        }
    }
    Explained {
        steps: e.steps,
        scripts: e.scripts,
    }
}

fn is_shell(p: &str) -> bool {
    matches!(p, "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish")
}

fn clip(t: &str, max: usize) -> String {
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        return t;
    }
    let cut: String = t.chars().take(max - 1).collect();
    format!("{}…", cut.trim_end())
}

fn quoted(t: &str) -> String {
    format!("“{}”", clip(t, 48))
}

/// "a, b and c"; past `max` the rest are counted.
fn join(items: &[String], max: usize) -> String {
    match items {
        [] => String::new(),
        [a] => a.clone(),
        l if l.len() <= max => {
            format!("{} and {}", l[..l.len() - 1].join(", "), l[l.len() - 1])
        }
        l => format!("{} and {} more", l[..max].join(", "), l.len() - max),
    }
}

/// A path that is only read: a long one keeps its last two names.
fn short(p: &str) -> String {
    if p.chars().count() <= 44 {
        return p.to_owned();
    }
    let parts: Vec<&str> = p.split('/').collect();
    match parts.as_slice() {
        [.., a, b] if parts.len() > 2 => format!("…/{a}/{b}"),
        _ => p.to_owned(),
    }
}

fn reads(items: &[String]) -> String {
    join(&items.iter().map(|p| short(p)).collect::<Vec<_>>(), 3)
}

/// Splits arguments into flags and operands; `valued` flags take the next word with them.
struct Args {
    flags: Vec<String>,
    values: Vec<(String, String)>,
    ops: Vec<String>,
}

fn args(words: &[String], valued: &[&str]) -> Args {
    let mut a = Args {
        flags: vec![],
        values: vec![],
        ops: vec![],
    };
    let mut it = words.iter();
    let mut end = false;
    while let Some(w) = it.next() {
        if end || w == "-" || !w.starts_with('-') {
            a.ops.push(w.clone());
        } else if w == "--" {
            end = true;
        } else if let Some((k, v)) = w.split_once('=').filter(|_| w.starts_with("--")) {
            a.flags.push(k.to_owned());
            a.values.push((k.to_owned(), v.to_owned()));
        } else {
            a.flags.push(w.clone());
            if valued.contains(&w.as_str()) {
                if let Some(v) = it.next() {
                    a.values.push((w.clone(), v.clone()));
                }
            }
        }
    }
    a
}

impl Args {
    /// A flag by any of its names; `-x` also matches inside a cluster (`-rfx`).
    fn has(&self, names: &[&str]) -> bool {
        self.flags.iter().any(|f| {
            names.iter().any(|n| {
                f == n || (n.len() == 2 && !f.starts_with("--") && f[1..].contains(&n[1..]))
            })
        })
    }

    fn value(&self, names: &[&str]) -> Option<&str> {
        self.values
            .iter()
            .find(|(k, _)| names.contains(&k.as_str()))
            .map(|(_, v)| v.as_str())
    }

    fn op(&self, i: usize) -> &str {
        self.ops.get(i).map_or("", String::as_str)
    }
}

/// What a segment's program reads from.
#[derive(Clone, Default)]
struct Input {
    /// The program before it in the pipe, and what that one fetched when it is a download.
    piped: bool,
    fetched: Option<String>,
    heredoc: Option<String>,
}

#[derive(Default)]
struct Eval {
    steps: Vec<Step>,
    /// Steps that only matter when there is nothing else ("Print …").
    quiet: Vec<Step>,
    vars: HashMap<String, String>,
    /// Loop variables and what they run over.
    loops: Vec<(String, String)>,
    defs: HashSet<String>,
    dir: Option<String>,
    dirs: Vec<Option<String>>,
    blocks: usize,
    root: bool,
    opaque: bool,
    /// Files this command writes from a heredoc, and their text.
    written: HashMap<String, String>,
    scripts: Vec<String>,
}

const MAX_DEPTH: usize = 6;

impl Eval {
    fn push(&mut self, risk: Risk, text: impl Into<String>) {
        let mut text: String = text.into();
        for (v, over) in &self.loops {
            if text.contains(&format!("${v}")) {
                text = format!("{text} (each of {over})");
            }
        }
        let mut risk = risk;
        if self.root {
            text.push_str(" as root");
            if risk != Risk::Read {
                risk = risk.max(Risk::Run);
            }
        }
        let step = Step { text, risk };
        if !self.steps.contains(&step) {
            self.steps.push(step);
        }
    }

    fn hush(&mut self, text: impl Into<String>) {
        self.quiet.push(Step {
            text: text.into(),
            risk: Risk::Read,
        });
    }

    /// A path something is done to, in full.
    fn at(&self, p: &str) -> String {
        match &self.dir {
            Some(d) if !p.starts_with(['/', '~', '$', '-']) => {
                let p = p.strip_prefix("./").unwrap_or(p);
                if p.is_empty() || p == "." {
                    d.clone()
                } else {
                    format!("{}/{p}", d.trim_end_matches('/'))
                }
            }
            _ => p.to_owned(),
        }
    }

    fn all(&self, items: &[String]) -> String {
        join(&items.iter().map(|p| self.at(p)).collect::<Vec<_>>(), 6)
    }

    fn script(&mut self, text: &str, depth: usize) {
        let segs = (depth < MAX_DEPTH)
            .then(|| shell_words::parse(text))
            .flatten();
        let Some(segs) = segs else {
            self.opaque = true;
            self.push(Risk::Run, format!("Run {}", clip(text, 80)));
            return;
        };
        let mut fetched: Option<String> = None;
        let mut in_test = false;
        for (n, seg) in segs.iter().enumerate() {
            if in_test {
                in_test = !seg.has_word("]]");
                self.subs(seg, depth);
                continue;
            }
            if seg.starts("[[") {
                in_test = !seg.has_word("]]");
                self.hush("Do a shell check");
                self.subs(seg, depth);
                continue;
            }
            match seg.before.as_str() {
                "(" => {
                    self.dirs.push(self.dir.clone());
                    self.blocks += 1;
                }
                ")" => {
                    if let Some(d) = self.dirs.pop() {
                        self.dir = d;
                    }
                    self.blocks = self.blocks.saturating_sub(1);
                }
                _ => {}
            }
            // `name() {` defines; its body is read as it comes.
            if seg.words.len() == 1
                && segs
                    .get(n + 1)
                    .is_some_and(|x| x.before == "(" && x.words.is_empty())
            {
                if let Some(name) = seg.words[0].literal() {
                    self.defs.insert(name);
                    self.opaque = true;
                    continue;
                }
            }
            let piped = matches!(seg.before.as_str(), "|" | "|&");
            let input = Input {
                piped,
                fetched: piped.then(|| fetched.take()).flatten(),
                heredoc: seg.heredoc.clone(),
            };
            fetched = self.segment(seg, input, depth);
        }
    }

    /// Runs the substitutions inside a segment through the same reading.
    fn subs(&mut self, seg: &Seg, depth: usize) {
        let inner: Vec<String> = seg
            .words
            .iter()
            .chain(seg.redirs.iter().map(|r| &r.target))
            .flat_map(|w| w.0.iter())
            .filter_map(|p| match p {
                Part::Sub(s) => Some(s.clone()),
                _ => None,
            })
            .chain(seg.heredoc_subs.iter().cloned())
            .collect();
        for s in inner {
            let dir = self.dir.clone();
            self.script(&s, depth + 1);
            self.dir = dir;
        }
    }

    /// A word with the variables this command set put in. An unquoted one splits on spaces.
    fn expand(&self, w: &Word) -> Vec<String> {
        let mut out = vec![String::new()];
        for p in &w.0 {
            match p {
                Part::Lit(t, _) => out.last_mut().expect("one field").push_str(t),
                Part::Sub(_) => out.last_mut().expect("one field").push_str("$(…)"),
                Part::Var(name, quoted) => {
                    let v = self
                        .vars
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| format!("${name}"));
                    if *quoted || !v.contains(char::is_whitespace) {
                        out.last_mut().expect("one field").push_str(&v);
                    } else {
                        for (i, f) in v.split_whitespace().enumerate() {
                            if i > 0 {
                                out.push(String::new());
                            }
                            out.last_mut().expect("one field").push_str(f);
                        }
                    }
                }
            }
        }
        out
    }

    fn assign(&mut self, name: &str, value: &Word, before: &str) {
        const HOOKS: [&str; 9] = [
            "PATH",
            "BASH_ENV",
            "ENV",
            "PAGER",
            "EDITOR",
            "IFS",
            "SHELL",
            "NODE_OPTIONS",
            "PYTHONPATH",
        ];
        if HOOKS.contains(&name) || ["LD_", "DYLD_", "GIT_"].iter().any(|p| name.starts_with(p)) {
            self.opaque = true;
        }
        let known = self.vars.contains_key(name);
        let has_sub = value.0.iter().any(|p| matches!(p, Part::Sub(_)));
        // It may or may not have run: show the name rather than a value that may be wrong.
        if self.blocks > 0 || has_sub || (known && matches!(before, "&&" | "||")) {
            self.vars.remove(name);
            return;
        }
        let v = self.expand(value).join(" ");
        self.vars.insert(name.to_owned(), v);
    }

    /// Reads one simple command. Returns the address it downloads to its output, if it does.
    fn segment(&mut self, seg: &Seg, input: Input, depth: usize) -> Option<String> {
        self.subs(seg, depth);
        let mut words: &[Word] = &seg.words;
        while let Some(k) = words.first().and_then(Word::literal) {
            match k.as_str() {
                "if" | "while" | "until" | "{" => self.blocks += 1,
                "do" | "then" | "else" | "elif" | "!" | "time" => {}
                "fi" | "done" | "esac" | "}" => {
                    self.blocks = self.blocks.saturating_sub(1);
                    if k == "done" {
                        self.loops.pop();
                    }
                    words = &[];
                    break;
                }
                "for" | "select" => {
                    self.blocks += 1;
                    if let Some(v) = words.get(1).and_then(Word::literal) {
                        let over: Vec<String> =
                            words.iter().skip(3).flat_map(|w| self.expand(w)).collect();
                        self.vars.remove(&v);
                        self.loops.push((v, join(&over, 6)));
                    }
                    words = &[];
                    break;
                }
                "case" => {
                    self.blocks += 1;
                    self.opaque = true;
                    words = &[];
                    break;
                }
                "function" => {
                    if let Some(n) = words.get(1).and_then(Word::literal) {
                        self.defs.insert(n);
                    }
                    self.opaque = true;
                    words = &[];
                    break;
                }
                _ => break,
            }
            words = &words[1..];
        }
        while let Some((name, value)) = words.first().and_then(Word::assignment) {
            if words.len() == 1 {
                self.assign(&name, &value, &seg.before);
            } else {
                // Only for this one command: it can still redirect what the command does.
                let had = self.vars.get(&name).cloned();
                self.assign(&name, &value, "");
                match had {
                    Some(v) => self.vars.insert(name, v),
                    None => self.vars.remove(&name),
                };
            }
            words = &words[1..];
        }
        let argv: Vec<String> = words.iter().flat_map(|w| self.expand(w)).collect();
        let body = seg.heredoc.as_ref();
        if let (Some(body), Some("cat")) = (body, argv.first().map(String::as_str)) {
            for r in seg.redirs.iter().filter(|r| r.op == ">" || r.op == ">>") {
                let to = self.at(&self.expand(&r.target).join(" "));
                let text = self.written.entry(to).or_default();
                if r.op == ">" {
                    text.clear();
                }
                text.push_str(body);
            }
        }
        let fetched = if argv.first().is_some_and(|p| !p.is_empty()) {
            self.program(&argv, input, depth)
        } else {
            None
        };
        for r in &seg.redirs {
            let to = self.expand(&r.target).join(" ");
            if matches!(
                to.as_str(),
                "/dev/null" | "/dev/stderr" | "/dev/stdout" | "/dev/tty" | "-"
            ) || (r.op == ">&" && to.chars().all(|c| c.is_ascii_digit()))
            {
                continue;
            }
            if to.starts_with("/dev/tcp/") || to.starts_with("/dev/udp/") {
                self.push(
                    Risk::Run,
                    format!("Open a network connection to {}", &to[9..]),
                );
            } else if to.starts_with("/dev/") && r.op != "<" {
                self.push(Risk::Danger, format!("Write straight to the device {to}"));
            } else if r.op == ">>" || r.op == "&>>" {
                self.push(Risk::Change, format!("Add to {}", self.at(&to)));
            } else if r.op != "<" {
                self.push(Risk::Change, format!("Write {}", self.at(&to)));
            }
        }
        fetched
    }

    /// Runs the words of a wrapper (`sudo`, `xargs`, `env`…) as a command of their own.
    fn nested(&mut self, argv: &[String], input: Input, depth: usize) -> Option<String> {
        if argv.is_empty() {
            return None;
        }
        if depth >= MAX_DEPTH {
            self.push(Risk::Run, format!("Run {}", clip(&argv.join(" "), 80)));
            return None;
        }
        self.program(argv, input, depth + 1)
    }

    /// Notes what a script's code appears to do.
    fn gist(&mut self, code: Option<String>) {
        if let Some(g) = code.and_then(|c| code_gist(&c)) {
            if !self.scripts.contains(&g) {
                self.scripts.push(g);
            }
        }
    }

    fn unknown(&mut self, argv: &[String]) {
        self.push(Risk::Run, format!("Run {}", clip(&argv.join(" "), 80)));
    }

    fn program(&mut self, argv: &[String], input: Input, depth: usize) -> Option<String> {
        const BINS: [&str; 7] = [
            "/bin/",
            "/usr/bin/",
            "/usr/local/bin/",
            "/sbin/",
            "/usr/sbin/",
            "/opt/homebrew/bin/",
            "/usr/local/sbin/",
        ];
        let full = argv[0].as_str();
        // Only a system program goes by its name: `./cat` could be anything.
        let prog = BINS
            .iter()
            .find_map(|b| full.strip_prefix(b))
            .unwrap_or(full);
        let rest = &argv[1..];
        if self.defs.contains(prog) || prog.contains(['/', '$']) {
            self.unknown(argv);
            return None;
        }
        if let [only] = rest {
            if matches!(only.as_str(), "--version" | "--help" | "-V") {
                self.push(
                    Risk::Read,
                    format!(
                        "Check {prog} {}",
                        &only.trim_start_matches('-').replace('V', "version")
                    ),
                );
                return None;
            }
        }
        let piped = input.piped;
        match prog {
            // ---- Wrappers ----
            "sudo" | "doas" => {
                let skip = lead(rest, &["-u", "-g", "-h", "-p", "-C", "-U"]);
                let was = std::mem::replace(&mut self.root, true);
                let r = self.nested(&rest[skip..], input, depth);
                self.root = was;
                return r;
            }
            "env" => {
                let mut skip = lead(rest, &["-u", "-C", "-S"]);
                while rest.get(skip).is_some_and(|w| w.contains('=')) {
                    self.opaque = true;
                    skip += 1;
                }
                if skip >= rest.len() {
                    self.push(Risk::Read, "List environment variables");
                    return None;
                }
                return self.nested(&rest[skip..], input, depth);
            }
            "command" | "builtin" if rest.first().is_some_and(|f| f == "-v" || f == "-V") => {
                self.push(Risk::Read, format!("Check for {}", reads(&rest[1..])));
            }
            "command" | "builtin" | "exec" | "nohup" | "setsid" | "nice" | "ionice" | "stdbuf"
            | "time" => {
                let skip = lead(rest, &["-n", "-c", "-p", "-a"]);
                return self.nested(&rest[skip..], input, depth);
            }
            "timeout" => {
                let skip = lead(rest, &["-k", "-s"]) + 1;
                return self.nested(rest.get(skip..).unwrap_or(&[]), input, depth);
            }
            "xargs" => {
                let skip = lead(rest, &["-n", "-P", "-I", "-d", "-L", "-s", "-a", "-E"]);
                let mark =
                    rest[..skip]
                        .iter()
                        .position(|f| f.starts_with("-I"))
                        .map(|i| match &rest[i][2..] {
                            "" => rest.get(i + 1).cloned().unwrap_or_else(|| "{}".into()),
                            m => m.to_owned(),
                        });
                let each = "each result".to_owned();
                let mut inner: Vec<String> = rest[skip..].to_vec();
                match mark {
                    Some(m) if !m.is_empty() => {
                        for w in &mut inner {
                            *w = w.replace(&m, &each);
                        }
                    }
                    _ => inner.push(each),
                }
                if inner.len() > 1 || skip < rest.len() {
                    let dir = self.dir.take();
                    self.nested(&inner, Input::default(), depth);
                    self.dir = dir;
                }
            }
            "eval" => {
                self.vars.clear();
                self.script(&rest.join(" "), depth + 1);
                self.opaque = true;
            }
            "source" | "." => {
                self.vars.clear();
                self.opaque = true;
                self.push(
                    Risk::Run,
                    format!(
                        "Load the shell script {}",
                        rest.first().map_or("", String::as_str)
                    ),
                );
            }
            p if is_shell(p) => {
                let c = rest
                    .iter()
                    .position(|f| f.starts_with('-') && !f.starts_with("--") && f.ends_with('c'));
                let file = rest.iter().find(|w| !w.starts_with('-'));
                if let Some(script) = c.and_then(|c| rest.get(c + 1)) {
                    self.script(&script.clone(), depth + 1);
                } else if let Some(f) = file {
                    let text = format!("Run the script {}", self.at(f));
                    self.push(Risk::Run, text);
                } else if let Some(h) = input.heredoc {
                    self.script(&h, depth + 1);
                } else if let Some(url) = input.fetched {
                    self.push(
                        Risk::Danger,
                        format!("Download a script from {url} and run it"),
                    );
                } else if piped {
                    self.push(Risk::Danger, "Run the previous step’s output as a script");
                } else {
                    self.push(Risk::Run, "Open a shell");
                }
            }

            // ---- Shell itself ----
            "cd" | "pushd" => {
                let to = rest.iter().find(|w| !w.starts_with('-')).cloned();
                self.dir = to.map(|t| self.at(&t));
                let text = self.dir.as_ref().map(|d| format!("Go to {}", short(d)));
                self.hush(text.unwrap_or_else(|| "Change folder".into()));
            }
            "popd" => self.dir = None,
            "export" | "declare" | "local" | "readonly" | "typeset" => {
                for w in rest {
                    if let Some((k, v)) = w.split_once('=') {
                        self.assign(k, &Word::plain(v), "&&");
                    }
                }
                self.hush("Set variables");
            }
            "read" | "unset" | "mapfile" | "readarray" => {
                for w in rest {
                    self.vars.remove(w);
                }
                self.hush("Set variables");
            }
            "alias" | "trap" | "enable" => {
                self.opaque = true;
                self.unknown(argv);
            }
            "echo" | "printf" => self.hush(format!("Print {}", quoted(&rest.join(" ")))),
            "true" | "false" | ":" | "wait" | "set" | "shopt" | "test" | "[" | "exit"
            | "return" | "break" | "continue" | "shift" => self.hush("Do a shell check"),
            "sleep" => self.hush(format!("Wait {}", rest.first().map_or("", String::as_str))),
            "pwd" => self.hush("Show the current folder"),

            // ---- Looking ----
            "cat" | "bat" | "less" | "more" | "head" | "tail" | "nl" | "tac" | "xxd"
            | "hexdump" | "od" | "strings" => {
                let a = args(
                    rest,
                    &["-n", "-c", "-s", "-l", "-A", "-B", "-C", "-j", "-N"],
                );
                if !a.ops.is_empty() && a.ops != ["-"] {
                    self.push(Risk::Read, format!("Read {}", reads(&a.ops)));
                } else if a.has(&["-f"]) && !piped {
                    self.unknown(argv);
                }
            }
            "wc" | "cut" | "tr" | "uniq" | "column" | "fold" | "rev" | "paste" | "jq" | "yq"
            | "comm" | "md5sum" | "sha256sum" | "sha1sum" | "base64" | "file" | "stat" | "du"
            | "df" | "realpath" | "readlink" | "basename" | "dirname" | "seq" => {
                if prog == "yq" && args(rest, &[]).has(&["-i", "--inplace"]) {
                    let f = rest.last().cloned().unwrap_or_default();
                    self.push(Risk::Change, format!("Edit {}", self.at(&f)));
                    return None;
                }
                let a = args(
                    rest,
                    &["-d", "-f", "-c", "-n", "-w", "-b", "--arg", "--max-depth"],
                );
                let script = matches!(prog, "jq" | "yq" | "tr") as usize;
                let files = a.ops.get(script..).unwrap_or(&[]);
                match prog {
                    "df" => self.push(Risk::Read, "Check free disk space"),
                    "du" => self.push(
                        Risk::Read,
                        format!("Measure the size of {}", or(reads(files), "this folder")),
                    ),
                    "wc" if !files.is_empty() => {
                        self.push(Risk::Read, format!("Count lines in {}", reads(files)))
                    }
                    "uniq" if files.len() > 1 => {
                        self.push(Risk::Change, format!("Write {}", self.at(&files[1])))
                    }
                    "xxd" | "seq" | "basename" | "dirname" | "tr" => {}
                    _ if files.is_empty() => {}
                    _ => self.push(Risk::Read, format!("Read {}", reads(files))),
                }
            }
            "sort" => {
                let a = args(rest, &["-k", "-t", "-o", "-S", "-T", "--output"]);
                if let Some(o) = a.value(&["-o", "--output"]) {
                    self.push(Risk::Change, format!("Write {}", self.at(o)));
                } else if a.flags.iter().any(|f| {
                    f.starts_with("--compress-program") || (f.starts_with("-o") && f.len() > 2)
                }) {
                    self.unknown(argv);
                } else if !a.ops.is_empty() {
                    self.push(Risk::Read, format!("Read {}", reads(&a.ops)));
                }
            }
            "grep" | "egrep" | "fgrep" | "zgrep" | "rg" | "ag" | "ugrep" => {
                let a = args(
                    rest,
                    &[
                        "-e",
                        "-f",
                        "-A",
                        "-B",
                        "-C",
                        "-m",
                        "-g",
                        "-t",
                        "-T",
                        "--include",
                        "--exclude",
                        "--exclude-dir",
                        "--glob",
                        "--type",
                        "-d",
                    ],
                );
                if a.flags.iter().any(|f| f.starts_with("--pre")) {
                    self.unknown(argv);
                    return None;
                }
                let named = a.value(&["-e", "--regexp"]).map(str::to_owned);
                let files = if named.is_some() {
                    &a.ops[..]
                } else {
                    a.ops.get(1..).unwrap_or(&[])
                };
                let what = named.unwrap_or_else(|| a.op(0).to_owned());
                if a.has(&["--files"]) {
                    self.push(Risk::Read, "List files");
                } else if !files.is_empty() {
                    self.push(
                        Risk::Read,
                        format!("Search {} for {}", reads(files), quoted(&what)),
                    );
                } else if !piped && input.heredoc.is_none() {
                    self.push(Risk::Read, format!("Search files for {}", quoted(&what)));
                }
            }
            "ls" | "tree" | "exa" | "eza" | "dir" => {
                let a = args(rest, &["-L", "-I", "-P", "-o"]);
                if prog == "tree" && a.value(&["-o"]).is_some() {
                    self.unknown(argv);
                } else {
                    self.push(Risk::Read, format!("List {}", or(reads(&a.ops), "files")));
                }
            }
            "find" => self.find(rest, depth),
            "fd" | "fdfind" => {
                let a = args(rest, &["-e", "-t", "-d", "-E"]);
                if a.has(&["-x", "-X", "--exec", "--exec-batch"]) {
                    self.unknown(argv);
                } else {
                    self.push(Risk::Read, format!("Find files named {}", quoted(a.op(0))));
                }
            }
            "diff" | "cmp" => {
                let a = args(rest, &["-U", "-C", "-x"]);
                self.push(Risk::Read, format!("Compare {}", reads(&a.ops)));
            }
            "which" | "whereis" | "type" => {
                self.push(Risk::Read, format!("Check for {}", reads(rest)))
            }
            "ps" | "top" | "htop" | "pgrep" | "lsof" | "ss" | "netstat" | "free" | "uptime"
            | "nproc" | "vmstat" => {
                self.push(Risk::Read, "Check running processes and system state")
            }
            "uname" | "whoami" | "id" | "groups" | "printenv" | "locale" | "tty" => {
                self.push(Risk::Read, "Check system details")
            }
            "date" => {
                if args(rest, &["-d"]).has(&["-s", "--set"]) {
                    self.push(Risk::Change, "Change the system clock");
                } else {
                    self.hush("Check the date");
                }
            }
            "journalctl" | "dmesg" => {
                if rest
                    .iter()
                    .any(|f| f.starts_with("--vacuum") || f == "--rotate" || f == "-C" || f == "-c")
                {
                    self.push(Risk::Danger, "Delete system logs");
                } else {
                    self.push(Risk::Read, "Read system logs");
                }
            }
            "sed" => {
                let a = args(rest, &["-e", "-f", "-l", "--expression", "--file"]);
                let scripts: Vec<&str> = a
                    .values
                    .iter()
                    .filter(|(k, _)| k.starts_with("-e") || k.starts_with("--e"))
                    .map(|(_, v)| v.as_str())
                    .collect();
                let inline = scripts.is_empty() && a.value(&["-f", "--file"]).is_none();
                let files = a.ops.get(inline as usize..).unwrap_or(&[]);
                let script = if inline {
                    a.op(0).to_owned()
                } else {
                    scripts.join("\n")
                };
                let in_place = a.flags.iter().any(|f| {
                    f.starts_with("--in-place") || (!f.starts_with("--") && f.contains('i'))
                });
                if in_place {
                    self.push(
                        Risk::Change,
                        format!("Edit {}", or(self.all(files), "files")),
                    );
                } else if !plain_sed(&script) {
                    self.unknown(argv);
                } else if !files.is_empty() {
                    let range = script.strip_suffix('p').filter(|r| {
                        !r.is_empty() && r.chars().all(|c| c.is_ascii_digit() || c == ',')
                    });
                    self.push(
                        Risk::Read,
                        match range {
                            Some(r) => {
                                format!("Read lines {} of {}", r.replace(',', "–"), reads(files))
                            }
                            None => format!("Read {}", reads(files)),
                        },
                    );
                }
            }
            "awk" | "gawk" | "mawk" => {
                let a = args(rest, &["-F", "-v", "-f", "-i"]);
                let script = a.op(0);
                if script.contains(['|', '>'])
                    || script.contains("system")
                    || !a.values.iter().all(|(k, _)| k == "-F" || k == "-v")
                {
                    self.unknown(argv);
                } else if a.ops.len() > 1 {
                    self.push(Risk::Read, format!("Read {}", reads(&a.ops[1..])));
                }
            }

            // ---- Files ----
            "rm" | "unlink" | "rmdir" | "shred" | "trash" => {
                let a = args(rest, &["-n", "-s"]);
                let what: Vec<String> = a
                    .ops
                    .iter()
                    .map(|p| match p.strip_suffix("/*") {
                        Some(d) => format!(
                            "everything in {}",
                            if d.is_empty() { "/".into() } else { self.at(d) }
                        ),
                        None if p == "*" => match &self.dir {
                            Some(d) => format!("everything in {d}"),
                            None => "everything in this folder".into(),
                        },
                        None => self.at(p),
                    })
                    .collect();
                let risk = if prog == "rmdir" {
                    Risk::Change
                } else {
                    Risk::Danger
                };
                let empty = if prog == "rmdir" {
                    "the empty folder "
                } else {
                    ""
                };
                self.push(
                    risk,
                    format!("Delete {empty}{}", or(join(&what, 6), "files")),
                );
            }
            "truncate" => {
                let a = args(rest, &["-s", "-r"]);
                self.push(
                    Risk::Danger,
                    format!("Cut {} to a set size", self.all(&a.ops)),
                );
            }
            "mv" | "cp" | "install" | "scp" | "rsync" => {
                let a = args(
                    rest,
                    &[
                        "-t",
                        "-m",
                        "-o",
                        "-g",
                        "-e",
                        "-P",
                        "-i",
                        "--exclude",
                        "--include",
                        "-S",
                    ],
                );
                let verb = match prog {
                    "mv" => "Move",
                    "rsync" => "Sync",
                    _ => "Copy",
                };
                let mut from = a.ops.clone();
                let to = match a.value(&["-t"]) {
                    Some(t) if prog != "rsync" => t.to_owned(),
                    _ => from.pop().unwrap_or_default(),
                };
                let text = format!("{verb} {} to {}", self.all(&from), self.at(&to));
                if prog == "rsync" && a.flags.iter().any(|f| f.starts_with("--del")) {
                    self.push(
                        Risk::Danger,
                        format!("{text}, deleting what is not in the source"),
                    );
                } else if prog == "rsync" && a.flags.iter().any(|f| f == "--remove-source-files") {
                    self.push(Risk::Danger, format!("{text}, deleting the source files"));
                } else {
                    self.push(Risk::Change, text);
                }
            }
            "mkdir" => {
                let a = args(rest, &["-m"]);
                self.push(
                    Risk::Change,
                    format!("Create the folder {}", self.all(&a.ops)),
                );
            }
            "touch" => {
                let a = args(rest, &["-d", "-t", "-r"]);
                self.push(Risk::Change, format!("Create {}", self.all(&a.ops)));
            }
            "ln" => {
                let a = args(rest, &["-t"]);
                self.push(
                    Risk::Change,
                    format!(
                        "Link {} to {}",
                        self.at(a.ops.last().map_or("", String::as_str)),
                        a.op(0)
                    ),
                );
            }
            "chmod" | "chown" | "chgrp" => {
                let a = args(rest, &[]);
                // `chmod -x f`: the mode looks like a flag.
                let (mode, files) = match a.ops.split_first() {
                    Some((m, f)) if !f.is_empty() => (m.clone(), f.to_vec()),
                    _ => (a.flags.last().cloned().unwrap_or_default(), a.ops.clone()),
                };
                let what = if prog == "chmod" {
                    "permissions"
                } else {
                    "owner"
                };
                let deep = if a.has(&["-R", "--recursive"]) {
                    " and everything in it"
                } else {
                    ""
                };
                self.push(
                    Risk::Change,
                    format!("Change the {what} of {}{deep} to {mode}", self.all(&files)),
                );
            }
            "tee" => {
                let a = args(rest, &[]);
                let verb = if a.has(&["-a", "--append"]) {
                    "Add to"
                } else {
                    "Write"
                };
                let files: Vec<String> = a
                    .ops
                    .iter()
                    .filter(|f| *f != "/dev/null")
                    .cloned()
                    .collect();
                if !files.is_empty() {
                    self.push(Risk::Change, format!("{verb} {}", self.all(&files)));
                }
            }
            "tar" | "unzip" | "zip" | "gzip" | "gunzip" | "7z" => {
                let first = rest.first().map_or("", String::as_str);
                if (prog == "tar" && !first.starts_with("--") && first.contains('t'))
                    || (prog == "unzip" && first == "-l")
                {
                    self.push(Risk::Read, "List what is in an archive");
                } else {
                    self.unknown(argv);
                }
            }
            "dd" => {
                let to = rest.iter().find_map(|w| w.strip_prefix("of="));
                match to {
                    Some(t) => self.push(Risk::Danger, format!("Write over {}", self.at(t))),
                    None => self.unknown(argv),
                }
            }
            p if p.starts_with("mkfs") || matches!(p, "fdisk" | "parted" | "wipefs") => self.push(
                Risk::Danger,
                format!(
                    "Format or repartition {}",
                    rest.last().map_or("a disk", String::as_str)
                ),
            ),

            // ---- Processes, services and the machine ----
            "kill" | "pkill" | "killall" => {
                let a = args(rest, &["-s", "-u"]);
                if rest.first().is_some_and(|f| f == "-0" || f == "-l") {
                    self.push(Risk::Read, "Check whether a process is running");
                } else if prog == "kill" {
                    self.push(Risk::Change, format!("Stop process {}", join(&a.ops, 6)));
                } else {
                    self.push(
                        Risk::Change,
                        format!("Stop every process matching {}", quoted(&a.ops.join(" "))),
                    );
                }
            }
            "systemctl" | "service" => {
                let a = args(rest, &["-n", "-p", "-t", "-M", "-H"]);
                let (verb, unit) = if prog == "service" {
                    (a.op(1), a.ops.get(..1).unwrap_or(&[]))
                } else {
                    (a.op(0), a.ops.get(1..).unwrap_or(&[]))
                };
                let unit = join(unit, 6);
                match verb {
                    "status" | "show" | "cat" | "is-active" | "is-enabled" | "is-failed" | "" => {
                        self.push(Risk::Read, format!("Check the service {unit}").trim_end())
                    }
                    v if v.starts_with("list-") => self.push(Risk::Read, "List services"),
                    "start" | "stop" | "restart" | "reload" | "enable" | "disable" | "mask"
                    | "unmask" => self.push(
                        Risk::Change,
                        format!("{} the service {unit}", capital(verb)),
                    ),
                    "poweroff" | "reboot" | "halt" | "suspend" => {
                        self.push(Risk::Danger, "Shut down or restart this machine")
                    }
                    _ => self.unknown(argv),
                }
            }
            "shutdown" | "reboot" | "poweroff" | "halt" => {
                self.push(Risk::Danger, "Shut down or restart this machine")
            }
            "crontab" => {
                let a = args(rest, &["-u"]);
                if a.has(&["-r"]) {
                    self.push(Risk::Danger, "Delete all scheduled jobs");
                } else if a.has(&["-l"]) {
                    self.push(Risk::Read, "List scheduled jobs");
                } else {
                    self.push(Risk::Danger, "Replace the scheduled jobs");
                }
            }

            // ---- Network ----
            "curl" | "wget" => return self.download(prog, rest),
            "ssh" => {
                let skip = lead(
                    rest,
                    &[
                        "-i", "-p", "-l", "-o", "-F", "-J", "-L", "-R", "-D", "-W", "-E", "-b",
                        "-c", "-m",
                    ],
                );
                let host = rest.get(skip).cloned().unwrap_or_default();
                let mut cmd = rest.get(skip + 1..).unwrap_or(&[]).join(" ");
                if cmd.is_empty() {
                    cmd = input.heredoc.unwrap_or_default();
                }
                if cmd.is_empty() {
                    self.push(Risk::Run, format!("Connect to {host} over SSH"));
                } else {
                    for st in shell(&cmd).steps {
                        self.push(st.risk, format!("On {host}: {}", st.text));
                    }
                }
            }
            "ping" | "dig" | "nslookup" | "host" => self.push(
                Risk::Read,
                format!(
                    "Check the network address {}",
                    rest.last().map_or("", String::as_str)
                ),
            ),

            // ---- Tools ----
            "git" => self.git(rest, argv),
            "gh" => self.gh(rest, argv),
            "npm" | "pnpm" | "yarn" | "bun" => {
                let a = args(
                    rest,
                    &["-w", "--prefix", "-C", "--workspace", "--filter", "-F"],
                );
                let more = a.ops.get(1..).unwrap_or(&[]).to_vec();
                match a.op(0) {
                    "" if prog == "yarn" => self.push(Risk::Run, "Install the project’s packages"),
                    "install" | "i" | "ci" | "add" => {
                        if more.is_empty() {
                            self.push(Risk::Run, "Install the project’s packages");
                        } else {
                            self.push(
                                Risk::Run,
                                format!("Install the {prog} package {}", join(&more, 6)),
                            );
                        }
                    }
                    "uninstall" | "remove" | "rm" => self.push(
                        Risk::Change,
                        format!("Remove the {prog} package {}", join(&more, 6)),
                    ),
                    "test" | "t" => self.push(Risk::Run, "Run the project’s tests"),
                    "run" | "run-script" => {
                        self.push(Risk::Run, format!("Run the project’s “{}” script", a.op(1)))
                    }
                    "publish" => self.push(Risk::Danger, "Publish this package for everyone"),
                    "ls" | "list" | "view" | "info" | "outdated" | "why" => {
                        self.push(Risk::Read, "Look up packages")
                    }
                    _ => self.unknown(argv),
                }
            }
            "npx" | "bunx" | "pnpx" | "uvx" | "pipx" => {
                let a = args(rest, &["-p", "--package", "-c"]);
                if a.ops.is_empty() || a.has(&["-c"]) {
                    self.unknown(argv);
                } else {
                    self.push(
                        Risk::Run,
                        format!("Run the package tool {}", clip(&a.ops.join(" "), 60)),
                    );
                }
            }
            "pip" | "pip3" | "apt" | "apt-get" | "dnf" | "yum" | "brew" | "pacman" | "apk"
            | "snap" => {
                let a = args(rest, &["-r", "-t"]);
                let more = join(a.ops.get(1..).unwrap_or(&[]), 6);
                match a.op(0) {
                    "install" | "add" => {
                        self.push(Risk::Run, format!("Install {}", or(more, "packages")))
                    }
                    "uninstall" | "remove" | "purge" | "autoremove" | "del" => {
                        self.push(Risk::Danger, format!("Uninstall {}", or(more, "packages")))
                    }
                    "update" | "upgrade" | "dist-upgrade" => {
                        self.push(Risk::Change, format!("Update {}", or(more, "packages")))
                    }
                    "list" | "show" | "search" | "info" | "freeze" => {
                        self.push(Risk::Read, "Look up packages")
                    }
                    _ => self.unknown(argv),
                }
            }
            "cargo" => {
                let a = args(
                    rest,
                    &[
                        "-p",
                        "--package",
                        "--manifest-path",
                        "--features",
                        "--target",
                        "-j",
                    ],
                );
                let verb = a
                    .ops
                    .iter()
                    .find(|o| !o.starts_with('+'))
                    .cloned()
                    .unwrap_or_default();
                match verb.as_str() {
                    "build" | "b" => self.push(Risk::Run, "Build the Rust project"),
                    "check" | "c" | "clippy" => {
                        self.push(Risk::Run, "Check the Rust project for errors")
                    }
                    "test" | "t" => self.push(Risk::Run, "Run the Rust tests"),
                    "fmt" => self.push(Risk::Change, "Format the Rust code"),
                    "clean" => self.push(Risk::Danger, "Delete the Rust build output"),
                    "publish" => self.push(Risk::Danger, "Publish this crate for everyone"),
                    _ => self.unknown(argv),
                }
            }
            "python" | "python3" | "node" | "ruby" | "perl" | "php" | "deno" | "tsx" => {
                let lang = match prog {
                    "python" | "python3" => "Python",
                    "node" => "Node",
                    "tsx" => "TypeScript",
                    "php" => "PHP",
                    "ruby" => "Ruby",
                    "perl" => "Perl",
                    _ => "Deno",
                }
                .to_owned();
                let a = args(
                    rest,
                    &[
                        "-c",
                        "-e",
                        "-m",
                        "--import",
                        "-r",
                        "--require",
                        "-p",
                        "--eval",
                    ],
                );
                if prog == "perl"
                    && a.flags
                        .iter()
                        .any(|f| f.starts_with("-i") || f.starts_with("-pi"))
                {
                    self.push(
                        Risk::Change,
                        format!(
                            "Edit {}",
                            or(self.all(a.ops.get(1..).unwrap_or(&[])), "files")
                        ),
                    );
                } else if let (Some(m), true) = (a.value(&["-m"]), lang == "Python") {
                    self.push(Risk::Run, format!("Run the Python module {m}"));
                } else if a.value(&["-c", "-e", "-p", "--eval"]).is_some() || prog == "perl" {
                    self.gist(a.value(&["-c", "-e", "-p", "--eval"]).map(str::to_owned));
                    self.push(
                        Risk::Run,
                        format!("Run a short {lang} script written in the command"),
                    );
                } else if let Some(f) = a.ops.iter().find(|o| *o != "-") {
                    self.gist(self.written.get(&self.at(f)).cloned());
                    self.push(Risk::Run, format!("Run the {lang} script {}", self.at(f)));
                } else if let Some(url) = input.fetched {
                    self.push(
                        Risk::Danger,
                        format!("Download a script from {url} and run it"),
                    );
                } else if piped {
                    self.push(
                        Risk::Danger,
                        format!("Run the previous step’s output as a {lang} script"),
                    );
                } else {
                    self.gist(input.heredoc);
                    self.push(
                        Risk::Run,
                        format!("Run a short {lang} script written in the command"),
                    );
                }
            }
            "docker" | "podman" => {
                let a = args(rest, &["-H", "-f", "--context", "-n"]);
                let (one, two) = (a.op(0), a.op(1));
                let names = join(a.ops.get(1..).unwrap_or(&[]), 6);
                match (one, two) {
                    ("ps" | "images" | "logs" | "inspect" | "stats" | "version" | "info", _) => {
                        self.push(Risk::Read, "Look at containers")
                    }
                    ("compose", "ps" | "logs" | "config") => {
                        self.push(Risk::Read, "Look at containers")
                    }
                    ("rm" | "rmi", _) => self.push(
                        Risk::Danger,
                        format!("Delete the container or image {names}"),
                    ),
                    (_, "prune" | "rm") => self.push(
                        Risk::Danger,
                        format!("Delete containers, images or volumes ({one} {two})"),
                    ),
                    ("compose", "down") if rest.iter().any(|f| f == "-v" || f == "--volumes") => {
                        self.push(Risk::Danger, "Stop the containers and delete their data")
                    }
                    ("compose", "up") => self.push(Risk::Run, "Start the project’s containers"),
                    ("compose", "down" | "stop") => {
                        self.push(Risk::Change, "Stop the project’s containers")
                    }
                    ("start" | "stop" | "restart" | "kill", _) => self.push(
                        Risk::Change,
                        format!("{} the container {names}", capital(one)),
                    ),
                    _ => self.unknown(argv),
                }
            }
            "kubectl" => {
                let a = args(rest, &["-n", "--namespace", "--context", "-o", "-f", "-l"]);
                let what = join(a.ops.get(1..).unwrap_or(&[]), 6);
                match a.op(0) {
                    "get" | "describe" | "logs" | "top" => self.push(
                        Risk::Read,
                        format!("Look at {} in Kubernetes", or(what, "resources")),
                    ),
                    "delete" => self.push(
                        Risk::Danger,
                        format!("Delete {} from Kubernetes", or(what, "resources")),
                    ),
                    _ => self.unknown(argv),
                }
            }
            "terraform" | "tofu" if rest.iter().any(|w| w == "destroy") => {
                self.push(Risk::Danger, "Destroy the Terraform infrastructure")
            }
            "psql" | "mysql" | "sqlite3" | "mariadb" => {
                let mut sql = rest.join(" ");
                sql.push_str(input.heredoc.as_deref().unwrap_or(""));
                let up = sql.to_uppercase();
                let hard = ["DROP ", "DELETE ", "TRUNCATE "]
                    .iter()
                    .any(|k| up.contains(k));
                if hard {
                    self.push(
                        Risk::Danger,
                        format!("Delete data from a database: {}", quoted(&sql)),
                    );
                } else {
                    self.push(
                        Risk::Run,
                        format!("Run a database command: {}", quoted(&sql)),
                    );
                }
            }
            _ => self.unknown(argv),
        }
        None
    }

    fn find(&mut self, rest: &[String], depth: usize) {
        let at = rest
            .iter()
            .position(|w| w.starts_with('-') || w == "(" || w == "!")
            .unwrap_or(rest.len());
        let places = &rest[..at];
        let tests = &rest[at..];
        let name = tests
            .iter()
            .position(|w| matches!(w.as_str(), "-name" | "-iname" | "-path"))
            .and_then(|i| tests.get(i + 1))
            .map(|n| format!(" matching {}", quoted(n)))
            .unwrap_or_default();
        let found = format!(
            "the files found in {}{name}",
            or(self.all(places), "this folder")
        );
        let mut acted = false;
        if tests.iter().any(|w| w == "-delete") {
            acted = true;
            self.push(Risk::Danger, format!("Delete {found}"));
        }
        for (i, w) in tests.iter().enumerate() {
            match w.as_str() {
                "-exec" | "-execdir" | "-ok" | "-okdir" => {
                    acted = true;
                    let inner: Vec<String> = tests[i + 1..]
                        .iter()
                        .take_while(|x| *x != ";" && *x != "+")
                        .map(|x| x.replace("{}", &found))
                        .collect();
                    let dir = self.dir.take();
                    self.nested(&inner, Input::default(), depth);
                    self.dir = dir;
                }
                "-fprint" | "-fprintf" | "-fls" | "-fprint0" => {
                    acted = true;
                    let f = tests.get(i + 1).cloned().unwrap_or_default();
                    self.push(Risk::Change, format!("Write {}", self.at(&f)));
                }
                _ => {}
            }
        }
        if !acted {
            self.push(
                Risk::Read,
                format!("Find files in {}{name}", or(reads(places), "this folder")),
            );
        }
    }

    fn download(&mut self, prog: &str, rest: &[String]) -> Option<String> {
        let wget = prog == "wget";
        let a = args(
            rest,
            &[
                // A plain flag for curl; wget's takes a file.
                if wget { "-O" } else { "-o" },
                "-o",
                "-X",
                "-H",
                "-d",
                "-F",
                "-T",
                "-u",
                "-A",
                "-b",
                "-c",
                "-e",
                "-m",
                "-w",
                "-x",
                "-P",
                "-K",
                "--request",
                "--data",
                "--data-raw",
                "--data-binary",
                "--header",
                "--output",
                "--form",
                "--form-string",
                "--upload-file",
                "--json",
                "--max-time",
                "--connect-timeout",
                "--retry",
                "--user",
                "--data-urlencode",
                "--url",
                "--resolve",
                "--cacert",
            ],
        );
        let url = a
            .value(&["--url"])
            .or_else(|| a.ops.iter().map(String::as_str).find(|o| o.contains("://")))
            .unwrap_or(a.op(0))
            .to_owned();
        let method = a
            .value(&["-X", "--request", "--method"])
            .map(str::to_uppercase);
        let method = method.or_else(|| {
            a.flags.iter().find_map(|f| {
                f.strip_prefix("-X")
                    .filter(|m| !m.is_empty())
                    .map(str::to_uppercase)
            })
        });
        let sends = a.has(&["-T"]) && prog == "curl"
            || a.flags.iter().any(|f| {
                (prog == "curl" && (f.starts_with("-d") || f.starts_with("-F")))
                    || ["--data", "--form", "--upload", "--json", "--post", "--body"]
                        .iter()
                        .any(|p| f.starts_with(p))
            });
        if a.has(&["-K", "--config"]) && prog == "curl" {
            self.push(Risk::Run, format!("Fetch {url} with settings from a file"));
            return None;
        }
        match method.as_deref() {
            Some("DELETE") => {
                self.push(Risk::Danger, format!("Send a delete request to {url}"));
                return None;
            }
            Some("GET" | "HEAD") | None if !sends => {}
            _ => {
                self.push(Risk::Run, format!("Send data to {url}"));
                return None;
            }
        }
        let to = if prog == "curl" {
            a.value(&["-o", "--output"])
        } else {
            a.value(&["-O", "--output-document"])
        };
        match to {
            Some("/dev/null") => self.push(Risk::Read, format!("Check {url}")),
            Some("-") => {
                self.push(Risk::Read, format!("Open {url}"));
                return Some(url);
            }
            Some(f) => {
                let f = self.at(f);
                self.push(Risk::Change, format!("Download {url} to {f}"));
            }
            None if prog == "wget" && !a.has(&["-O"]) => {
                self.push(Risk::Change, format!("Download {url}"))
            }
            None if a.has(&["-O", "-o"]) && prog == "curl" => {
                self.push(Risk::Change, format!("Download {url}"))
            }
            None => {
                self.push(Risk::Read, format!("Open {url}"));
                return Some(url);
            }
        }
        None
    }

    fn git(&mut self, rest: &[String], argv: &[String]) {
        let mut i = 0;
        let mut dir = None;
        while let Some(w) = rest.get(i).filter(|w| w.starts_with('-')) {
            match w.as_str() {
                "-C" => dir = rest.get(i + 1).cloned(),
                "-c" => {
                    if !rest
                        .get(i + 1)
                        .is_some_and(|v| v.starts_with("color.") || v.starts_with("user."))
                    {
                        self.opaque = true;
                    }
                }
                "--exec-path" | "--config-env" => self.opaque = true,
                _ => {}
            }
            i += if matches!(w.as_str(), "-C" | "-c" | "--git-dir" | "--work-tree") {
                2
            } else {
                1
            };
        }
        let was = self.dir.clone();
        if let Some(d) = &dir {
            self.dir = Some(self.at(d));
        }
        let place = dir
            .map(|d| format!(" in {}", self.at(&d).trim_end_matches("/.")))
            .filter(|_| was != self.dir)
            .map(|_| format!(" in {}", self.dir.clone().unwrap_or_default()))
            .unwrap_or_default();
        let sub = rest.get(i).map_or("", String::as_str);
        let tail = rest.get(i + 1..).unwrap_or(&[]);
        let a = args(
            tail,
            &[
                "-m", "-F", "-n", "-b", "-B", "-c", "-C", "-s", "--source", "-u", "--format",
                "--author", "--since", "-o",
            ],
        );
        let ops = join(&a.ops, 6);
        let (risk, text): (Risk, String) = match sub {
            _ if a.flags.iter().any(|f| {
                f.starts_with("--output")
                    || f.starts_with("--ext-diff")
                    || f.starts_with("--open-files")
            }) =>
            {
                (Risk::Run, format!("Run {}", clip(&argv.join(" "), 80)))
            }
            "status" => (Risk::Read, "Check git status".into()),
            "diff" => (Risk::Read, "Look at the code changes".into()),
            "log" | "shortlog" | "rev-list" | "blame" => {
                (Risk::Read, "Look at the git history".into())
            }
            "show" => (
                Risk::Read,
                format!("Look at {}", or(ops, "the last commit")),
            ),
            "rev-parse" | "ls-files" | "ls-tree" | "describe" | "merge-base" | "cat-file"
            | "name-rev" | "for-each-ref" | "show-ref" | "check-ignore" | "ls-remote"
            | "count-objects" | "cherry" | "var" | "" => (Risk::Read, "Look up git details".into()),
            "reflog" if a.op(0).is_empty() || a.op(0) == "show" => {
                (Risk::Read, "Look at the git history".into())
            }
            "grep" => (
                Risk::Read,
                format!("Search the code for {}", quoted(a.op(0))),
            ),
            "branch" => {
                if a.has(&["-d", "-D", "--delete"]) {
                    let remote = if a.has(&["-r"]) {
                        "remote-tracking "
                    } else {
                        ""
                    };
                    (Risk::Danger, format!("Delete the {remote}branch {ops}"))
                } else if a.has(&["-m", "-M", "--move"]) {
                    let names = a
                        .values
                        .iter()
                        .map(|(_, v)| v.clone())
                        .chain(a.ops.clone())
                        .collect::<Vec<_>>();
                    (
                        Risk::Change,
                        format!("Rename the branch {}", names.join(" to ")),
                    )
                } else if a.has(&["-f", "--force"]) {
                    (Risk::Danger, format!("Move the branch {}", a.op(0)))
                } else if a.flags.iter().any(|f| {
                    f.starts_with("--set-upstream")
                        || f == "-u"
                        || f.starts_with("--unset")
                        || f.starts_with("--edit")
                }) {
                    (Risk::Change, "Change a branch’s settings".into())
                } else if a.ops.is_empty()
                    || a.flags.iter().any(|f| {
                        [
                            "--list",
                            "-l",
                            "--contains",
                            "--merged",
                            "--no-merged",
                            "--show-current",
                            "-a",
                            "-r",
                            "--points-at",
                        ]
                        .contains(&f.as_str())
                    })
                {
                    (Risk::Read, "List branches".into())
                } else {
                    (Risk::Change, format!("Create the branch {}", a.op(0)))
                }
            }
            "tag" => {
                if a.has(&["-d", "--delete"]) {
                    (Risk::Danger, format!("Delete the tag {ops}"))
                } else if a.has(&["-l", "--list"]) || (a.ops.is_empty() && a.values.is_empty()) {
                    (Risk::Read, "List tags".into())
                } else {
                    (Risk::Change, format!("Create the tag {}", a.op(0)))
                }
            }
            "remote" => match a.op(0) {
                "" | "show" | "get-url" => (Risk::Read, "Look at the git remotes".into()),
                v => (
                    Risk::Change,
                    format!("Change the git remotes ({v} {})", a.ops[1..].join(" ")),
                ),
            },
            "stash" => match a.op(0) {
                "list" | "show" => (Risk::Read, "Look at stashed changes".into()),
                "drop" | "clear" => (Risk::Danger, "Delete stashed changes".into()),
                "pop" | "apply" => (Risk::Change, "Bring back stashed changes".into()),
                _ => (Risk::Change, "Set uncommitted changes aside (stash)".into()),
            },
            "worktree" => match a.op(0) {
                "list" => (Risk::Read, "List worktrees".into()),
                "add" => {
                    let new = a
                        .value(&["-b", "-B"])
                        .map(|b| format!(" on a new branch {b}"))
                        .unwrap_or_default();
                    (
                        Risk::Change,
                        format!("Create a worktree at {}{new}", self.at(a.op(1))),
                    )
                }
                "remove" => (
                    Risk::Danger,
                    format!("Delete the worktree {}", self.all(&a.ops[1..])),
                ),
                "prune" => (Risk::Change, "Tidy up records of deleted worktrees".into()),
                v => (Risk::Change, format!("Change worktrees ({v})")),
            },
            "config" => {
                let looks = a
                    .flags
                    .iter()
                    .any(|f| f.starts_with("--get") || f == "--list" || f == "-l")
                    || (a.ops.len() == 1
                        && !a.flags.iter().any(|f| {
                            f.starts_with("--unset")
                                || f.starts_with("--remove")
                                || f == "--edit"
                                || f == "-e"
                        }));
                if looks {
                    (Risk::Read, "Look at the git settings".into())
                } else {
                    self.opaque = true;
                    (Risk::Change, format!("Change the git setting {}", a.op(0)))
                }
            }
            "add" => {
                let everything = a.ops.is_empty() || a.ops == ["."] || a.has(&["-A", "--all"]);
                (
                    Risk::Change,
                    format!(
                        "Stage {} for commit",
                        if everything {
                            "all changes".into()
                        } else {
                            ops
                        }
                    ),
                )
            }
            "commit" => {
                let msg = a.value(&["-m", "--message"]).or_else(|| {
                    // `-am "…"`: the message is the next word.
                    a.flags
                        .iter()
                        .any(|f| !f.starts_with("--") && f.ends_with('m'))
                        .then(|| a.op(0))
                });
                let msg = msg
                    .and_then(|m| m.lines().next())
                    .filter(|m| !m.is_empty() && !m.contains("$("));
                let verb = if a.has(&["--amend"]) {
                    "Rewrite the last commit"
                } else {
                    "Commit the changes"
                };
                (
                    Risk::Change,
                    match msg {
                        Some(m) => format!("{verb}: {}", quoted(m)),
                        None => verb.into(),
                    },
                )
            }
            "push" => {
                let remote = or(a.op(0).to_owned(), "the remote");
                let refs = a.ops.get(1..).unwrap_or(&[]);
                let names = join(refs, 6);
                let tags = if a.has(&["--tags"]) {
                    "tags"
                } else {
                    "commits"
                };
                if a.has(&["-d", "--delete"]) || refs.iter().any(|r| r.starts_with(':')) {
                    (
                        Risk::Danger,
                        format!("Delete {} from {remote}", names.replace(':', "")),
                    )
                } else if a.has(&["-f", "--mirror", "--prune"])
                    || a.flags.iter().any(|f| f.starts_with("--force"))
                    || refs.iter().any(|r| r.starts_with('+'))
                {
                    (
                        Risk::Danger,
                        format!(
                            "Force-push {} to {remote}, replacing what is there",
                            or(names, "this branch")
                        ),
                    )
                } else {
                    (
                        Risk::Change,
                        format!("Push {} to {remote}", or(names, tags)),
                    )
                }
            }
            "pull" => (
                Risk::Change,
                format!("Pull the latest changes {}", ops).trim_end().into(),
            ),
            "fetch" => (Risk::Change, "Fetch the latest from the remote".into()),
            "clone" => (Risk::Change, format!("Clone {}", a.ops.join(" to "))),
            "init" => (Risk::Change, "Create a git repository".into()),
            "checkout" | "switch" => {
                let new = a.value(&["-b", "-B", "-c", "-C"]);
                let paths = tail.iter().position(|w| w == "--").map(|i| &tail[i + 1..]);
                if let Some(b) = new {
                    (
                        Risk::Change,
                        format!("Create the branch {b} and switch to it"),
                    )
                } else if let Some(p) = paths.filter(|p| !p.is_empty()) {
                    (Risk::Danger, format!("Discard changes in {}", self.all(p)))
                } else if a.ops.iter().any(|o| o == ".") || a.ops.len() > 1 {
                    (Risk::Danger, format!("Discard changes in {ops}"))
                } else if a.has(&["-f", "--force", "--discard-changes"]) {
                    (
                        Risk::Danger,
                        format!("Switch to {ops} and discard uncommitted changes"),
                    )
                } else {
                    (Risk::Change, format!("Switch to {ops}"))
                }
            }
            "restore" if a.has(&["-S", "--staged"]) && !a.has(&["-W", "--worktree"]) => {
                (Risk::Change, format!("Unstage {ops}"))
            }
            "restore" => (
                Risk::Danger,
                format!("Discard changes in {}", self.all(&a.ops)),
            ),
            "reset" => {
                if a.has(&["--hard", "--merge", "--keep"]) {
                    (
                        Risk::Danger,
                        format!(
                            "Go back to {} and discard uncommitted changes",
                            or(ops, "the last commit")
                        ),
                    )
                } else {
                    (
                        Risk::Change,
                        format!("Unstage or go back to {}", or(ops, "the last commit")),
                    )
                }
            }
            "clean" if a.has(&["-n", "--dry-run"]) => (Risk::Read, "List untracked files".into()),
            "clean" => (Risk::Danger, "Delete untracked files".into()),
            "rm" if a.has(&["--cached"]) => (Risk::Change, format!("Stop tracking {ops}")),
            "rm" => (Risk::Danger, format!("Delete {}", self.all(&a.ops))),
            "mv" => (Risk::Change, format!("Move {}", a.ops.join(" to "))),
            "merge" | "rebase" | "cherry-pick" | "revert" | "am" => {
                if let Some(f) = ["--abort", "--continue", "--skip", "--quit"]
                    .iter()
                    .find(|f| a.has(&[f]))
                {
                    (Risk::Change, format!("{} the {sub}", capital(&f[2..])))
                } else {
                    let exec = a
                        .flags
                        .iter()
                        .any(|f| f.starts_with("--exec") || f == "-x" && sub == "rebase");
                    let text = match sub {
                        "merge" => format!("Merge {ops} into this branch"),
                        "rebase" => {
                            format!("Replay this branch on top of {}", or(ops, "its upstream"))
                        }
                        "revert" => format!("Undo the commit {ops}"),
                        "am" => "Apply patches".into(),
                        _ => format!("Copy the commit {ops} to this branch"),
                    };
                    (if exec { Risk::Run } else { Risk::Change }, text)
                }
            }
            _ => (Risk::Run, format!("Run {}", clip(&argv.join(" "), 80))),
        };
        self.dir = was;
        // A path in the text already says where.
        let place = if text.contains(place.trim_start_matches(" in ")) {
            String::new()
        } else {
            place
        };
        self.push(risk, format!("{text}{place}"));
    }

    fn gh(&mut self, rest: &[String], argv: &[String]) {
        let a = args(
            rest,
            &[
                "-R", "--repo", "-L", "--limit", "--json", "-q", "--jq", "-t", "--title", "-b",
                "--body", "-X", "--method", "-f", "-F", "-H", "--ref", "-B", "--base",
            ],
        );
        let (noun, verb) = (a.op(0), a.op(1));
        let named = match noun {
            "pr" => "pull request",
            "run" => "CI run",
            "repo" => "repository",
            "workflow" => "CI workflow",
            n => n,
        }
        .to_owned();
        let what = join(a.ops.get(2..).unwrap_or(&[]), 6);
        match (noun, verb) {
            ("api", _) => {
                let method = a.value(&["-X", "--method"]).map(str::to_uppercase);
                let sends = a.has(&["-f", "-F", "--input"])
                    || a.flags
                        .iter()
                        .any(|f| f.starts_with("--field") || f.starts_with("--raw-field"));
                match method.as_deref() {
                    Some("DELETE") => self.push(Risk::Danger, format!("Delete {verb} on GitHub")),
                    Some("GET") => self.push(Risk::Read, "Look things up on GitHub"),
                    None if !sends => self.push(Risk::Read, "Look things up on GitHub"),
                    _ => self.push(Risk::Run, format!("Change {verb} on GitHub")),
                }
            }
            (_, "view" | "list" | "status" | "checks" | "diff" | "watch")
            | ("search" | "status", _) => self.push(
                Risk::Read,
                format!(
                    "Look at {} on GitHub",
                    or(format!("{named} {what}").trim().to_owned(), "things")
                ),
            ),
            (_, "delete") => {
                self.push(Risk::Danger, format!("Delete the {named} {what} on GitHub"))
            }
            ("workflow", "run") => self.push(Risk::Run, format!("Start the CI workflow {what}")),
            ("pr" | "issue" | "release" | "run" | "repo", v) if !v.is_empty() => {
                let extra = if v == "merge" && a.has(&["-d", "--delete-branch"]) {
                    " and delete its branch"
                } else {
                    ""
                };
                self.push(
                    Risk::Change,
                    format!(
                        "{} {} on GitHub{extra}",
                        capital(v),
                        format!("the {named} {what}").trim_end()
                    ),
                )
            }
            _ => self.unknown(argv),
        }
    }
}

/// How many leading words are flags (with the values of `valued` ones).
fn lead(words: &[String], valued: &[&str]) -> usize {
    let mut i = 0;
    while let Some(w) = words.get(i).filter(|w| w.starts_with('-') && w.len() > 1) {
        i += 1;
        if w == "--" {
            break;
        }
        if valued.contains(&w.as_str()) {
            i += 1;
        }
    }
    i.min(words.len())
}

fn or(t: String, other: &str) -> String {
    if t.trim().is_empty() {
        other.to_owned()
    } else {
        t
    }
}

fn capital(t: &str) -> String {
    let mut c = t.chars();
    c.next()
        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
        .unwrap_or_default()
}

/// A sed script that only selects or substitutes: no `w` (write a file) or `e` (run a command).
fn plain_sed(script: &str) -> bool {
    script.split([';', '\n']).all(|c| {
        let c = c.trim();
        let tail: String = c
            .chars()
            .rev()
            .take_while(|ch| ch.is_ascii_alphanumeric())
            .collect();
        let body = c.trim_start_matches(|ch: char| ch.is_ascii_digit() || ",$!~+ ".contains(ch));
        let writes = c.contains(" w ")
            || c.contains("/w ")
            || c.contains("gw ")
            || body.starts_with(['w', 'W', 'e']);
        !writes && !(tail.contains('e') && tail.len() <= 4)
    })
}

#[cfg(test)]
#[path = "explain_tests.rs"]
mod tests;

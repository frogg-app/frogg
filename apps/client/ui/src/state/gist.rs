//! A short name for a shell command in a list: "Run the tests stay and guests" for
//! `cd /tmp/x; timeout 600 node server/stay.test.mjs && node server/guests.test.mjs`. Fixed rules,
//! with no model and no network. `None` when no rule fits, so the command itself is shown.
//!
//! Unlike `explain`, which a person approves from, this names only the part that takes the time.

use super::explain::{self, Risk};
use super::shell_words::{self, Part, Seg, Word};

const MAX_DEPTH: usize = 4;
/// A command this short says it as well itself.
const SHORT: usize = 32;

/// What a part of a command does, the one to name the whole after first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Test,
    Build,
    Install,
    Check,
    Serve,
    Wait,
    Transfer,
    Script,
}

#[derive(Default)]
struct Found {
    parts: Vec<(Kind, String)>,
    /// Test files, named together.
    tests: Vec<String>,
    /// What a waiting loop looks for.
    until: Option<String>,
    loops: bool,
    sleeps: bool,
}

/// A name for `cmd`, unless it is short enough to read or no rule fits.
pub fn row(cmd: &str) -> Option<String> {
    if cmd.trim().chars().count() <= SHORT {
        return None;
    }
    of(cmd)
}

/// A name for `cmd`, when a rule fits.
pub fn of(cmd: &str) -> Option<String> {
    let mut f = Found::default();
    f.script(cmd, 0);
    if !f.tests.is_empty() {
        let names = &f.tests;
        let noun = if names.len() == 1 { "test" } else { "tests" };
        let more = names.len().saturating_sub(3);
        let mut text = format!("Run the {noun} {}", names[..names.len() - more].join(", "));
        if more > 0 {
            text.push_str(&format!(" +{more}"));
        }
        f.parts.push((Kind::Test, text));
    }
    if f.loops && f.sleeps {
        let text = f.until.take().map_or_else(
            || "Wait and check again".to_owned(),
            |what| format!("Wait for {what}"),
        );
        f.parts.push((Kind::Wait, text));
    }
    // The first of the kind that matters most.
    let best = f.parts.iter().map(|(k, _)| *k).min();
    if let Some(best) = best {
        return f.parts.into_iter().find(|(k, _)| *k == best).map(|p| p.1);
    }
    // One step that `explain` knows by name; what it can't see into it quotes as run.
    let e = explain::shell(cmd);
    match e.steps.as_slice() {
        [only] if only.risk != Risk::Run => Some(only.text.clone()),
        _ => None,
    }
}

/// The text of a word whose value is known.
fn text(w: &Word) -> Option<String> {
    w.0.iter()
        .map(|p| match p {
            Part::Lit(t, _) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

fn base(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

/// `stay` for `server/stay.test.mjs`.
fn test_name(word: &str) -> Option<String> {
    let file = base(word);
    if word.starts_with('-') || file.contains(['*', '|', ' ', '(', '\\', '$']) {
        return None;
    }
    let (name, _) = file
        .split_once(".test.")
        .or_else(|| file.split_once(".spec."))?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// The words after a wrapper's own: `rest` past its options, then past `skip` more.
fn past(rest: &[String], valued: &[&str], skip: usize) -> usize {
    let mut i = 0;
    while let Some(w) = rest.get(i).filter(|w| w.starts_with('-')) {
        i += if valued.contains(&w.as_str()) { 2 } else { 1 };
    }
    (i + skip).min(rest.len())
}

impl Found {
    fn push(&mut self, kind: Kind, text: impl Into<String>) {
        self.parts.push((kind, text.into()));
    }

    fn script(&mut self, cmd: &str, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for seg in shell_words::parse(cmd).unwrap_or_default() {
            self.seg(&seg, depth);
        }
    }

    fn seg(&mut self, seg: &Seg, depth: usize) {
        let mut words = seg.words.as_slice();
        // Keywords and `NAME=value` in front of the command.
        while let Some(first) = words.first() {
            match first.literal().as_deref() {
                Some("while" | "until") => self.loops = true,
                Some("for") => {
                    self.loops = true;
                    return;
                }
                Some("do" | "then" | "else" | "if" | "elif" | "!" | "{" | "(" | "time") => {}
                _ if first.assignment().is_some() => {}
                _ => break,
            }
            words = &words[1..];
        }
        // A word that is only known when it runs stands as "$".
        let argv: Vec<String> = words
            .iter()
            .map(|w| text(w).unwrap_or_else(|| "$".into()))
            .collect();
        self.command(&argv, seg, depth);
    }

    fn command(&mut self, argv: &[String], seg: &Seg, depth: usize) {
        let Some((prog, rest)) = argv.split_first() else {
            return;
        };
        let prog = base(prog);
        let op = |n: usize| {
            let mut ops = rest.iter().filter(|w| !w.starts_with(['-', '+']));
            ops.nth(n).map(String::as_str).unwrap_or("")
        };
        let inner = match prog {
            "timeout" => Some(past(rest, &["-s", "-k", "--signal"], 1)),
            "nice" | "ionice" => Some(past(rest, &["-n", "-c"], 0)),
            "sudo" => Some(past(rest, &["-u", "-g"], 0)),
            "nohup" | "command" | "exec" | "setsid" | "stdbuf" => Some(past(rest, &[], 0)),
            "flock" => Some(past(rest, &["-w", "-E"], 1)),
            "env" => {
                let from = past(rest, &["-u"], 0);
                Some(from + rest[from..].iter().take_while(|w| w.contains('=')).count())
            }
            "npx" | "bunx" | "pnpx" => Some(past(rest, &["-p", "--package"], 0)),
            _ => None,
        };
        if let Some(from) = inner {
            if depth < MAX_DEPTH {
                self.command(&rest[from..], seg, depth + 1);
            }
            return;
        }
        let tests: Vec<String> = match prog {
            // These only look at the files they name.
            "grep" | "rg" | "cat" | "sed" | "head" | "tail" | "ls" | "git" | "cp" | "mv" | "rm"
            | "wc" | "diff" | "echo" | "pkill" | "pgrep" | "perl" | "awk" | "find" | "printf" => {
                Vec::new()
            }
            _ => rest.iter().filter_map(|w| test_name(w)).collect(),
        };
        if !tests.is_empty() {
            for t in tests {
                if !self.tests.contains(&t) {
                    self.tests.push(t);
                }
            }
            return;
        }
        match prog {
            "sleep" => self.sleeps = true,
            "grep" | "rg" if self.loops && self.until.is_none() => {
                let quiet = rest.iter().any(|w| {
                    w == "--quiet"
                        || (w.starts_with('-') && !w.starts_with("--") && w.contains('q'))
                });
                let what = op(0).trim_matches(['^', '$']);
                if quiet && !what.is_empty() && what.chars().count() <= 40 {
                    let file = Some(op(1)).filter(|f| !f.is_empty()).map(|f| {
                        // `t1/result` says more than `result`.
                        let mut last = f.rsplit('/').take(2).collect::<Vec<_>>();
                        last.reverse();
                        format!(" in {}", last.join("/"))
                    });
                    self.until = Some(format!("“{what}”{}", file.unwrap_or_default()));
                }
            }
            "bash" | "sh" | "zsh" | "dash" => {
                let inline = rest
                    .iter()
                    .position(|w| w.starts_with('-') && !w.starts_with("--") && w.ends_with('c'));
                if let Some(code) = inline.and_then(|i| rest.get(i + 1)) {
                    self.script(code, depth + 1);
                } else if op(0).is_empty() {
                    if let Some(code) = &seg.heredoc {
                        self.script(code, depth + 1);
                    }
                } else {
                    self.push(Kind::Script, format!("Run the script {}", base(op(0))));
                }
            }
            "npm" | "pnpm" | "yarn" | "bun" => match op(0) {
                "test" | "t" => self.push(Kind::Test, "Run the project’s tests"),
                "install" | "i" | "ci" | "add" => {
                    self.push(Kind::Install, "Install the project’s packages")
                }
                "run" | "run-script" => self.npm_script(op(1)),
                _ => {}
            },
            "vitest" | "jest" | "mocha" | "pytest" | "ctest" => {
                self.push(Kind::Test, format!("Run the {prog} tests"))
            }
            "playwright" if op(0) == "test" => self.push(Kind::Test, "Run the browser tests"),
            "go" if op(0) == "test" => self.push(Kind::Test, "Run the Go tests"),
            "go" if op(0) == "build" => self.push(Kind::Build, "Build the Go project"),
            "cargo" => match op(0) {
                "test" | "t" | "nextest" => self.push(Kind::Test, "Run the Rust tests"),
                "build" | "b" => self.push(Kind::Build, "Build the Rust project"),
                "check" | "c" | "clippy" => {
                    self.push(Kind::Check, "Check the Rust project for errors")
                }
                "tauri" => self.push(Kind::Build, "Build the desktop app"),
                _ => {}
            },
            "trunk" if op(0) == "build" => self.push(Kind::Build, "Build the web client"),
            "trunk" if op(0) == "serve" => self.push(Kind::Serve, "Run the dev server"),
            "tsc" => self.push(Kind::Check, "Check the types"),
            "eslint" | "oxlint" | "biome" => self.push(Kind::Check, "Lint the code"),
            "make" | "ninja" | "gradle" | "gradlew" => self.push(Kind::Build, "Build the project"),
            "docker" | "podman" if op(0) == "build" || (op(0) == "compose" && op(1) == "build") => {
                self.push(Kind::Build, "Build the container image")
            }
            "apt" | "apt-get" | "dnf" | "brew" | "pip" | "pip3" if op(0) == "install" => {
                self.push(Kind::Install, "Install packages")
            }
            "git" => match op(0) {
                "clone" => self.push(Kind::Transfer, "Clone a repository"),
                "push" => self.push(Kind::Transfer, "Push to the remote"),
                "fetch" | "pull" => self.push(Kind::Transfer, "Get the latest from the remote"),
                _ => {}
            },
            "rsync" | "scp" => self.push(Kind::Transfer, "Copy files to or from another machine"),
            "node" | "tsx" | "python" | "python3" | "deno" | "ruby" => {
                let inline = rest
                    .iter()
                    .any(|w| matches!(w.as_str(), "-c" | "-e" | "-p" | "--eval" | "-"));
                if inline || (op(0).is_empty() && seg.heredoc.is_some()) {
                    let lang = if prog.starts_with("python") {
                        "Python"
                    } else {
                        prog
                    };
                    self.push(Kind::Script, format!("Run a short {lang} script"));
                } else if let Some(file) = rest
                    .iter()
                    .find(|w| !w.starts_with('-') && base(w).contains('.'))
                {
                    self.push(Kind::Script, format!("Run the script {}", base(file)));
                }
            }
            _ => {}
        }
    }

    fn npm_script(&mut self, name: &str) {
        let first = name.split([':', '-']).next().unwrap_or("");
        match first {
            "test" | "e2e" => self.push(Kind::Test, "Run the project’s tests"),
            "build" => self.push(Kind::Build, "Build the project"),
            "typecheck" => self.push(Kind::Check, "Check the types"),
            "lint" => self.push(Kind::Check, "Lint the code"),
            "dev" | "start" | "serve" => self.push(Kind::Serve, "Run the dev server"),
            "" | "$" => {}
            _ => self.push(Kind::Script, format!("Run the project’s “{name}” script")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_what_takes_the_time() {
        for (cmd, want) in [
            ("for i in $(seq 100); do sleep 15; grep -q DONE /tmp/fb-suite/r-logic/result && break; done; cat /tmp/x", "Wait for “DONE” in r-logic/result"),
            ("for i in $(seq 58); do grep -q '^done' /tmp/result2.txt && break; sleep 10; done", "Wait for “done” in tmp/result2.txt"),
            ("while ! curl -sf localhost:80; do sleep 1; done", "Wait and check again"),
            ("bash /tmp/then2.sh; echo; cat /tmp/fb-suite/t1/result", "Run the script then2.sh"),
            ("sleep 2; flock -o /tmp/froggbox-tests.lock bash /tmp/golive/own.sh", "Run the script own.sh"),
            ("cd /tmp/x && timeout 400 bash -c 'node server/guests.test.mjs'", "Run the test guests"),
            ("A=1 node a/stay.test.mjs && node a/scale.test.mjs; node a/stay.test.mjs", "Run the tests stay, scale"),
            ("cd /srv/app; flock -o /tmp/l npm test 2>&1 | tail -5", "Run the project’s tests"),
            ("npm ci && npm run build:server && npm run typecheck", "Build the project"),
            ("env FOO=1 npx vitest run --bail=1", "Run the vitest tests"),
            ("cd apps && cargo +nightly test -p frogg-ui", "Run the Rust tests"),
            ("python3 - <<'E'\nprint('npm test')\nE", "Run a short Python script"),
            ("node /tmp/model-again.mjs", "Run the script model-again.mjs"),
        ] {
            assert_eq!(of(cmd).as_deref(), Some(want), "{cmd}");
        }
    }

    #[test]
    fn a_command_no_rule_fits_is_shown_itself() {
        for cmd in [
            "",
            "echo \"open",
            "frobnicate --all /srv/data",
            "$CMD --now",
            "timeout",
            "flock",
        ] {
            assert_eq!(of(cmd), None, "{cmd}");
        }
        // Reading about tests is not running them.
        let read = of("grep -n sleep server/stay.test.mjs").unwrap_or_default();
        assert!(!read.starts_with("Run"), "{read}");
        // Short ones are left alone in a list.
        assert_eq!(row("npm test"), None);
    }
}

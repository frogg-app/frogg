//! Terminal activity hooks (`terminal/agent-hooks/`): with `daemon.enableTerminalAgentHooks` on,
//! Claude Code, Codex and OpenCode started in a terminal tell the daemon when they work, wait and
//! stop. Their hooks call `frogg hooks <agent> <event>`, which does nothing outside a terminal of
//! this daemon.
//!
//! This edits files that belong to the user. It is off by default, touches only entries it wrote
//! itself, and leaves a file alone that it cannot make sense of. Nothing here finds the folders on
//! its own but [`Dirs::live`], which gives none in a test build.

use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::{json, Map, Value};

/// The agents' configuration folders.
#[derive(Clone, Debug)]
pub struct Dirs {
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub opencode: PathBuf,
}

impl Dirs {
    /// `resolveConfiguredDirectory`: each agent's own variable, else its place in `home`.
    pub fn resolve(home: &Path, var: impl Fn(&str) -> Option<String>) -> Self {
        let dir = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let xdg = dir("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
        Self {
            claude: dir("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
            codex: dir("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            opencode: dir("OPENCODE_CONFIG_DIR").unwrap_or_else(|| xdg.join("opencode")),
        }
    }

    /// The user's. None in a test build: tests must never write there.
    fn live() -> Option<Self> {
        if cfg!(test) {
            return None;
        }
        let home = PathBuf::from(crate::agents::user_home());
        // Without a home the folders would be relative to wherever the daemon runs.
        home.is_absolute()
            .then(|| Self::resolve(&home, |name| std::env::var(name).ok()))
    }
}

/// An agent whose hooks live in a JSON file: `hooks.<event>` holds groups, each with `hooks`.
struct Agent {
    id: &'static str,
    file: &'static str,
    events: &'static [&'static str],
    /// Adds the command in the form cmd.exe takes.
    windows: bool,
}

const CLAUDE: Agent = Agent {
    id: "claude",
    file: "settings.json",
    events: &[
        "UserPromptSubmit",
        "Stop",
        "StopFailure",
        "SessionEnd",
        "Notification",
    ],
    windows: false,
};
const CODEX: Agent = Agent {
    id: "codex",
    file: "hooks.json",
    events: &[
        "UserPromptSubmit",
        "PreToolUse",
        "PostToolUse",
        "PermissionRequest",
        "Stop",
    ],
    windows: true,
};

const OPENCODE_FILE: &str = "plugins/frogg-terminal-activity.js";
/// In every version of [`OPENCODE_PLUGIN`]: the file is ours to replace and remove.
const OPENCODE_MARK: &str = "FROGG_TERMINAL_ID";
const OPENCODE_PLUGIN: &str = r#"const STATUS_EVENTS = {
  busy: "session.status.busy",
  retry: "session.status.retry",
  idle: "session.status.idle",
};

function froggEventFor(event) {
  if (event?.type === "permission.asked") return "permission.asked";
  if (event?.type === "permission.replied") return "permission.replied";
  if (event?.type !== "session.status") return null;
  return STATUS_EVENTS[event?.properties?.status?.type] ?? null;
}

function runFroggHook(event) {
  if (!process.env.FROGG_TERMINAL_ID) return;
  try {
    const child = Bun.spawn([process.env.FROGG_HOOK_CLI || "frogg", "hooks", "opencode", event], {
      stdin: "ignore",
      stdout: "ignore",
      stderr: "ignore",
    });
    void child.exited.catch(() => {});
  } catch {}
}

export default async () => ({
  event: async ({ event }) => {
    const froggEvent = froggEventFor(event);
    if (froggEvent) runFroggHook(froggEvent);
  },
});
"#;

impl Agent {
    /// The group [`install`](Self::install) adds for `event`.
    fn entry(&self, event: &str) -> Value {
        let args = format!("hooks {} {event}", self.id);
        let mut hook = json!({
            "type": "command",
            "command": format!(
                "if [ -n \"$FROGG_TERMINAL_ID\" ]; then \"${{FROGG_HOOK_CLI:-frogg}}\" {args}; fi"
            ),
        });
        if self.windows {
            hook["commandWindows"] = json!(format!(
                "if defined FROGG_TERMINAL_ID (if defined FROGG_HOOK_CLI (\"%FROGG_HOOK_CLI%\" {args}) else (frogg {args})) else (exit /b 0)"
            ));
        }
        hook["timeout"] = json!(10);
        json!({ "matcher": "", "hooks": [hook] })
    }

    /// Whether a hook in the file is one this daemon wrote.
    fn is_ours(&self, hook: &Value) -> bool {
        let mark = format!("hooks {} ", self.id);
        ["command", "commandWindows", "command_windows"]
            .iter()
            .filter_map(|key| hook.get(*key)?.as_str())
            .any(|c| c.contains("FROGG_TERMINAL_ID") && c.contains(&mark))
    }

    /// Takes our hooks out of one event's groups; everything else stays as it is.
    fn remove(&self, groups: &mut Vec<Value>) {
        groups.retain_mut(|group| {
            let Some(hooks) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                return true;
            };
            let before = hooks.len();
            hooks.retain(|hook| !self.is_ours(hook));
            hooks.len() == before || !hooks.is_empty()
        });
    }

    fn install(&self, config: &mut Map<String, Value>) -> Result<()> {
        let hooks = object(config.entry("hooks").or_insert_with(|| json!({})))?;
        for event in self.events {
            let groups = array(hooks.entry(*event).or_insert_with(|| json!([])))?;
            let entry = self.entry(event);
            // Already there: its place among the user's hooks is theirs to choose.
            if groups.iter().filter(|g| **g == entry).count() == 1 {
                let mut others = groups.clone();
                others.retain(|g| *g != entry);
                let count = others.len();
                self.remove(&mut others);
                if others.len() == count {
                    continue;
                }
            }
            self.remove(groups);
            groups.push(entry);
        }
        Ok(())
    }

    fn uninstall(&self, config: &mut Map<String, Value>) -> Result<()> {
        let Some(hooks) = config.get_mut("hooks") else {
            return Ok(());
        };
        let hooks = object(hooks)?;
        let mut emptied = false;
        for event in self.events {
            let Some(groups) = hooks.get_mut(*event) else {
                continue;
            };
            let groups = array(groups)?;
            let before = groups.len();
            self.remove(groups);
            if groups.is_empty() && before > 0 {
                hooks.shift_remove(*event);
                emptied = true;
            }
        }
        if emptied && hooks.is_empty() {
            config.shift_remove("hooks");
        }
        Ok(())
    }

    /// Edits the file in `dir`. True when it changed.
    fn apply(&self, dir: &Path, on: bool) -> Result<bool> {
        edit(&dir.join(self.file), |text| {
            let Some(text) = text else {
                if !on {
                    return Ok(None);
                }
                let mut config = Map::new();
                self.install(&mut config)?;
                return pretty(&Value::Object(config), "  ").map(Some);
            };
            let before: Value = serde_json::from_str(text).map_err(Error::from)?;
            let mut after = before.clone();
            let config = object(&mut after)?;
            if on {
                self.install(config)?;
            } else {
                self.uninstall(config)?;
            }
            if after == before {
                return Ok(None);
            }
            pretty(&after, indent(text)).map(Some)
        })
    }
}

fn unexpected() -> Error {
    Error::new(ErrorKind::InvalidData, "it is not laid out as expected")
}

fn object(value: &mut Value) -> Result<&mut Map<String, Value>> {
    value.as_object_mut().ok_or_else(unexpected)
}

fn array(value: &mut Value) -> Result<&mut Vec<Value>> {
    value.as_array_mut().ok_or_else(unexpected)
}

/// The file's own indentation.
fn indent(text: &str) -> &str {
    let line = text.lines().skip(1).find(|l| !l.trim().is_empty());
    let blank = line.map_or("", |l| &l[..l.len() - l.trim_start().len()]);
    if blank.is_empty() {
        "  "
    } else {
        blank
    }
}

fn pretty(value: &Value, indent: &str) -> Result<String> {
    let mut out = Vec::new();
    let format = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    value.serialize(&mut serde_json::Serializer::with_formatter(
        &mut out, format,
    ))?;
    out.push(b'\n');
    String::from_utf8(out).map_err(|_| unexpected())
}

fn read(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Replaces the file at `path` with what `change` makes of it (None: nothing to do), keeping its
/// mode, and the link when it is one. True when it was written.
fn edit(path: &Path, change: impl Fn(Option<&str>) -> Result<Option<String>>) -> Result<bool> {
    // The agents write these files too: start over when one did meanwhile.
    for _ in 0..5 {
        let linked = std::fs::symlink_metadata(path).is_ok();
        // A link to a file that is gone is an error, not a missing file.
        let target = if linked {
            std::fs::canonicalize(path)?
        } else {
            path.to_path_buf()
        };
        let text = read(&target)?;
        let Some(next) = change(text.as_deref())? else {
            return Ok(false);
        };
        let dir = target.parent().ok_or_else(unexpected)?;
        std::fs::create_dir_all(dir)?;
        let name = format!(".frogg-hooks-{}.tmp", uuid::Uuid::new_v4().simple());
        let temp = dir.join(name);
        let written = write_new(&temp, &next, &target).and_then(|()| {
            if read(&target)? != text {
                return Ok(false);
            }
            std::fs::rename(&temp, &target).map(|()| true)
        });
        if !matches!(written, Ok(true)) {
            let _ = std::fs::remove_file(&temp);
        }
        if written? {
            return Ok(true);
        }
    }
    Err(Error::other("it keeps changing"))
}

/// `text` in a new file with the mode of `like`, private when there is no such file.
fn write_new(path: &Path, text: &str, like: &Path) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    if let Ok(meta) = std::fs::metadata(like) {
        file.set_permissions(meta.permissions())?;
    }
    file.write_all(text.as_bytes())?;
    file.sync_all()
}

fn opencode(dir: &Path, on: bool) -> Result<bool> {
    let path = dir.join(OPENCODE_FILE);
    let text = read(&path)?;
    if text.as_ref().is_some_and(|t| !t.contains(OPENCODE_MARK)) {
        return Err(Error::other("it is not the file this daemon wrote"));
    }
    if on {
        return edit(&path, |text| {
            Ok((text != Some(OPENCODE_PLUGIN)).then(|| OPENCODE_PLUGIN.to_string()))
        });
    }
    if text.is_some() {
        std::fs::remove_file(&path)?;
    }
    Ok(text.is_some())
}

/// Puts the hooks in, or takes them out again. An agent whose file cannot be edited is logged and
/// left as it is.
pub fn apply(dirs: &Dirs, on: bool) {
    let results = [
        (CLAUDE.id, CLAUDE.apply(&dirs.claude, on)),
        (CODEX.id, CODEX.apply(&dirs.codex, on)),
        ("opencode", opencode(&dirs.opencode, on)),
    ];
    for (agent, result) in results {
        match result {
            Ok(true) => tracing::info!(agent, on, "changed the terminal activity hooks"),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(agent, on, %error, "left the agent's hook configuration as it is")
            }
        }
    }
}

fn enabled(home: &Path) -> bool {
    crate::daemon_config_store::get(home)["enableTerminalAgentHooks"] == true
}

/// `applyTerminalAgentHookSetting`: installs at start when the setting is on, and follows it.
/// Off at start changes nothing: the hooks went when it was switched off.
pub fn start(home: PathBuf) {
    let Some(dirs) = Dirs::live() else {
        return;
    };
    let mut changes = crate::daemon_config_store::changes().subscribe();
    tokio::spawn(async move {
        use tokio::sync::broadcast::error::RecvError;
        let mut on = false;
        loop {
            let wanted = enabled(&home);
            if wanted != on {
                on = wanted;
                let dirs = dirs.clone();
                let _ = tokio::task::spawn_blocking(move || apply(&dirs, on)).await;
            }
            if let Err(RecvError::Closed) = changes.recv().await {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs() -> (PathBuf, Dirs) {
        let home = std::env::temp_dir().join(format!("frogg-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let dirs = Dirs::resolve(&home, |_| None);
        (home, dirs)
    }

    fn json_at(path: &Path) -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[test]
    fn folders_follow_the_agents_own_variables() {
        let home = Path::new("/h");
        let plain = Dirs::resolve(home, |_| None);
        assert_eq!(plain.claude, Path::new("/h/.claude"));
        assert_eq!(plain.codex, Path::new("/h/.codex"));
        assert_eq!(plain.opencode, Path::new("/h/.config/opencode"));
        let set = Dirs::resolve(home, |name| match name {
            "CODEX_HOME" => Some("/c".into()),
            "XDG_CONFIG_HOME" => Some("/x".into()),
            "CLAUDE_CONFIG_DIR" => Some(String::new()),
            _ => None,
        });
        assert_eq!(set.claude, Path::new("/h/.claude"));
        assert_eq!(set.codex, Path::new("/c"));
        assert_eq!(set.opencode, Path::new("/x/opencode"));
        assert!(Dirs::live().is_none(), "a test build has no live folders");
    }

    #[test]
    fn hooks_come_and_go_and_the_rest_of_the_file_stays() {
        let (home, dirs) = dirs();
        let file = dirs.claude.join("settings.json");
        std::fs::create_dir_all(&dirs.claude).unwrap();
        // The user's own settings, four spaces, odd entries and a hook that only looks like ours.
        let text = r#"{
    "zeta": [1, 2.5, null],
    "hooks": {
        "Stop": [
            "not a group",
            {
                "matcher": "x",
                "hooks": [
                    {
                        "type": "command",
                        "command": "~/hooks claude notify"
                    }
                ]
            }
        ],
        "PreToolUse": []
    },
    "alpha": {}
}
"#;
        std::fs::write(&file, text).unwrap();
        apply(&dirs, true);
        let on = json_at(&file);
        assert_eq!(on["zeta"], json!([1, 2.5, null]));
        let stop = on["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop.len(), 3);
        assert_eq!(stop[2], CLAUDE.entry("Stop"));
        for event in CLAUDE.events {
            assert!(on["hooks"][event].as_array().unwrap().len() == 1 || *event == "Stop");
        }
        let written = std::fs::read_to_string(&file).unwrap();
        assert!(written.starts_with("{\n    \"zeta\""), "{written}");
        // Again: nothing to do.
        assert!(!CLAUDE.apply(&dirs.claude, true).unwrap());
        assert!(CODEX.apply(&dirs.codex, true).is_ok_and(|changed| !changed));
        assert!(!opencode(&dirs.opencode, true).unwrap());
        // A hook of an older version is replaced, not doubled.
        let old = written.replace("${FROGG_HOOK_CLI:-frogg}", "frogg");
        std::fs::write(&file, old).unwrap();
        assert!(CLAUDE.apply(&dirs.claude, true).unwrap());
        assert_eq!(json_at(&file), on);

        apply(&dirs, false);
        let off = json_at(&file);
        assert_eq!(off, serde_json::from_str::<Value>(text).unwrap());
        assert_eq!(json_at(&dirs.codex.join("hooks.json")), json!({}));
        assert!(!dirs.opencode.join(OPENCODE_FILE).exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn files_that_make_no_sense_are_left_alone() {
        let (home, dirs) = dirs();
        let file = dirs.claude.join("settings.json");
        std::fs::create_dir_all(&dirs.claude).unwrap();
        for text in [
            "{ // comment\n}",
            "",
            "[]",
            r#"{"hooks":[]}"#,
            r#"{"hooks":{"Stop":{}}}"#,
        ] {
            std::fs::write(&file, text).unwrap();
            for on in [true, false] {
                let result = CLAUDE.apply(&dirs.claude, on);
                assert!(result.is_err(), "{text} {on}");
                assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
            }
        }
        let plugin = dirs.opencode.join(OPENCODE_FILE);
        std::fs::create_dir_all(plugin.parent().unwrap()).unwrap();
        std::fs::write(&plugin, "mine").unwrap();
        assert!(opencode(&dirs.opencode, true).is_err());
        assert!(opencode(&dirs.opencode, false).is_err());
        assert_eq!(std::fs::read_to_string(&plugin).unwrap(), "mine");
        // Switching off creates nothing.
        apply(&dirs, false);
        assert!(!dirs.codex.exists());
        let left = std::fs::read_dir(&dirs.claude).unwrap().count();
        assert_eq!(left, 1, "no temporary files");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn links_and_modes_are_kept() {
        use std::os::unix::fs::PermissionsExt;
        let (home, dirs) = dirs();
        let real = home.join("dotfiles/claude.json");
        for dir in [real.parent().unwrap(), &dirs.claude] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        let file = dirs.claude.join("settings.json");
        std::os::unix::fs::symlink(&real, &file).unwrap();
        assert!(CLAUDE.apply(&dirs.claude, true).unwrap());
        assert!(std::fs::symlink_metadata(&file).unwrap().is_symlink());
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&real), 0o640);
        assert!(json_at(&real)["hooks"]["Stop"].is_array());
        // A new file is private; a link to nothing is not turned into a file.
        assert!(CODEX.apply(&dirs.codex, true).unwrap());
        assert_eq!(mode(&dirs.codex.join("hooks.json")), 0o600);
        std::fs::remove_file(&real).unwrap();
        assert!(CLAUDE.apply(&dirs.claude, true).is_err());
        assert!(!real.exists());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn the_command_reports_from_a_terminal_only() {
        let (home, _) = dirs();
        let cli = home.join("my frogg");
        let out = home.join("out");
        let script = format!("#!/bin/sh\necho \"$@\" >> '{}'\n", out.display());
        std::fs::write(&cli, script).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o700);
        std::fs::set_permissions(&cli, mode).unwrap();
        for (agent, event) in [(&CLAUDE, "Stop"), (&CODEX, "PreToolUse")] {
            let entry = agent.entry(event);
            let command = entry["hooks"][0]["command"].as_str().unwrap();
            for terminal in [None, Some("t1")] {
                let mut run = crate::command::hidden_std("/bin/sh");
                run.args(["-c", command]).env("FROGG_HOOK_CLI", &cli);
                run.env_remove("FROGG_TERMINAL_ID");
                if let Some(id) = terminal {
                    run.env("FROGG_TERMINAL_ID", id);
                }
                assert!(run.status().unwrap().success());
            }
        }
        let said = std::fs::read_to_string(&out).unwrap();
        assert_eq!(said, "hooks claude Stop\nhooks codex PreToolUse\n");
        std::fs::remove_dir_all(home).unwrap();
    }
}

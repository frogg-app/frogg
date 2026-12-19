use super::*;
use std::path::PathBuf;

struct Dirs(PathBuf);

impl Dirs {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("frogg-aliases-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("frogg")).unwrap();
        std::fs::create_dir_all(root.join("home")).unwrap();
        Dirs(root)
    }
    fn home(&self) -> PathBuf {
        self.0.join("frogg")
    }
    fn bin(&self) -> PathBuf {
        self.0.join("home/.local/bin")
    }
    fn sync(&self, windows: bool, accounts: &[Account]) -> Vec<String> {
        self.sync_as(&self.home(), windows, accounts)
    }
    fn sync_as(&self, home: &Path, windows: bool, accounts: &[Account]) -> Vec<String> {
        let mut caps: Vec<Value> =
            serde_json::from_str(include_str!("provider_account_capabilities.json")).unwrap();
        for cap in &mut caps {
            cap["enabled"] = (cap["provider"] != "pi").into();
        }
        sync_for(windows, home, &self.0.join("home"), accounts, &caps)
    }
    fn names(&self) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(self.bin())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.bin().join(name)).unwrap()
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn account(provider: &str, name: &str, dir: Option<&str>) -> Account {
    Account {
        provider: provider.into(),
        name: name.into(),
        config_dir: dir.map(str::to_owned),
    }
}

// The same bytes are asserted in provider-account-aliases.test.ts.
#[test]
fn writes_one_command_per_named_account_and_provider() {
    let d = Dirs::new();
    let warnings = d.sync(
        false,
        &[
            account("claude", "Steve 2", Some("/h/.claude-it's")),
            account("codex", "steve", Some("/h/.codex-steve")),
            account("codex", "Main", None),
            account("gemini", "g", Some("/h/.gemini-g")),
            account("pi", "off", Some("/h/.pi-off")),
        ],
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(
        d.names(),
        ["claude-steve-2", "codex-main", "codex-steve", "gemini-g"]
    );
    let head = format!(
        "#!/bin/sh\n# Frogg account alias, managed by {}\n",
        d.home().display()
    );
    assert_eq!(
        d.read("claude-steve-2"),
        format!("{head}export CLAUDE_CONFIG_DIR='/h/.claude-it'\\''s'\nexec 'claude' \"$@\"\n")
    );
    assert_eq!(
        d.read("codex-steve"),
        format!("{head}export CODEX_HOME='/h/.codex-steve'\nexec 'codex' \"$@\"\n")
    );
    assert_eq!(
        d.read("codex-main"),
        format!("{head}unset CODEX_HOME\nexec 'codex' \"$@\"\n")
    );
    assert_eq!(
        d.read("gemini-g"),
        format!("{head}export HOME='/h/.gemini-g'\nexec 'npx' '-y' '@google/gemini-cli@0.52.0' \"$@\"\n")
    );
}

#[test]
fn writes_cmd_files_on_windows() {
    let d = Dirs::new();
    let warnings = d.sync(
        true,
        &[
            account("claude", "work", Some("C:\\u\\100%\\.claude-work")),
            account("codex", "Main", None),
            account("gemini", "g", Some("C:\\u\\.gemini-g")),
        ],
    );
    assert_eq!(
        warnings,
        ["No command was added for account \"g\": not supported on Windows."]
    );
    assert_eq!(d.names(), ["claude-work.cmd", "codex-main.cmd"]);
    let head = format!(
        "@echo off\r\nrem Frogg account alias, managed by {}\r\nsetlocal\r\n",
        d.home().display()
    );
    assert_eq!(
        d.read("claude-work.cmd"),
        format!("{head}set \"CLAUDE_CONFIG_DIR=C:\\u\\100%%\\.claude-work\"\r\nclaude %*\r\n")
    );
    assert_eq!(
        d.read("codex-main.cmd"),
        format!("{head}set \"CODEX_HOME=\"\r\ncodex %*\r\n")
    );
    assert!(d.sync(true, &[]).is_empty());
    assert!(d.names().is_empty());
}

#[test]
fn follows_renames_but_keeps_files_it_did_not_write() {
    let d = Dirs::new();
    std::fs::create_dir_all(d.bin()).unwrap();
    std::fs::write(d.bin().join("claude-mine"), "#!/bin/sh\necho mine\n").unwrap();
    let warnings = d.sync(
        false,
        &[
            account("claude", "old", Some("/a")),
            account("claude", "mine", Some("/b")),
        ],
    );
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("did not create it"), "{warnings:?}");
    d.sync(false, &[account("claude", "new", Some("/a"))]);
    assert_eq!(d.names(), ["claude-mine", "claude-new"]);
    assert_eq!(d.read("claude-mine"), "#!/bin/sh\necho mine\n");
}

#[test]
fn shares_the_folder_until_the_other_home_is_gone() {
    let d = Dirs::new();
    let other = d.0.join("other");
    std::fs::create_dir_all(&other).unwrap();
    d.sync_as(&other, false, &[account("claude", "a", Some("/a"))]);
    assert!(d
        .sync(false, &[account("claude", "a", Some("/a"))])
        .is_empty());
    let changed = [account("claude", "a", Some("/b"))];
    assert_eq!(d.sync(false, &changed).len(), 1);
    d.sync(false, &[]);
    assert_eq!(d.names(), ["claude-a"]);
    std::fs::remove_dir_all(&other).unwrap();
    assert!(d.sync(false, &changed).is_empty());
    assert!(d.read("claude-a").contains("CLAUDE_CONFIG_DIR='/b'"));
}

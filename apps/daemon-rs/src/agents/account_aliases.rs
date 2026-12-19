//! Port of `provider-accounts/provider-account-aliases.ts`: one command per named provider
//! account in `~/.local/bin` (`claude-work`), running that provider's CLI on that account.
//! Either daemon may own the files, so the scripts are byte-identical.

use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

/// Line 2 of every alias, after the comment marker and before the owning daemon home.
const OWNER_PREFIX: &str = "Frogg account alias, managed by ";

/// One account to expose. `config_dir` is None for the provider's own default directory.
pub struct Account {
    pub provider: String,
    pub name: String,
    pub config_dir: Option<String>,
}

/// Writes, updates and removes this daemon's aliases. Returns warnings; never fails.
pub fn sync(home: &Path, user_home: &Path, accounts: &[Account], caps: &[Value]) -> Vec<String> {
    sync_for(cfg!(windows), home, user_home, accounts, caps)
}

fn sync_for(
    windows: bool,
    home: &Path,
    user_home: &Path,
    accounts: &[Account],
    caps: &[Value],
) -> Vec<String> {
    if user_home.as_os_str().is_empty() {
        return Vec::new();
    }
    let bin = user_home.join(".local").join("bin");
    let owner = home.to_string_lossy();
    let mut warnings = Vec::new();
    let mut wanted = BTreeMap::new();
    for account in accounts {
        let Some(cap) = caps
            .iter()
            .find(|c| c["provider"] == account.provider.as_str() && c["enabled"] == true)
        else {
            continue;
        };
        if windows && cap["configDirMode"] == "home" {
            // These CLIs find their home through USERPROFILE there, so HOME would not move them.
            warnings.push(format!(
                "No command was added for account \"{}\": not supported on Windows.",
                account.name
            ));
            continue;
        }
        let suffix = suffix(&account.name);
        if suffix.is_empty() {
            warnings.push(format!(
                "No command was added for account \"{}\": its name has no letters.",
                account.name
            ));
            continue;
        }
        let ext = if windows { ".cmd" } else { "" };
        let alias = format!("{}-{suffix}{ext}", account.provider);
        if wanted.contains_key(&alias) {
            warnings.push(format!(
                "Accounts share the command \"{alias}\"; it runs the first one."
            ));
            continue;
        }
        let build = if windows { cmd_script } else { sh_script };
        wanted.insert(alias, build(&owner, cap, account.config_dir.as_deref()));
    }
    let result = remove_stale(&bin, &owner, &wanted).and_then(|()| {
        for (alias, script) in &wanted {
            warnings.extend(write_alias(&bin.join(alias), script, &owner)?);
        }
        Ok(())
    });
    if let Err(e) = result {
        warnings.push(format!(
            "Could not update account commands in {}: {e}",
            bin.display()
        ));
    }
    warnings
}

fn suffix(name: &str) -> String {
    name.to_lowercase()
        .split(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn launch_command(cap: &Value) -> Vec<&str> {
    let command = cap["loginCommand"]["command"].as_str().unwrap_or("");
    let mut launch = vec![command];
    // The arguments are the sign-in subcommand, except under npx, where they name the CLI.
    if command == "npx" {
        let args = cap["loginCommand"]["args"].as_array();
        launch.extend(args.into_iter().flatten().filter_map(Value::as_str));
    }
    launch
}

fn sh_script(owner: &str, cap: &Value, config_dir: Option<&str>) -> String {
    let launch: Vec<String> = launch_command(cap).into_iter().map(quote).collect();
    let env = cap["configDirEnv"].as_str().unwrap_or("");
    let setup = match config_dir {
        Some(dir) => format!("export {env}={}\n", quote(dir)),
        None if cap["configDirMode"] == "home" => String::new(),
        // The primary directory is the CLI's own default. Naming it explicitly would move
        // state such as ~/.claude.json, so the default account clears the variable instead.
        None => format!("unset {env}\n"),
    };
    format!(
        "#!/bin/sh\n# {OWNER_PREFIX}{owner}\n{setup}exec {} \"$@\"\n",
        launch.join(" ")
    )
}

fn cmd_script(owner: &str, cap: &Value, config_dir: Option<&str>) -> String {
    let env = cap["configDirEnv"].as_str().unwrap_or("");
    // `%` is the only character a quoted `set` still expands. An empty value unsets the variable.
    let value = config_dir.unwrap_or("").replace('%', "%%");
    // Without `call`, which would expand the arguments a second time.
    let launch = launch_command(cap).join(" ");
    format!(
        "@echo off\r\nrem {OWNER_PREFIX}{owner}\r\nsetlocal\r\nset \"{env}={value}\"\r\n{launch} %*\r\n"
    )
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// The text of a small regular file; aliases are never links or larger than this.
fn read_small(path: &Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() >= 16_384 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// The daemon home that wrote `text`, or None when Frogg did not.
fn owner_of(text: &str) -> Option<&str> {
    let line = text.lines().nth(1)?;
    line.strip_prefix("# ")
        .or_else(|| line.strip_prefix("rem "))?
        .strip_prefix(OWNER_PREFIX)
}

fn body(text: &str) -> Option<&str> {
    text.splitn(3, '\n').nth(2)
}

fn remove_stale(bin: &Path, owner: &str, wanted: &BTreeMap<String, String>) -> std::io::Result<()> {
    if !bin.exists() {
        return Ok(());
    }
    for entry in std::fs::read_dir(bin)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if wanted.contains_key(&name) || !name.contains('-') {
            continue;
        }
        let text = read_small(&entry.path());
        if text.as_deref().and_then(owner_of) == Some(owner) {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn write_alias(path: &Path, script: &str, owner: &str) -> std::io::Result<Option<String>> {
    if std::fs::symlink_metadata(path).is_ok() {
        let text = read_small(path).unwrap_or_default();
        let current = owner_of(&text);
        // Another daemon on this machine keeps its alias while its home exists.
        if current.map_or(true, |c| c != owner && Path::new(c).exists()) {
            let same = current.is_some() && body(&text) == body(script);
            return Ok((!same).then(|| {
                format!(
                    "Left {} alone: it already exists and this daemon did not create it.",
                    path.display()
                )
            }));
        }
        if text == script {
            return Ok(None);
        }
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temp = dir.join(format!(".{name}.{}.tmp", uuid::Uuid::new_v4()));
    let result = std::fs::write(&temp, script)
        .and_then(|()| make_executable(&temp))
        .and_then(|()| std::fs::rename(&temp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result.map(|()| None)
}

#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "account_aliases_tests.rs"]
mod tests;

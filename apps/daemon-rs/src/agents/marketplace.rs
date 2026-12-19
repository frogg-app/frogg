//! `project.marketplace.*`: Claude Code plugin marketplaces for one project, in Claude Code's own
//! files. Marketplaces come from each Claude account's `plugins/known_marketplaces.json` (user)
//! and the project's `.claude/settings.json` `extraKnownMarketplaces` (project). A plugin is
//! installed for the project when `enabledPlugins["name@marketplace"]` is true in that same
//! settings file; Claude Code fetches it the next time it starts in the project. Marketplaces a
//! user adds here are cloned to `$FROGG_HOME/marketplaces/<name>` so they can be browsed.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::provider_rpc::claude_account_dirs;
use crate::store::atomic::write_json_atomic;

pub const TYPES: &[&str] = &[
    "project.marketplace.list.request",
    "project.marketplace.add.request",
    "project.marketplace.set_installed.request",
];

pub fn claims(kind: &str) -> bool {
    TYPES.contains(&kind)
}

fn read(path: &Path) -> Map<String, Value> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn settings_file(cwd: &Path) -> PathBuf {
    cwd.join(".claude").join("settings.json")
}

fn write_settings(cwd: &Path, settings: Map<String, Value>) -> Result<(), String> {
    let file = settings_file(cwd);
    std::fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
    write_json_atomic(&file, &Value::Object(settings)).map_err(|e| e.to_string())
}

/// A marketplace `source` object as a short label: `owner/repo`, a URL or a path.
fn source_label(src: &Value) -> String {
    ["repo", "url", "path"]
        .iter()
        .find_map(|k| src.get(*k).and_then(Value::as_str))
        .unwrap_or("")
        .to_string()
}

struct Market {
    name: String,
    source: String,
    origin: &'static str,
    location: Option<PathBuf>,
}

fn cache_dir(home: &Path, name: &str) -> PathBuf {
    home.join("marketplaces").join(name)
}

fn markets(home: &Path, user_home: &Path, cwd: &Path) -> Vec<Market> {
    let mut out: Vec<Market> = Vec::new();
    for (_, _, dir) in claude_account_dirs(home, user_home) {
        for (name, raw) in read(&dir.join("plugins/known_marketplaces.json")) {
            if out.iter().any(|m| m.name == name) {
                continue;
            }
            out.push(Market {
                source: source_label(&raw["source"]),
                location: raw["installLocation"].as_str().map(PathBuf::from),
                origin: "user",
                name,
            });
        }
    }
    let extra = read(&settings_file(cwd))
        .get("extraKnownMarketplaces")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (name, raw) in extra {
        let src = &raw["source"];
        let location = match src["source"].as_str() {
            Some("directory") => src["path"].as_str().map(|p| cwd.join(p)),
            _ => Some(cache_dir(home, &name)),
        };
        match out.iter_mut().find(|m| m.name == name) {
            Some(m) => m.origin = "project",
            None => out.push(Market {
                source: source_label(src),
                origin: "project",
                location,
                name,
            }),
        }
    }
    out
}

fn manifest(location: &Path) -> Option<Map<String, Value>> {
    let m = read(&location.join(".claude-plugin/marketplace.json"));
    (!m.is_empty()).then_some(m)
}

/// `agent` or `skill` when a plugin ships only that, else `plugin`.
fn kind_of(entry: &Value, root: Option<&Path>) -> &'static str {
    let has = |k: &str| {
        entry.get(k).is_some_and(|v| !v.is_null()) || root.is_some_and(|r| r.join(k).is_dir())
    };
    let (agents, skills) = (has("agents"), has("skills"));
    let other = ["commands", "hooks", "mcpServers"].iter().any(|k| has(k));
    match (agents, skills, other) {
        (true, false, false) => "agent",
        (false, true, false) => "skill",
        _ => "plugin",
    }
}

fn list(home: &Path, user_home: &Path, cwd: &Path) -> Value {
    let enabled = read(&settings_file(cwd))
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut marketplaces = Vec::new();
    let mut plugins = Vec::new();
    for m in markets(home, user_home, cwd) {
        let man = m.location.as_deref().and_then(manifest);
        marketplaces.push(
            json!({ "name": m.name, "source": m.source, "origin": m.origin,
            "available": man.is_some() }),
        );
        let Some(man) = man else { continue };
        let base = m.location.clone().unwrap_or_default();
        for e in man
            .get("plugins")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(name) = e["name"].as_str() else {
                continue;
            };
            let root = e["source"]
                .as_str()
                .filter(|s| s.starts_with("./"))
                .map(|s| base.join(s))
                .filter(|r| r.starts_with(&base));
            let own = root
                .as_ref()
                .map(|r| read(&r.join(".claude-plugin/plugin.json")))
                .unwrap_or_default();
            let pick = |k: &str| {
                e.get(k)
                    .or_else(|| own.get(k))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
            };
            let id = format!("{name}@{}", m.name);
            plugins.push(json!({
                "id": id, "name": name, "marketplace": m.name,
                "description": pick("description"), "version": pick("version"),
                "kind": kind_of(e, root.as_deref()),
                "installed": enabled.get(&id) == Some(&Value::Bool(true)),
            }));
        }
    }
    json!({ "marketplaces": marketplaces, "plugins": plugins })
}

/// `owner/repo`, a git URL or a local path as (Claude Code `source` object, clone URL).
fn parse_source(cwd: &Path, raw: &str) -> Result<(Value, Option<String>), String> {
    let raw = raw.trim().trim_end_matches('/');
    if raw.is_empty() {
        return Err("Enter owner/repo, a git URL or a path".into());
    }
    if raw.starts_with("https://") || raw.starts_with("git@") || raw.ends_with(".git") {
        if let Some(repo) = raw
            .strip_prefix("https://github.com/")
            .map(|r| r.trim_end_matches(".git"))
        {
            return Ok((
                json!({ "source": "github", "repo": repo }),
                Some(raw.into()),
            ));
        }
        return Ok((json!({ "source": "git", "url": raw }), Some(raw.into())));
    }
    let local = cwd.join(raw);
    if raw.starts_with('.') || raw.starts_with('/') || local.is_dir() {
        return Ok((json!({ "source": "directory", "path": raw }), None));
    }
    let parts: Vec<&str> = raw.split('/').collect();
    if parts.len() == 2 && parts.iter().all(|p| !p.is_empty()) {
        let url = format!("https://github.com/{raw}.git");
        return Ok((json!({ "source": "github", "repo": raw }), Some(url)));
    }
    Err(format!("Not a marketplace source: {raw}"))
}

async fn add(home: &Path, cwd: &Path, raw: &str) -> Result<(), String> {
    let (source, url) = parse_source(cwd, raw)?;
    let location = match &url {
        Some(url) => {
            let staging = home
                .join("marketplaces")
                .join(format!(".add-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(staging.parent().unwrap()).map_err(|e| e.to_string())?;
            let out = tokio::process::Command::new("git")
                .args(["clone", "--depth", "1", "--quiet", url])
                .arg(&staging)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .await
                .map_err(|e| format!("git: {e}"))?;
            if !out.status.success() {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(format!(
                    "Couldn't clone {url}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            staging
        }
        None => cwd.join(raw.trim()),
    };
    let Some(man) = manifest(&location) else {
        if url.is_some() {
            let _ = std::fs::remove_dir_all(&location);
        }
        return Err("No .claude-plugin/marketplace.json in that source".into());
    };
    let name = man
        .get("name")
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty() && !n.contains(['/', '\\', '.']))
        .ok_or("The marketplace manifest has no valid name")?
        .to_string();
    if url.is_some() {
        let dest = cache_dir(home, &name);
        let _ = std::fs::remove_dir_all(&dest);
        std::fs::rename(&location, &dest).map_err(|e| e.to_string())?;
    }
    let mut settings = read(&settings_file(cwd));
    let mut extra = settings
        .get("extraKnownMarketplaces")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    extra.insert(name, json!({ "source": source }));
    settings.insert("extraKnownMarketplaces".into(), Value::Object(extra));
    write_settings(cwd, settings)
}

fn set_installed(cwd: &Path, id: &str, installed: bool) -> Result<(), String> {
    if !id.contains('@') {
        return Err(format!("Not a plugin id: {id}"));
    }
    let mut settings = read(&settings_file(cwd));
    let mut enabled = settings
        .get("enabledPlugins")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if installed {
        enabled.insert(id.into(), json!(true));
    } else {
        enabled.remove(id);
    }
    settings.insert("enabledPlugins".into(), Value::Object(enabled));
    write_settings(cwd, settings)
}

pub async fn handle(home: &Path, user_home: &Path, message: &Value) -> Value {
    let kind = message["type"].as_str().unwrap_or("");
    let request_id = message.get("requestId").cloned().unwrap_or(json!(""));
    let cwd = PathBuf::from(message["cwd"].as_str().unwrap_or(""));
    let result = if !cwd.is_absolute() || !cwd.is_dir() {
        Err("Project folder not found".to_string())
    } else {
        match kind {
            "project.marketplace.add.request" => {
                add(home, &cwd, message["source"].as_str().unwrap_or("")).await
            }
            "project.marketplace.set_installed.request" => set_installed(
                &cwd,
                message["pluginId"].as_str().unwrap_or(""),
                message["installed"].as_bool().unwrap_or(true),
            ),
            _ => Ok(()),
        }
    };
    let body = if cwd.is_dir() {
        list(home, user_home, &cwd)
    } else {
        json!({ "marketplaces": [], "plugins": [] })
    };
    json!({ "type": kind.replace(".request", ".response"), "payload": {
        "requestId": request_id,
        "marketplaces": body["marketplaces"], "plugins": body["plugins"],
        "error": result.err(),
    }})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, v: Value) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, v.to_string()).unwrap();
    }

    #[tokio::test]
    async fn lists_adds_a_local_marketplace_and_installs() {
        let root = std::env::temp_dir().join(format!("frogg-mkt-{}", uuid::Uuid::new_v4()));
        let (home, user, cwd) = (root.join("frogg"), root.join("user"), root.join("proj"));
        let official = root.join("official");
        write(
            &official.join(".claude-plugin/marketplace.json"),
            json!({ "name": "official", "plugins": [
                { "name": "code-review", "description": "Reviews", "version": "2.1", "agents": ["./a.md"] },
            ]}),
        );
        write(
            &user.join(".claude/plugins/known_marketplaces.json"),
            json!({ "official": { "source": { "source": "github", "repo": "o/official" },
                "installLocation": official } }),
        );
        let tools = cwd.join("tools");
        write(
            &tools.join(".claude-plugin/marketplace.json"),
            json!({ "name": "acme-tools", "plugins": [{ "name": "ops", "source": "./ops" }] }),
        );
        write(
            &tools.join("ops/.claude-plugin/plugin.json"),
            json!({ "version": "0.4" }),
        );
        std::fs::create_dir_all(tools.join("ops/skills")).unwrap();
        let call = |m: Value| {
            let (home, user) = (home.clone(), user.clone());
            async move { handle(&home, &user, &m).await }
        };
        let cwd_s = cwd.to_string_lossy().to_string();
        let r = call(
            json!({ "type": "project.marketplace.add.request", "requestId": "r",
            "cwd": cwd_s, "source": "./tools" }),
        )
        .await;
        assert_eq!(r["payload"]["error"], Value::Null, "{r}");
        let p = &r["payload"];
        assert_eq!(p["marketplaces"].as_array().unwrap().len(), 2);
        let ops = p["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "ops")
            .unwrap();
        assert_eq!(ops["kind"], "skill");
        assert_eq!(ops["version"], "0.4");
        let r = call(
            json!({ "type": "project.marketplace.set_installed.request", "requestId": "r",
            "cwd": cwd_s, "pluginId": "code-review@official", "installed": true }),
        )
        .await;
        let cr = &r["payload"]["plugins"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "code-review")
            .unwrap()
            .clone();
        assert_eq!(cr["installed"], true);
        assert_eq!(cr["kind"], "agent");
        let settings = read(&cwd.join(".claude/settings.json"));
        assert_eq!(settings["enabledPlugins"]["code-review@official"], true);
        assert_eq!(
            settings["extraKnownMarketplaces"]["acme-tools"]["source"]["source"],
            "directory"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn parses_sources() {
        let cwd = Path::new("/nonexistent");
        assert_eq!(
            parse_source(cwd, "acme/tools").unwrap().0["repo"],
            "acme/tools"
        );
        assert_eq!(
            parse_source(cwd, "https://github.com/acme/tools.git")
                .unwrap()
                .0["repo"],
            "acme/tools"
        );
        assert_eq!(
            parse_source(cwd, "https://git.example/x.git").unwrap().0["source"],
            "git"
        );
        assert!(parse_source(cwd, "nope").is_err());
    }
}

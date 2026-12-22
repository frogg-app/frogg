//! `provider.mcp.*`: the MCP servers ("connectors") attached to each Claude account. Claude Code
//! keeps user-scope servers under `mcpServers` in `<CLAUDE_CONFIG_DIR>/.claude.json`, or in
//! `~/.claude.json` for the default `~/.claude` folder; this reads and writes that file the way
//! `claude mcp add/remove --scope user` does. Other providers are not listed yet.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use super::provider_rpc::claude_account_dirs;
use crate::store::atomic::{to_json_pretty, write_private_atomic};

pub const TYPES: &[&str] = &[
    "provider.mcp.list.request",
    "provider.mcp.add.request",
    "provider.mcp.remove.request",
];

pub fn claims(kind: &str) -> bool {
    TYPES.contains(&kind)
}

/// The `.claude.json` Claude Code reads for a config folder.
pub fn config_file(user_home: &Path, dir: &Path) -> PathBuf {
    if dir == user_home.join(".claude") {
        user_home.join(".claude.json")
    } else {
        dir.join(".claude.json")
    }
}

/// The file's keys; none when it does not exist or is empty. Any other failure is an error, so
/// that a file which cannot be understood is never written over.
fn read_strict(path: &Path) -> Result<Map<String, Value>, String> {
    let fail = |why: String| format!("Could not read {}: {why}", path.display());
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(fail(e.to_string())),
    };
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match serde_json::from_str(&text) {
        Ok(Value::Object(root)) => Ok(root),
        Ok(_) => Err(fail("it is not a JSON object".into())),
        Err(e) => Err(fail(format!("it is not valid JSON ({e})"))),
    }
}

fn read(path: &Path) -> Map<String, Value> {
    read_strict(path).unwrap_or_default()
}

/// Where a write to `path` must land: the end of its symlinks, so that a link stays a link.
fn write_target(path: &Path) -> Result<PathBuf, String> {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::read_link(&target) {
            Ok(next) => target = target.parent().unwrap_or(Path::new(".")).join(next),
            Err(_) => return Ok(target),
        }
    }
    Err(format!("Too many symlinks at {}", path.display()))
}

/// OAuth tokens Claude Code stored for remote servers, keyed `name|hash`.
fn oauth_names(dir: &Path) -> Vec<String> {
    read(&dir.join(".credentials.json"))
        .get("mcpOAuth")
        .and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter(|(_, v)| v.get("accessToken").is_some_and(|t| t != ""))
                .filter_map(|(k, v)| {
                    v.get("serverName")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| k.split('|').next().map(str::to_owned))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn server_view(name: &str, raw: &Value, authed: &[String]) -> Value {
    let transport = raw["type"].as_str().unwrap_or(if raw.get("url").is_some() {
        "http"
    } else {
        "stdio"
    });
    let remote = transport != "stdio";
    let has_header = raw
        .get("headers")
        .and_then(Value::as_object)
        .is_some_and(|h| !h.is_empty());
    let status = if !remote {
        "configured"
    } else if has_header || authed.iter().any(|n| n == name) {
        "connected"
    } else {
        "needs_auth"
    };
    json!({
        "name": name, "transport": transport,
        "url": raw.get("url").and_then(Value::as_str),
        "command": raw.get("command").and_then(Value::as_str),
        "args": raw.get("args").cloned().filter(Value::is_array).unwrap_or(json!([])),
        "status": status,
    })
}

fn list(home: &Path, user_home: &Path) -> Vec<Value> {
    claude_account_dirs(home, user_home)
        .into_iter()
        .map(|(id, name, dir)| {
            let file = config_file(user_home, &dir);
            let authed = oauth_names(&dir);
            let mut servers: Vec<Value> = read(&file)
                .get("mcpServers")
                .and_then(Value::as_object)
                .map(|o| o.iter().map(|(n, v)| server_view(n, v, &authed)).collect())
                .unwrap_or_default();
            servers.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            json!({ "accountId": id, "provider": "claude", "name": name,
                "configFile": file, "servers": servers })
        })
        .collect()
}

/// The `mcpServers` entry Claude Code writes for `server`.
fn entry(server: &Value) -> Result<Value, String> {
    let kind = server["type"].as_str().unwrap_or("");
    let mut out = Map::new();
    out.insert("type".into(), json!(kind));
    match kind {
        "stdio" => {
            let cmd = server["command"].as_str().unwrap_or("").trim();
            if cmd.is_empty() {
                return Err("A command is required".into());
            }
            out.insert("command".into(), json!(cmd));
            out.insert(
                "args".into(),
                server.get("args").cloned().unwrap_or(json!([])),
            );
            out.insert(
                "env".into(),
                server.get("env").cloned().unwrap_or(json!({})),
            );
        }
        "http" | "sse" => {
            let url = server["url"].as_str().unwrap_or("").trim();
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return Err("A http(s) URL is required".into());
            }
            out.insert("url".into(), json!(url));
            if let Some(h) = server.get("headers").filter(|h| h.is_object()) {
                out.insert("headers".into(), h.clone());
            }
        }
        _ => return Err(format!("Unknown server type: {kind}")),
    }
    Ok(Value::Object(out))
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn mutate(
    home: &Path,
    user_home: &Path,
    account: &str,
    f: impl FnOnce(&mut Map<String, Value>) -> Result<(), String>,
) -> Result<(), String> {
    let dir = claude_account_dirs(home, user_home)
        .into_iter()
        .find(|a| a.0 == account)
        .map(|a| a.2)
        .ok_or_else(|| format!("Unknown account: {account}"))?;
    let file = config_file(user_home, &dir);
    let mut root = read_strict(&file)?;
    let mut servers = match root.get("mcpServers") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(servers)) => servers.clone(),
        Some(_) => return Err(format!("mcpServers in {} is not an object", file.display())),
    };
    f(&mut servers)?;
    root.insert("mcpServers".into(), Value::Object(servers));
    // It holds API keys (`env`, `headers`) and account details.
    let text = to_json_pretty(&Value::Object(root));
    write_private_atomic(&write_target(&file)?, text.as_bytes()).map_err(|e| e.to_string())
}

pub fn handle(home: &Path, user_home: &Path, message: &Value) -> Value {
    let kind = message["type"].as_str().unwrap_or("");
    let request_id = message.get("requestId").cloned().unwrap_or(json!(""));
    let account = message["accountId"].as_str().unwrap_or("");
    let name = message["name"].as_str().unwrap_or("").trim().to_string();
    let result = match kind {
        "provider.mcp.add.request" => {
            if !valid_name(&name) {
                Err("Name may use letters, digits, '-', '_' and '.'".to_string())
            } else {
                entry(&message["server"]).and_then(|e| {
                    mutate(home, user_home, account, |s| {
                        if s.contains_key(&name) {
                            return Err(format!("{name} already exists"));
                        }
                        s.insert(name.clone(), e);
                        Ok(())
                    })
                })
            }
        }
        "provider.mcp.remove.request" => mutate(home, user_home, account, |s| {
            s.remove(&name)
                .map(|_| ())
                .ok_or_else(|| format!("No server named {name}"))
        }),
        _ => Ok(()),
    };
    json!({ "type": kind.replace(".request", ".response"), "payload": {
        "requestId": request_id,
        "accounts": list(home, user_home),
        "error": result.err(),
    }})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_lists_and_removes_for_the_default_account() {
        let root = std::env::temp_dir().join(format!("frogg-mcp-{}", uuid::Uuid::new_v4()));
        let (home, user) = (root.join("frogg"), root.join("user"));
        std::fs::create_dir_all(user.join(".claude")).unwrap();
        let add = |name: &str, server: Value| {
            handle(
                &home,
                &user,
                &json!({ "type": "provider.mcp.add.request", "requestId": "r",
                "accountId": "default:claude", "name": name, "server": server }),
            )
        };
        let r = add(
            "gh",
            json!({ "type": "http", "url": "https://api.githubcopilot.com/mcp/" }),
        );
        assert_eq!(r["payload"]["error"], Value::Null, "{r}");
        let r = add(
            "fs",
            json!({ "type": "stdio", "command": "npx", "args": ["-y", "fs"] }),
        );
        let servers = &r["payload"]["accounts"][0]["servers"];
        assert_eq!(servers[0]["name"], "fs");
        assert_eq!(servers[0]["status"], "configured");
        assert_eq!(servers[1]["status"], "needs_auth");
        let stored = read(&user.join(".claude.json"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = std::fs::metadata(user.join(".claude.json")).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        }
        assert_eq!(stored["mcpServers"]["fs"]["command"], "npx");
        assert!(
            add("fs", json!({ "type": "stdio", "command": "x" }))["payload"]["error"].is_string()
        );
        let r = handle(
            &home,
            &user,
            &json!({ "type": "provider.mcp.remove.request",
            "requestId": "r", "accountId": "default:claude", "name": "fs" }),
        );
        assert_eq!(r["type"], "provider.mcp.remove.response");
        assert_eq!(
            r["payload"]["accounts"][0]["servers"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_file_it_cannot_read_is_left_alone() {
        let root = std::env::temp_dir().join(format!("frogg-mcp-{}", uuid::Uuid::new_v4()));
        let (home, user) = (root.join("frogg"), root.join("user"));
        std::fs::create_dir_all(user.join(".claude")).unwrap();
        let file = user.join(".claude.json");
        let send = |kind: &str| {
            handle(
                &home,
                &user,
                &json!({ "type": kind, "requestId": "r", "accountId": "default:claude",
                "name": "gh", "server": { "type": "http", "url": "https://example.test/" } }),
            )["payload"]["error"]
                .clone()
        };
        for bad in [
            &b"{\"oauthAccount\": {\"id\": 1}, "[..],
            b"[1]",
            b"{\"mcpServers\": [], \"keep\": 1}",
            b"{\"keep\": \"\xff\"}",
        ] {
            std::fs::write(&file, bad).unwrap();
            for kind in ["provider.mcp.add.request", "provider.mcp.remove.request"] {
                let error = send(kind);
                assert!(
                    error.as_str().is_some_and(|e| e.contains(".claude.json")),
                    "{error}"
                );
                assert_eq!(std::fs::read(&file).unwrap(), bad);
            }
        }
        std::fs::write(&file, r#"{"z":{"b":1},"a":[2]}"#).unwrap();
        assert_eq!(send("provider.mcp.add.request"), Value::Null);
        let stored = read(&file);
        assert_eq!((&stored["z"]["b"], &stored["a"][0]), (&json!(1), &json!(2)));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_file_stays_a_link() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let root = std::env::temp_dir().join(format!("frogg-mcp-{}", uuid::Uuid::new_v4()));
        let (home, user) = (root.join("frogg"), root.join("user"));
        std::fs::create_dir_all(user.join(".claude")).unwrap();
        std::fs::create_dir_all(user.join("dotfiles")).unwrap();
        let (link, target) = (user.join(".claude.json"), user.join("dotfiles/claude.json"));
        std::fs::write(&target, r#"{"keep":1}"#).unwrap();
        symlink("dotfiles/claude.json", &link).unwrap();
        let r = handle(
            &home,
            &user,
            &json!({ "type": "provider.mcp.add.request", "requestId": "r",
            "accountId": "default:claude", "name": "gh",
            "server": { "type": "http", "url": "https://example.test/" } }),
        );
        assert_eq!(r["payload"]["error"], Value::Null, "{r}");
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        let stored = read(&target);
        assert_eq!(stored["keep"], 1);
        assert!(stored["mcpServers"]["gh"].is_object());
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(root);
    }
}

//! `read_project_config_request` / `write_project_config_request` (`project-config-session.ts`,
//! `utils/frogg-config-file.ts`): edit a registered project's `frogg.json` with an optimistic
//! revision check, and report whether `worktree.setup` differs from the committed copy.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::registry::{self, Registry};

const FILE_NAME: &str = "frogg.json";

pub fn claims(message: &Value) -> bool {
    let is_str = |k: &str| message.get(k).is_some_and(Value::is_string);
    if registry::global().is_none() || !is_str("requestId") || !is_str("repoRoot") {
        return false;
    }
    match message.get("type").and_then(Value::as_str) {
        Some("read_project_config_request") => true,
        Some("write_project_config_request") => {
            message.get("config").is_some_and(Value::is_object)
                && message
                    .get("expectedRevision")
                    .is_some_and(|r| r.is_null() || r.is_object())
        }
        _ => false,
    }
}

fn canonical(root: &str) -> String {
    let resolved = crate::files::resolve(root);
    let real = crate::realpath::canonicalize(&resolved).unwrap_or(resolved);
    let mut s = real.to_string_lossy().into_owned();
    while s.len() > 1 && s.ends_with(std::path::MAIN_SEPARATOR) {
        s.pop();
    }
    s
}

/// `resolveKnownProjectRoot`: the canonical root of a live registered project.
fn known_root(registry: &Registry, requested: &str) -> Option<String> {
    let want = canonical(requested);
    registry
        .projects()
        .into_iter()
        .filter(|p| p.archived_at.is_none())
        .map(|p| canonical(&p.root_path))
        .find(|root| *root == want)
}

/// `statFroggConfigPath`.
pub(crate) fn revision(root: &Path) -> Option<Value> {
    let path = root.join(FILE_NAME);
    let meta = std::fs::metadata(&path).ok()?;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    let hash = std::fs::read(&path).map(|b| hex(&Sha256::digest(b))).ok()?;
    Some(json!({ "mtimeMs": mtime_ms, "size": meta.len(), "contentHash": hash }))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn revisions_equal(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a.filter(|v| !v.is_null()), b.filter(|v| !v.is_null())) {
        (None, None) => true,
        (Some(a), Some(b)) => match (a.get("contentHash"), b.get("contentHash")) {
            (Some(x), Some(y)) => x == y,
            _ => a.get("mtimeMs") == b.get("mtimeMs") && a.get("size") == b.get("size"),
        },
        _ => false,
    }
}

fn is_lifecycle(v: &Value) -> bool {
    v.is_string() || v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
}

fn object_or_missing(o: &Map<String, Value>, key: &str) -> bool {
    o.get(key).map_or(true, Value::is_object)
}

/// `FroggConfigRawSchema.parse`: shape checks on the known keys, everything else passed
/// through. `metadataGeneration` (and its entries) fall back to `{}` like zod's `.catch({})`.
pub(crate) fn parse(config: &Value) -> Option<Value> {
    let mut out = config.as_object()?.clone();
    if let Some(worktree) = out.get("worktree") {
        let w = worktree.as_object()?;
        for key in ["setup", "teardown"] {
            if w.get(key).is_some_and(|v| !is_lifecycle(v)) {
                return None;
            }
        }
        if w.get("baseBranch").is_some_and(|v| !v.is_string()) {
            return None;
        }
    }
    if let Some(scripts) = out.get("scripts") {
        if !scripts.as_object()?.values().all(Value::is_object) {
            return None;
        }
    }
    if let Some(ci) = out.get("ci") {
        let ci = ci.as_object()?;
        if ci.get("githubActions").is_some_and(|v| !v.is_boolean()) {
            return None;
        }
        if let Some(j) = ci.get("jenkins") {
            let j = j.as_object()?;
            if !j.get("url").is_some_and(Value::is_string)
                || !j.get("job").is_some_and(Value::is_string)
                || j.get("multibranch").is_some_and(|v| !v.is_boolean())
            {
                return None;
            }
        }
    }
    if let Some(streams) = out.get("streams") {
        let s = streams.as_object()?;
        for key in ["development", "stable", "next"] {
            if s.get(key).is_some_and(|v| !v.is_string()) {
                return None;
            }
        }
        if !object_or_missing(s, "upstream") {
            return None;
        }
    }
    if let Some(defaults) = out.get("agentDefaults") {
        for entry in defaults.as_object()?.values() {
            let e = entry.as_object()?;
            if e.get("args")
                .is_some_and(|a| !a.as_array().is_some_and(|a| a.iter().all(Value::is_string)))
                || !object_or_missing(e, "featureValues")
            {
                return None;
            }
        }
    }
    if let Some(meta) = out.get_mut("metadataGeneration") {
        match meta.as_object_mut() {
            Some(m) => {
                for key in ["title", "branchName", "commitMessage", "pullRequest"] {
                    if let Some(entry) = m.get_mut(key) {
                        let valid = entry
                            .as_object()
                            .is_some_and(|e| e.get("instructions").map_or(true, Value::is_string));
                        if !valid {
                            *entry = json!({});
                        }
                    }
                }
            }
            None => *meta = json!({}),
        }
    }
    Some(Value::Object(out))
}

/// `normalizeLifecycleCommands`: one command or a list of them, without the blank ones.
pub(super) fn lifecycle(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) if !s.trim().is_empty() => vec![s.clone()],
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = super::git_guard::read_command(root, args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `hasUncommittedWorktreeSetupChanges`; None when git cannot tell (no repo, no HEAD).
fn setup_changed(root: &Path, current: Option<&Value>) -> Option<bool> {
    let prefix = git(root, &["rev-parse", "--show-prefix"])?;
    let path = format!("{}{FILE_NAME}", prefix.trim());
    git(root, &["rev-parse", "--verify", "HEAD"])?;
    let tracked = git(root, &["ls-tree", "--name-only", "HEAD", "--", &path])?;
    let committed = if tracked.trim().is_empty() {
        None
    } else {
        let text = git(root, &["show", &format!("HEAD:{path}")])?;
        Some(parse(&serde_json::from_str(&text).ok()?)?)
    };
    let setup = |c: Option<&Value>| lifecycle(c.and_then(|c| c.pointer("/worktree/setup")));
    Some(setup(current) != setup(committed.as_ref()))
}

/// Answers a claimed request: the full `session` envelope. Blocking (file IO and git).
pub fn handle(message: &Value, registry: &Registry) -> Value {
    let kind = message["type"].as_str().unwrap_or_default();
    let response = kind.replace("_request", "_response");
    let request_id = message["requestId"].as_str().unwrap_or_default();
    let requested = message["repoRoot"].as_str().unwrap_or_default();
    let envelope = |payload: Value| json!({ "type": "session", "message": { "type": response, "payload": payload } });
    let fail = |root: &str, error: Value| {
        envelope(json!({ "requestId": request_id, "repoRoot": root, "ok": false, "error": error }))
    };
    let Some(root_str) = known_root(registry, requested) else {
        return fail(requested, json!({ "code": "project_not_found" }));
    };
    let root = PathBuf::from(&root_str);
    let path = root.join(FILE_NAME);
    let (config, revision) = if kind == "read_project_config_request" {
        match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Value::Null, Value::Null),
            Err(_) => return fail(&root_str, json!({ "code": "invalid_project_config" })),
            Ok(text) => match serde_json::from_str::<Value>(&text)
                .ok()
                .as_ref()
                .and_then(parse)
            {
                Some(config) => (config, revision(&root).unwrap_or(Value::Null)),
                None => return fail(&root_str, json!({ "code": "invalid_project_config" })),
            },
        }
    } else {
        let Some(config) = parse(&message["config"]) else {
            return fail(&root_str, json!({ "code": "invalid_project_config" }));
        };
        let temp = root.join(format!(
            ".{FILE_NAME}.{}.{}.tmp",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let text = format!(
            "{}\n",
            serde_json::to_string_pretty(&config).unwrap_or_default()
        );
        if std::fs::write(&temp, text).is_err() {
            let _ = std::fs::remove_file(&temp);
            return fail(&root_str, json!({ "code": "write_failed" }));
        }
        let current = revision(&root);
        if !revisions_equal(current.as_ref(), message.get("expectedRevision")) {
            let _ = std::fs::remove_file(&temp);
            return fail(
                &root_str,
                json!({ "code": "stale_project_config", "currentRevision": current }),
            );
        }
        if std::fs::rename(&temp, &path).is_err() {
            let _ = std::fs::remove_file(&temp);
            return fail(&root_str, json!({ "code": "write_failed" }));
        }
        match revision(&root) {
            Some(rev) => (config, rev),
            None => return fail(&root_str, json!({ "code": "write_failed" })),
        }
    };
    let mut payload = json!({ "requestId": request_id, "repoRoot": root_str, "ok": true,
        "config": config, "revision": revision });
    let current = (!config.is_null()).then_some(&config);
    if let Some(changed) = setup_changed(&root, current) {
        payload["hasUncommittedWorktreeSetupChanges"] = json!(changed);
    }
    envelope(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspaces::testutil::temp_dir;
    use std::process::Command;

    fn seed(home: &Path, root: &Path) -> Registry {
        let path = crate::store::Layout::new(home).projects_file();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            json!([{ "projectId": "p", "rootPath": root, "kind": "git", "displayName": "p",
                "createdAt": "c", "updatedAt": "u", "archivedAt": null }])
            .to_string(),
        )
        .unwrap();
        Registry::new(home, None)
    }

    fn payload(v: Value) -> Value {
        v["message"]["payload"].clone()
    }

    #[test]
    fn reads_writes_and_detects_stale_revisions() {
        let home = temp_dir();
        let root = temp_dir();
        let run = |args: &[&str]| {
            assert!(Command::new("git")
                .args(args)
                .current_dir(&root)
                .output()
                .unwrap()
                .status
                .success());
        };
        run(&["init", "-q"]);
        run(&[
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "i",
        ]);
        let registry = seed(&home, &root);
        let r = root.to_string_lossy().to_string();

        let read = payload(handle(
            &json!({ "type": "read_project_config_request", "requestId": "r", "repoRoot": r }),
            &registry,
        ));
        assert_eq!(read["ok"], true);
        assert_eq!(read["config"], Value::Null);
        assert_eq!(read["revision"], Value::Null);
        assert_eq!(read["hasUncommittedWorktreeSetupChanges"], false);

        let config = json!({ "worktree": { "setup": "npm ci" }, "extra": 1, "metadataGeneration": { "title": 5 } });
        let write = |config: &Value, expected: &Value| {
            payload(handle(
                &json!({ "type": "write_project_config_request",
            "requestId": "w", "repoRoot": r, "config": config, "expectedRevision": expected }),
                &registry,
            ))
        };
        let written = write(&config, &Value::Null);
        assert_eq!(written["ok"], true, "{written}");
        assert_eq!(written["config"]["extra"], 1);
        assert_eq!(written["config"]["metadataGeneration"]["title"], json!({}));
        assert_eq!(written["hasUncommittedWorktreeSetupChanges"], true);
        assert_eq!(
            written["revision"]["contentHash"].as_str().unwrap().len(),
            64
        );

        let stale = write(&config, &Value::Null);
        assert_eq!(stale["error"]["code"], "stale_project_config");
        assert_eq!(stale["error"]["currentRevision"], written["revision"]);
        let again = write(&json!({}), &written["revision"]);
        assert_eq!(again["ok"], true);

        let bad = write(&json!({ "worktree": { "setup": 3 } }), &again["revision"]);
        assert_eq!(bad["error"]["code"], "invalid_project_config");
        let unknown = payload(handle(
            &json!({ "type": "read_project_config_request", "requestId": "r", "repoRoot": "/nowhere" }),
            &registry,
        ));
        assert_eq!(unknown["error"], json!({ "code": "project_not_found" }));
        assert_eq!(unknown["repoRoot"], "/nowhere");
    }
}

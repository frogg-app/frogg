//! Parity with the TS session: `tests/fixtures/files/expected.json` is what
//! `WorkspaceFilesSession.handleFileExplorerRequest` emitted for each case in
//! `spec.json` (regenerate with `scripts/generate-file-explorer-goldens.mts`).

use super::*;
use std::time::{Duration, UNIX_EPOCH};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/files")
}

fn set_mtime(path: &Path, ms: u64) {
    let file = std::fs::File::open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_millis(ms))
        .unwrap();
}

/// Builds the spec tree the way the generator does; returns its root.
fn build_tree(spec: &Value) -> PathBuf {
    let t = std::env::temp_dir().join(format!("frogg-files-{}", uuid::Uuid::new_v4()));
    let at = |p: &Value| t.join(p.as_str().unwrap());
    for dir in spec["dirs"].as_array().unwrap() {
        std::fs::create_dir_all(at(&dir["path"])).unwrap();
    }
    for file in spec["files"].as_array().unwrap() {
        let path = at(&file["path"]);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let bytes = match file.get("base64") {
            Some(b) => decode_base64(b.as_str().unwrap()),
            None => file["text"].as_str().unwrap().as_bytes().to_vec(),
        };
        std::fs::write(&path, bytes).unwrap();
        set_mtime(&path, file["mtime"].as_u64().unwrap());
    }
    for link in spec["symlinks"].as_array().unwrap() {
        std::os::unix::fs::symlink(link["target"].as_str().unwrap(), at(&link["path"])).unwrap();
    }
    for dir in spec["dirs"].as_array().unwrap().iter().rev() {
        set_mtime(&at(&dir["path"]), dir["mtime"].as_u64().unwrap());
    }
    let workspaces: Vec<Value> = spec["workspaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            json!({
                "workspaceId": w["cwd"], "projectId": "p", "cwd": at(&w["cwd"]).to_string_lossy(),
                "kind": "directory", "displayName": "w", "createdAt": "c", "updatedAt": "u",
                "archivedAt": if w["archived"].as_bool().unwrap() { json!("2026-01-01") } else { Value::Null },
            })
        })
        .collect();
    // The registry lives under the guarded home, written after the mtimes so
    // `home`'s own mtime does not matter to any case.
    let registry = t.join("home/projects/workspaces.json");
    std::fs::create_dir_all(registry.parent().unwrap()).unwrap();
    std::fs::write(registry, serde_json::to_string(&workspaces).unwrap()).unwrap();
    t
}

fn decode_base64(s: &str) -> Vec<u8> {
    let val = |c: u8| -> u32 {
        match c {
            b'A'..=b'Z' => u32::from(c - b'A'),
            b'a'..=b'z' => u32::from(c - b'a') + 26,
            b'0'..=b'9' => u32::from(c - b'0') + 52,
            b'+' => 62,
            _ => 63,
        }
    };
    let clean: Vec<u8> = s.bytes().filter(|&b| b != b'=').collect();
    let mut out = Vec::new();
    for chunk in clean.chunks(4) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &c)| n | (val(c) << (18 - 6 * i)));
        for i in 0..chunk.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    out
}

/// `<T>` for the temp root, and dev/inode out of revisions, as the generator does.
fn normalize(value: &Value, t: &Path) -> Value {
    let text = value
        .to_string()
        .replace(&t.to_string_lossy().into_owned(), "<T>");
    let mut v: Value = serde_json::from_str(&text).unwrap();
    fn walk(v: &mut Value) {
        match v {
            Value::Object(map) => {
                if let Some(Value::String(rev)) = map.get_mut("revision") {
                    let parts: Vec<&str> = rev.split(':').collect();
                    if parts.len() == 4 {
                        *rev = format!("<DEV>:<INO>:{}:{}", parts[2], parts[3]);
                    }
                }
                map.values_mut().for_each(walk);
            }
            Value::Array(items) => items.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut v);
    v
}

#[tokio::test]
async fn matches_the_ts_session_goldens() {
    let spec: Value =
        serde_json::from_str(&std::fs::read_to_string(fixtures().join("spec.json")).unwrap())
            .unwrap();
    let expected: Value =
        serde_json::from_str(&std::fs::read_to_string(fixtures().join("expected.json")).unwrap())
            .unwrap();
    let t = build_tree(&spec);
    let ctx = FilesCtx::for_test(&t.join("home"));
    let mut failures = Vec::new();
    for case in spec["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let raw_cwd = case["cwd"].as_str().unwrap();
        let trimmed = raw_cwd.trim();
        let cwd = if trimmed.is_empty() {
            raw_cwd.to_string()
        } else {
            raw_cwd.replace(trimmed, &t.join(trimmed).to_string_lossy())
        };
        let mut request = json!({ "type": "file_explorer_request", "cwd": cwd, "mode": case["mode"], "requestId": name });
        if let Some(path) = case.get("path").and_then(Value::as_str) {
            request["path"] = json!(path.replace("<T>", &t.to_string_lossy()));
        }
        if case.get("probe").is_some() {
            request["probe"] = json!(true);
        }
        if let Some(max) = case.get("maxBytes") {
            request["maxBytes"] = max.clone();
        }
        assert!(claims(&request), "{name} should be claimed");
        let role = match case["role"].as_str().unwrap() {
            "viewer" => Role::Viewer,
            "operator" => Role::Operator,
            _ => Role::Owner,
        };
        let got = normalize(&handle(&request, role, &ctx).await["message"], &t);
        if got != expected[name] {
            failures.push(format!(
                "{name}:\n  got      {got}\n  expected {}",
                expected[name]
            ));
        }
    }
    std::fs::remove_dir_all(&t).unwrap();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn binary_streaming_and_malformed_requests_stay_with_node() {
    let base =
        json!({ "type": "file_explorer_request", "cwd": "/x", "mode": "list", "requestId": "r" });
    assert!(claims(&base));
    for (key, value) in [
        ("acceptBinary", json!(true)),
        ("mode", json!("zip")),
        ("maxBytes", json!(0)),
        ("probe", json!("yes")),
        ("cwd", json!(1)),
    ] {
        let mut m = base.clone();
        m[key] = value;
        assert!(!claims(&m), "{key}");
    }
    let mut m = base.clone();
    m["acceptBinary"] = json!(false);
    assert!(claims(&m));
}

#[test]
fn helpers_match_node() {
    assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(iso_from_ms(1_767_225_604_500), "2026-01-01T00:00:04.500Z");
    assert_eq!(iso_from_ms(951_782_400_000), "2000-02-29T00:00:00.000Z");
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    assert_eq!(extname(Path::new("/a/.bashrc")), "");
    assert_eq!(extname(Path::new("/a/b.tar.gz")), ".gz");
    assert_eq!(extname(Path::new("/a/b.")), ".");
    assert_eq!(relative(Path::new("/a/b"), Path::new("/a/c/d")), "../c/d");
    assert_eq!(relative(Path::new("/a"), Path::new("/a")), "");
    // A child named "..x" is inside the root, but TS's startsWith("..") rejects it too.
    assert!(assert_within(Path::new("/a"), Path::new("/a/..x")).is_err());
    assert!(is_prompt_image_name("0123456789abcdef0123456789abcdef.png"));
    assert!(!is_prompt_image_name(
        "0123456789ABCDEF0123456789abcdef.png"
    ));
    assert!(!is_prompt_image_name(
        "0123456789abcdef0123456789abcdef.tar.gz"
    ));
}

fn temp() -> PathBuf {
    let t = std::env::temp_dir().join(format!("frogg-files-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&t).unwrap();
    t
}

async fn run(ctx: &FilesCtx, cwd: &Path, path: &str, mode: &str, extra: Value) -> Value {
    let mut request = json!({ "type": "file_explorer_request", "cwd": cwd.to_string_lossy(),
        "path": path, "mode": mode, "requestId": "r" });
    for (k, v) in extra.as_object().unwrap() {
        request[k] = v.clone();
    }
    handle(&request, Role::Owner, ctx).await["message"]["payload"].clone()
}

#[test]
fn tilde_paths_expand_against_the_user_home() {
    let home = user_home();
    assert_eq!(expand_user_path("~"), resolve(&home));
    assert_eq!(
        expand_user_path(" ~/a/../b "),
        resolve(&format!("{home}/b"))
    );
    assert_eq!(
        resolve_from_base(Path::new("/ws"), "~/x"),
        resolve(&format!("{home}/x"))
    );
    assert_eq!(
        resolve_from_base(Path::new("/ws"), "~x"),
        PathBuf::from("/ws/~x")
    );
}

/// service.probe.test.ts: probing a real repo reports the branch and changed count.
#[tokio::test]
async fn probe_reports_branch_and_changes_of_real_repos() {
    let t = temp();
    let ws = t.join("ws");
    let repo = ws.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str], dir: &Path| {
        assert!(std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success());
    };
    git(&["init", "-q", "-b", "trunk"], &repo);
    std::fs::write(repo.join("one.txt"), "1").unwrap();
    std::fs::write(repo.join("two.txt"), "2").unwrap();
    // A linked worktree's `.git` is a file naming the real git dir.
    let linked = ws.join("linked");
    std::fs::create_dir_all(t.join("gitdir")).unwrap();
    std::fs::write(t.join("gitdir/HEAD"), "ref: refs/heads/topic\n").unwrap();
    std::fs::create_dir_all(&linked).unwrap();
    std::fs::write(
        linked.join(".git"),
        format!("gitdir: {}\n", t.join("gitdir").display()),
    )
    .unwrap();
    std::fs::create_dir_all(ws.join("plain")).unwrap();

    let ctx = FilesCtx::for_test(&t.join("home"));
    let plain = run(&ctx, &ws, ".", "list", json!({})).await;
    assert!(plain["directory"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .all(|e| e.get("childCount").is_none()));

    let payload = run(&ctx, &ws, ".", "list", json!({ "probe": true })).await;
    let entries = payload["directory"]["entries"].as_array().unwrap();
    let find = |name: &str| entries.iter().find(|e| e["name"] == name).unwrap().clone();
    assert_eq!(
        find("repo")["git"],
        json!({ "branch": "trunk", "changed": 2 })
    );
    assert_eq!(find("repo")["childCount"], 3);
    assert_eq!(find("linked")["git"]["branch"], "topic");
    assert!(find("plain").get("git").is_none());
    assert_eq!(find("plain")["childCount"], 0);
    std::fs::remove_dir_all(t).unwrap();
}

/// service.listing.test.ts: an unreadable listed folder fails with "Permission denied".
#[tokio::test]
async fn an_unreadable_folder_reports_permission_denied() {
    if unsafe { libc::geteuid() } == 0 {
        return; // root reads everything
    }
    let t = temp();
    let locked = t.join("ws/locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(t.join("ws/ok.txt"), "ok").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let ctx = FilesCtx::for_test(&t.join("home"));
    let denied = run(&ctx, &t.join("ws"), "locked", "list", json!({})).await;
    // The listing of the parent still works and shows the entry.
    let parent = run(&ctx, &t.join("ws"), ".", "list", json!({})).await;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        denied["error"],
        format!("Permission denied: {}", locked.display())
    );
    assert_eq!(parent["directory"]["entries"].as_array().unwrap().len(), 2);
    std::fs::remove_dir_all(t).unwrap();
}

/// A configured `worktrees.root` inside the home is carved out of the guard.
#[tokio::test]
async fn a_configured_worktrees_root_is_readable() {
    let t = temp();
    std::fs::create_dir_all(t.join("home/trees/wt")).unwrap();
    std::fs::create_dir_all(t.join("home/worktrees/old")).unwrap();
    std::fs::write(
        t.join("home/config.json"),
        r#"{"worktrees":{"root":"trees"}}"#,
    )
    .unwrap();
    let ctx = FilesCtx::for_test(&t.join("home"));
    assert_eq!(
        run(&ctx, &t.join("home/trees/wt"), ".", "list", json!({})).await["error"],
        Value::Null
    );
    assert_eq!(
        run(&ctx, &t.join("home/worktrees/old"), ".", "list", json!({})).await["error"],
        DAEMON_HOME_DENIED
    );
    std::fs::remove_dir_all(t).unwrap();
}

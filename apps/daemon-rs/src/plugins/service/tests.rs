use super::*;
use crate::plugins::host::HostLaunch;

fn temp() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("frogg-psvc-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, src: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, src).unwrap();
}

/// Installs `id` 1.0.0 under `home` with the given daemon entry source.
fn install(home: &Path, id: &str, tier: &str, entry: &str, extra: Value) {
    let root = home.join("plugins").join(id).join("1.0.0");
    let mut manifest = json!({
        "id": id, "name": id, "version": "1.0.0", "apiVersion": 2, "scope": "daemon",
        "capabilities": ["rpc", "ui.contribute", "settings.store"],
        "entry": { "daemon": "daemon.js" },
        "contributes": {
            "settings": [ { "key": "token", "type": "secret", "label": "T" },
                          { "key": "n", "type": "number", "label": "N" } ],
            "commands": [ { "id": "c", "title": "C" } ],
        },
    });
    if let (Some(m), Some(x)) = (manifest.as_object_mut(), extra.as_object()) {
        for (k, v) in x {
            m.insert(k.clone(), v.clone());
        }
    }
    write(&root.join(MANIFEST_FILENAME), &manifest.to_string());
    write(&root.join("daemon.js"), entry);
    let file = home.join("plugins").join("state.json");
    let mut state: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(json!({ "version": 1, "installed": {} }));
    state["installed"][id] = json!({
        "id": id, "version": "1.0.0", "tier": tier, "repoUrl": "https://r.test/index.json",
        "grantedCapabilities": ["rpc", "ui.contribute", "settings.store"], "enabled": true,
        "installedAt": "2026-01-01T00:00:00.000Z",
    });
    write(&file, &state.to_string());
}

const ECHO: &str = r#"
export function activate(ctx) {
  ctx.log.info("up");
  ctx.ui.setBadge("c", "2");
  ctx.rpc.handle("echo", async (p, c) => ({ p, client: c.clientId ?? null }));
  ctx.rpc.handle("get", async () => (await ctx.settings.get("n")) ?? null);
}
"#;

fn req(kind: &str, extra: Value) -> Value {
    let mut m = json!({ "type": kind, "requestId": "r" });
    for (k, v) in extra.as_object().unwrap() {
        m[k] = v.clone();
    }
    m
}

async fn one(svc: &Arc<PluginService>, kind: &str, extra: Value) -> Value {
    let out = svc.session("c1", &req(kind, extra)).await;
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(
        out[0]["type"],
        kind.replace(".request", ".response"),
        "{out:?}"
    );
    out[0]["payload"].clone()
}

#[test]
fn globs_and_versions() {
    assert!(glob_match("frogg.discord", "frogg.*"));
    assert!(glob_match("a.b.c", "a.*.c"));
    assert!(!glob_match("a.b", "a.*.c"));
    assert!(glob_match("x", "x"));
    let p = Policy::from_value(&json!({ "deny": ["bad.*"], "allow": ["good.*", "bad.x"] }));
    assert!(p.allows("good.one") && !p.allows("bad.x") && !p.allows("other.y"));
}

#[tokio::test]
async fn runs_installed_plugins_natively() {
    let home = temp();
    install(&home, "t.echo", "official", ECHO, json!({}));
    install(
        &home,
        "t.feature",
        "brand",
        "export function activate() {}",
        json!({ "contributes": { "features": ["companion"] } }),
    );
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    svc.boot().await;

    let list = one(&svc, "plugins.list.request", json!({})).await;
    assert_eq!(list["error"], Value::Null);
    let plugins = list["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 2);
    assert_eq!(plugins[0]["id"], "t.echo");
    assert_eq!(plugins[0]["status"], "active", "{list}");
    assert_eq!(plugins[0]["source"], "official");
    assert_eq!(list["policy"]["developerModeEnabled"], true);
    assert_eq!(list["policy"]["apiVersions"], json!([1, 2]));
    assert!(svc.is_feature_unlocked("companion").await);

    let r = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": "t.echo", "method": "echo", "params": { "a": 1 } }),
    )
    .await;
    assert_eq!(r["result"], json!({ "p": { "a": 1 }, "client": "c1" }));

    let r = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": "t.echo", "method": "nope", "params": {} }),
    )
    .await;
    assert!(r["error"]["code"].is_string(), "{r}");

    // Settings: validated, secrets blanked, the plugin sees them.
    let r = one(
        &svc,
        "plugins.settings.set.request",
        json!({ "id": "t.echo", "values": { "n": "x" } }),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_request");
    let r = one(
        &svc,
        "plugins.settings.set.request",
        json!({ "id": "t.echo", "values": { "n": 4, "token": "s3cret" } }),
    )
    .await;
    assert_eq!(r["success"], true, "{r}");
    let r = one(
        &svc,
        "plugins.settings.get.request",
        json!({ "id": "t.echo" }),
    )
    .await;
    assert_eq!(r["values"], json!({ "n": 4, "token": "" }));
    let r = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": "t.echo", "method": "get", "params": {} }),
    )
    .await;
    assert_eq!(r["result"], 4);

    let c = one(&svc, "plugins.get_contributions.request", json!({})).await;
    let echo = c["contributions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["pluginId"] == "t.echo")
        .cloned()
        .unwrap();
    assert_eq!(echo["commands"][0]["id"], "c");
    assert_eq!(echo["badges"], json!({ "c": "2" }));

    let logs = one(&svc, "plugins.get_logs.request", json!({ "id": "t.echo" })).await;
    let messages: Vec<&str> = logs["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["message"].as_str().unwrap())
        .collect();
    assert!(
        messages.contains(&"up") && messages.contains(&"started v1.0.0"),
        "{messages:?}"
    );

    // Disable stops it and persists; enable brings it back.
    let r = one(
        &svc,
        "plugins.set_enabled.request",
        json!({ "id": "t.feature", "enabled": false }),
    )
    .await;
    assert_eq!(r["plugin"]["status"], "disabled");
    assert!(!svc.is_feature_unlocked("companion").await);
    let st: Value =
        serde_json::from_str(&std::fs::read_to_string(home.join("plugins/state.json")).unwrap())
            .unwrap();
    assert_eq!(st["installed"]["t.feature"]["enabled"], false);
    let r = one(
        &svc,
        "plugins.set_enabled.request",
        json!({ "id": "t.feature", "enabled": true }),
    )
    .await;
    assert_eq!(r["plugin"]["status"], "active");

    let r = one(
        &svc,
        "plugins.set_remote_control.request",
        json!({ "id": "t.echo", "enabled": true }),
    )
    .await;
    assert_eq!(r["plugin"]["remoteControl"], true);
    let r = one(
        &svc,
        "plugins.policy.set.request",
        json!({ "allowRemoteControl": false, "autoUpdate": "off" }),
    )
    .await;
    assert_eq!(r["policy"]["allowRemoteControl"], false);
    assert_eq!(r["policy"]["autoUpdate"], "off");
    let r = one(
        &svc,
        "plugins.policy.set.request",
        json!({ "autoUpdate": "sometimes" }),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_request");

    let r = one(&svc, "plugins.get_logs.request", json!({ "id": "nope" })).await;
    assert_eq!(r["error"]["code"], "not_found");
    // Repos and dev links are answered here, without a Node host.
    let r = one(
        &svc,
        "plugins.dev.link.request",
        json!({ "path": "/nonexistent-x" }),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_request");
    assert_eq!(r["plugin"], Value::Null);
    let r = one(&svc, "plugins.repos.list.request", json!({})).await;
    assert_eq!(r["repos"][0]["tier"], "official");

    svc.stop().await;
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn disabled_build_and_unreadable_plugins() {
    let home = temp();
    install(&home, "t.echo", "user", ECHO, json!({ "apiVersion": 9 }));
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0");
    svc.boot().await;
    let list = one(&svc, "plugins.list.request", json!({})).await;
    assert_eq!(list["plugins"][0]["status"], "incompatible");
    assert_eq!(list["policy"]["developerModeEnabled"], false);

    let off = PluginService::with(
        &home,
        None,
        Policy::from_value(&json!({ "enabled": false })),
        "1.0.0",
    );
    off.boot().await;
    let list = one(&off, "plugins.list.request", json!({})).await;
    assert_eq!(list["plugins"], json!([]));
    let r = one(&off, "plugins.get_contributions.request", json!({})).await;
    assert_eq!(r["error"]["code"], "forbidden");
    let _ = std::fs::remove_dir_all(home);
}

/// A Node host stand-in: on start it claims each installed plugin like plugin-service.ts does,
/// and answers sessions with what it ran.
fn fake_host(dir: &Path) -> HostLaunch {
    let script = dir.join("fake-host.mjs");
    std::fs::write(
        &script,
        r#"
import readline from "node:readline";
import fs from "node:fs";
const w = (m) => process.stdout.write(JSON.stringify(m) + "\n");
const pending = new Map();
let n = 0;
const call = (method, params) => new Promise((r) => { const id = "h" + ++n; pending.set(id, r); w({ id, method, params }); });
let state = { installed: {} };
try { state = JSON.parse(fs.readFileSync(process.env.FROGG_HOME + "/plugins/state.json", "utf8")); } catch {}
const ran = [];
const ready = (async () => {
  for (const id of Object.keys(state.installed)) {
    const v = await call("plugins.claim", { pluginId: id });
    if (v.result?.run) ran.push(id);
  }
})();
readline.createInterface({ input: process.stdin }).on("line", async (line) => {
  const f = JSON.parse(line);
  if (f.method === undefined) { pending.get(f.id)?.(f.result); pending.delete(f.id); return; }
  await ready;
  if (f.method === "session") {
    const m = f.params.message;
    const payload = { requestId: m.requestId, error: null };
    if (m.type === "plugins.list.request") payload.plugins = ran.map((id) => ({ id, status: "active", ranBy: "node", updateAvailable: null }));
    else if (m.type === "plugins.rpc.call.request") {
      payload.result = { node: m.pluginId };
      // What its watcher does after an edit.
      if (m.method === "reload") w({ method: "event", params: { type: "plugins.changed", payload: { pluginId: m.pluginId, reason: "reloaded" } } });
    }
    else if (m.type.startsWith("plugins.dev.")) {
      const file = process.env.FROGG_HOME + "/plugins/state.json";
      if (m.path.endsWith("refused")) payload.error = { code: "invalid_request", message: "no" };
      else {
        fs.mkdirSync(process.env.FROGG_HOME + "/plugins", { recursive: true });
        const s = fs.existsSync(file) ? JSON.parse(fs.readFileSync(file, "utf8")) : { version: 1, installed: {} };
        s.devLinks = [{ path: m.path }];
        fs.writeFileSync(file, JSON.stringify(s));
        payload.plugin = { id: "dev.node" };
      }
    }
    else payload.repos = [];
    w({ id: f.id, result: { messages: [{ type: m.type.replace(/\.request$/, ".response"), payload }] } });
  } else w({ id: f.id, result: {} });
});
"#,
    )
    .unwrap();
    HostLaunch {
        node: "node".into(),
        script,
    }
}

#[tokio::test]
async fn hands_node_only_plugins_to_the_host() {
    let home = temp();
    install(&home, "t.echo", "user", ECHO, json!({}));
    install(
        &home,
        "t.node",
        "user",
        "import fs from \"node:fs\";\nexport function activate() {}",
        json!({}),
    );
    let host = PluginHost::new(fake_host(&home), &home);
    let svc = PluginService::with(&home, Some(host), Policy::default(), "1.0.0");
    svc.boot().await;
    assert!(!svc.claim("t.echo").await);
    assert!(svc.claim("t.node").await);

    // Wait for the host to come up and claim.
    let mut list = Value::Null;
    for _ in 0..100 {
        list = one(&svc, "plugins.list.request", json!({})).await;
        if list["plugins"][1]["ranBy"] == "node" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let plugins = list["plugins"].as_array().unwrap();
    assert_eq!(plugins.len(), 2, "{list}");
    assert_eq!(plugins[0]["id"], "t.echo");
    assert_eq!(plugins[0]["status"], "active");
    assert!(plugins[0].get("ranBy").is_none(), "the engine runs t.echo");
    assert_eq!(plugins[1]["ranBy"], "node", "{list}");

    let r = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": "t.node", "method": "x", "params": {} }),
    )
    .await;
    assert_eq!(r["result"], json!({ "node": "t.node" }));
    let r = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": "t.echo", "method": "echo", "params": 1 }),
    )
    .await;
    assert_eq!(r["result"]["p"], 1);
    let r = one(&svc, "plugins.repos.list.request", json!({})).await;
    assert_eq!(r["repos"][0]["tier"], "official", "repos are answered here");
    svc.stop().await;
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn agent_connectors_list_and_call_declared_tools() {
    let home = temp();
    let tools = json!({ "contributes": { "agentTools": [
        { "id": "send", "title": "Send", "description": "Sends",
          "inputSchema": { "type": "object" } } ] } });
    install(
        &home,
        "t.conn",
        "official",
        r#"export function activate(ctx) {
  ctx.rpc.handle("tool.send", async (p, c) => ({ p, agent: c.agentId ?? null }));
  ctx.rpc.handle("hidden", async () => 1);
}"#,
        tools.clone(),
    );
    install(&home, "t.off", "official", ECHO, tools);
    let file = home.join("plugins").join("state.json");
    let mut state: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    state["installed"]["t.off"]["enabled"] = json!(false);
    write(&file, &state.to_string());
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    svc.boot().await;

    let list = svc.list_agent_connectors().await;
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0]["id"], "t.conn");
    assert_eq!(list[0]["status"], "active");
    assert_eq!(list[0]["tools"][0]["name"], "send");
    assert_eq!(
        list[0]["tools"][0]["inputSchema"],
        json!({ "type": "object" })
    );

    let r = svc
        .call_agent_tool("t.conn", "send", json!({ "x": 1 }), "agent-1")
        .await
        .unwrap();
    assert_eq!(r, json!({ "p": { "x": 1 }, "agent": "agent-1" }));
    let e = svc
        .call_agent_tool("t.conn", "hidden", json!({}), "a")
        .await
        .unwrap_err();
    assert_eq!(e.0, "not_found");
    let e = svc
        .call_agent_tool("t.off", "send", json!({}), "a")
        .await
        .unwrap_err();
    assert_eq!(e.0, "not_active");
    let e = svc
        .call_agent_tool("t.none", "send", json!({}), "a")
        .await
        .unwrap_err();
    assert_eq!(e.0, "not_found");
    svc.stop().await;
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn policy_reads_repos_and_preinstall_ranges() {
    let p = Policy::from_value(&json!({ "officialRepo": false,
        "repos": [ { "name": "B", "url": "https://b/index.json", "publicKey": "k" } ],
        "preinstalled": [ { "id": "a.b", "version": "^1" }, { "id": "c.d", "version": null } ] }));
    assert!(!p.official_repo);
    assert_eq!(
        p.repos,
        vec![("https://b/index.json".to_string(), "k".to_string())]
    );
    assert_eq!(
        p.preinstalled_ranges.get("a.b").map(String::as_str),
        Some("^1")
    );
    assert_eq!(p.preinstalled, vec!["a.b".to_string(), "c.d".to_string()]);
    assert!(Policy::default().official_repo);
}

#[test]
fn connector_summary_matches_node() {
    let connectors = vec![
        json!({ "id": "a.one", "name": "One", "status": "active",
                "tools": [{ "name": "send" }, { "name": "read" }] }),
        json!({ "id": "b.two", "name": "Two", "status": "active", "tools": [] }),
        json!({ "id": "c.off", "name": "Off", "status": "error", "tools": [] }),
    ];
    assert_eq!(
        agent_connector_summary(&connectors),
        "Frogg connectors running on this host: One (a.one; tools: send, read); Two (b.two; no agent tools). \
Call connector tools with the Frogg MCP tool call_connector_tool; list_connectors shows their input schemas. \
Do not read plugin settings or data files for credentials; use the connector tools instead."
    );
    assert_eq!(agent_connector_summary(&connectors[2..]), "");
}

/// Serves fixed bytes by path over plain HTTP on loopback.
async fn serve_bytes(routes: HashMap<String, Vec<u8>>) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let routes = Arc::new(routes);
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let routes = routes.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf).to_string();
                let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
                let (status, body) = match routes.get(&path) {
                    Some(b) => ("200 OK", b.clone()),
                    None => ("404 Not Found", Vec::new()),
                };
                let hdr = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&body).await;
            });
        }
    });
    base
}

fn plugin_tgz(id: &str, version: &str, caps: &[&str]) -> Vec<u8> {
    use crate::plugins::tar::{create_tar_gz, TarEntry};
    let manifest = json!({ "id": id, "name": "Echo", "version": version, "apiVersion": 2,
        "scope": "daemon", "capabilities": caps, "entry": { "daemon": "daemon.js" } });
    create_tar_gz(&[
        TarEntry {
            path: MANIFEST_FILENAME.into(),
            data: manifest.to_string().into_bytes(),
            mode: 0o644,
        },
        TarEntry {
            path: "daemon.js".into(),
            data: br#"export function activate(ctx) { ctx.rpc.handle("echo", async (p) => ({ p })); }"#.to_vec(),
            mode: 0o644,
        },
    ])
    .unwrap()
}

#[tokio::test]
async fn repos_catalog_install_update_uninstall_natively() {
    use crate::plugins::signing::{generate_key_pair, sha256_hex, sign_index};
    let keys = generate_key_pair();
    let id = "acme.echo";
    let mut routes: HashMap<String, Vec<u8>> = HashMap::new();
    let t1 = plugin_tgz(id, "1.0.0", &["rpc"]);
    let t2 = plugin_tgz(id, "1.1.0", &["rpc"]);
    let t3 = plugin_tgz(id, "2.0.0", &["rpc", "network"]);
    routes.insert("/t1.tgz".into(), t1.clone());
    routes.insert("/t2.tgz".into(), t2.clone());
    routes.insert("/t3.tgz".into(), t3.clone());
    let index = |base: &str, upto: usize| {
        let all = [
            ("1.0.0", "t1", &t1, json!(["rpc"])),
            ("1.1.0", "t2", &t2, json!(["rpc"])),
            ("2.0.0", "t3", &t3, json!(["rpc", "network"])),
        ];
        let versions: Vec<Value> = all[..upto]
            .iter()
            .map(|(v, t, b, c)| {
                json!({ "version": v, "apiVersion": 2, "scope": "daemon", "capabilities": c,
                "tarball": format!("{base}/{t}.tgz"), "sha256": sha256_hex(b), "name": "Echo",
                "description": "echoes" })
            })
            .collect();
        json!({ "schemaVersion": 1, "name": "Acme", "generatedAt": "t",
            "plugins": [ { "id": id, "category": "tools", "versions": versions } ] })
        .to_string()
    };
    // Two repos: the brand one (all versions) and a user one (TOFU key).
    let base = serve_bytes(routes.clone()).await;
    let body = index(&base, 3);
    let sig = sign_index(body.as_bytes(), &keys.private_key).unwrap();
    routes.insert("/brand/index.json".into(), body.clone().into_bytes());
    routes.insert("/brand/index.json.sig".into(), sig.clone().into_bytes());
    routes.insert("/user/index.json".into(), body.into_bytes());
    routes.insert("/user/index.json.sig".into(), sig.into_bytes());
    routes.insert(
        "/user/index.json.pub".into(),
        keys.public_key.clone().into_bytes(),
    );
    // Re-serve with the index routes (tarball URLs point at the first server, still up).
    let base2 = serve_bytes(routes).await;
    let brand_url = format!("{base2}/brand/index.json");
    let home = temp();
    let policy = Policy::from_value(&json!({ "officialRepo": false, "allowUserRepos": true,
        "repos": [ { "url": brand_url, "publicKey": keys.public_key, "name": "Brand" } ] }));
    let svc = PluginService::with(&home, None, policy, "1.0.0");
    svc.boot().await;

    let repos = one(&svc, "plugins.repos.list.request", json!({})).await;
    assert_eq!(repos["repos"][0]["name"], "Brand");
    assert_eq!(repos["repos"][0]["removable"], false);

    let cat = one(&svc, "plugins.get_catalog.request", json!({})).await;
    assert_eq!(cat["error"], Value::Null, "{cat}");
    let entry = &cat["plugins"][0];
    assert_eq!(entry["id"], id);
    assert_eq!(entry["latest"]["version"], "2.0.0");
    assert_eq!(entry["versions"][0]["version"], "2.0.0");
    assert_eq!(entry["category"], "tools");
    assert_eq!(entry["description"], "echoes");
    assert_eq!(entry["installedVersion"], Value::Null);
    assert_eq!(cat["repos"][0]["pluginCount"], 1);

    let denied = one(
        &svc,
        "plugins.install.request",
        json!({ "id": id, "repoUrl": brand_url, "version": "1.0.0", "grantedCapabilities": [] }),
    )
    .await;
    assert_eq!(denied["error"]["code"], "forbidden");
    assert_eq!(denied["error"]["capabilities"], json!(["rpc"]));

    let ok = one(&svc, "plugins.install.request",
        json!({ "id": id, "repoUrl": brand_url, "version": "1.0.0", "grantedCapabilities": ["rpc"] })).await;
    assert_eq!(ok["error"], Value::Null, "{ok}");
    assert_eq!(ok["plugin"]["version"], "1.0.0");
    assert_eq!(ok["plugin"]["source"], "brand");
    assert_eq!(ok["plugin"]["status"], "active", "{ok}");
    let again = one(
        &svc,
        "plugins.install.request",
        json!({ "id": id, "repoUrl": brand_url, "grantedCapabilities": ["rpc"] }),
    )
    .await;
    assert_eq!(again["error"]["code"], "already_installed");

    // 2.0.0 adds network: consent needed.
    let consent = one(&svc, "plugins.update.request", json!({ "id": id })).await;
    assert_eq!(consent["error"]["code"], "consent_required");
    assert_eq!(consent["error"]["capabilities"], json!(["network"]));
    // Auto-update resolves the latest (2.0.0), which adds a capability: skipped.
    assert!(svc.run_auto_update().await.is_empty());
    let up = one(
        &svc,
        "plugins.update.request",
        json!({ "id": id, "version": "1.1.0" }),
    )
    .await;
    assert_eq!(up["plugin"]["version"], "1.1.0", "{up}");
    assert!(!home.join("plugins").join(id).join("1.0.0").exists());
    assert!(home
        .join("plugins")
        .join(id)
        .join("1.1.0")
        .join("daemon.js")
        .exists());
    let call = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": id, "method": "echo", "params": 1 }),
    )
    .await;
    assert_eq!(call["result"]["p"], 1, "{call}");

    // Back to 1.0.0 and kept there: no update is offered or applied, across a restart.
    let back = one(
        &svc,
        "plugins.update.request",
        json!({ "id": id, "version": "1.0.0", "pinned": true }),
    )
    .await;
    assert_eq!(back["plugin"]["version"], "1.0.0", "{back}");
    assert_eq!(back["plugin"]["pinned"], true);
    assert_eq!(back["plugin"]["updateAvailable"], Value::Null);
    assert_eq!(svc.state.get().installed[id].pinned, Some(true));
    let open = one(
        &svc,
        "plugins.update.request",
        json!({ "id": id, "version": "1.0.0", "pinned": false }),
    )
    .await;
    assert_eq!(open["plugin"]["pinned"], false, "{open}");
    assert_eq!(open["plugin"]["updateAvailable"], "2.0.0");

    // User repos: TOFU key, then remove.
    let user_url = format!("{base2}/user/index.json");
    let added = one(
        &svc,
        "plugins.repos.add.request",
        json!({ "url": user_url }),
    )
    .await;
    assert_eq!(added["repo"]["name"], "Acme", "{added}");
    assert_eq!(added["repo"]["publicKey"], keys.public_key);
    assert_eq!(added["repo"]["tier"], "user");
    let dup = one(
        &svc,
        "plugins.repos.add.request",
        json!({ "url": user_url }),
    )
    .await;
    assert_eq!(dup["error"]["code"], "already_installed");
    let insecure = one(
        &svc,
        "plugins.repos.add.request",
        json!({ "url": "http://x.test/i.json" }),
    )
    .await;
    assert_eq!(insecure["error"]["code"], "invalid_request");
    let builtin = one(
        &svc,
        "plugins.repos.remove.request",
        json!({ "url": brand_url }),
    )
    .await;
    assert_eq!(builtin["error"]["code"], "forbidden");
    let removed = one(
        &svc,
        "plugins.repos.remove.request",
        json!({ "url": user_url }),
    )
    .await;
    assert_eq!(removed["success"], true);
    assert_eq!(svc.state.get().user_repos.len(), 0);

    let gone = one(&svc, "plugins.uninstall.request", json!({ "id": id })).await;
    assert_eq!(gone["success"], true, "{gone}");
    assert!(!home.join("plugins").join(id).exists());
    assert!(svc.state.get().installed.is_empty());
    let missing = one(&svc, "plugins.uninstall.request", json!({ "id": id })).await;
    assert_eq!(missing["error"]["code"], "not_found");
    svc.stop().await;
}

#[test]
fn repo_urls_follow_assert_repo_url() {
    use crate::plugins::updates::assert_repo_url;
    assert_eq!(assert_repo_url("https://x.io").unwrap(), "https://x.io/");
    assert!(assert_repo_url("http://localhost:3/i.json").is_ok());
    assert!(assert_repo_url("http://127.0.0.1/i.json").is_ok());
    assert!(assert_repo_url("http://x.io/i.json")
        .unwrap_err()
        .contains("https"));
    assert!(assert_repo_url("nope")
        .unwrap_err()
        .starts_with("Not a URL"));
}

#[tokio::test]
async fn dev_links_run_natively_and_hot_reload() {
    let home = temp();
    let dir = temp().join("echo");
    let manifest = |v: &str| {
        json!({ "id": "dev.echo", "name": "Dev", "version": v, "apiVersion": 2,
            "scope": "daemon", "capabilities": ["rpc"], "entry": { "daemon": "daemon.js" } })
        .to_string()
    };
    write(&dir.join(MANIFEST_FILENAME), &manifest("0.1.0"));
    write(
        &dir.join("daemon.js"),
        r#"export function activate(ctx) { ctx.rpc.handle("v", async () => 1); }"#,
    );
    let stable = PluginService::with(&home, None, Policy::default(), "1.0.0");
    let r = one(&stable, "plugins.dev.link.request", json!({ "path": dir })).await;
    assert_eq!(r["error"]["code"], "forbidden");

    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    svc.boot().await;
    let r = one(&svc, "plugins.dev.link.request", json!({ "path": "rel/x" })).await;
    assert_eq!(r["error"]["code"], "invalid_request");
    let r = one(&svc, "plugins.dev.link.request", json!({ "path": dir })).await;
    assert_eq!(r["error"], Value::Null, "{r}");
    assert_eq!(r["plugin"]["source"], "dev");
    assert_eq!(r["plugin"]["devPath"], dir.to_string_lossy().as_ref());
    assert_eq!(r["plugin"]["status"], "active");
    assert_eq!(svc.state.get().dev_links.len(), 1);
    let again = one(&svc, "plugins.dev.link.request", json!({ "path": dir })).await;
    assert_eq!(
        again["error"],
        Value::Null,
        "relinking the same folder reloads it"
    );
    let call = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": "dev.echo", "method": "v", "params": null }),
    )
    .await;
    assert_eq!(call["result"], 1);
    let r = one(
        &svc,
        "plugins.uninstall.request",
        json!({ "id": "dev.echo" }),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_request");
    let r = one(
        &svc,
        "plugins.set_enabled.request",
        json!({ "id": "dev.echo", "enabled": false }),
    )
    .await;
    assert_eq!(r["error"]["code"], "invalid_request");

    // Hot reload.
    let mut events = svc.subscribe();
    write(
        &dir.join("daemon.js"),
        r#"export function activate(ctx) { ctx.rpc.handle("v", async () => 2); }"#,
    );
    write(&dir.join(MANIFEST_FILENAME), &manifest("0.2.0"));
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let e = events.recv().await.unwrap();
            if e["payload"]["reason"] == "reloaded" {
                return;
            }
        }
    })
    .await
    .expect("reloaded");
    let call = one(
        &svc,
        "plugins.rpc.call.request",
        json!({ "pluginId": "dev.echo", "method": "v", "params": null }),
    )
    .await;
    assert_eq!(call["result"], 2, "{call}");
    let list = one(&svc, "plugins.list.request", json!({})).await;
    assert_eq!(list["plugins"][0]["version"], "0.2.0");

    // A restart loads the link again.
    svc.stop().await;
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    svc.boot().await;
    let list = one(&svc, "plugins.list.request", json!({})).await;
    assert_eq!(list["plugins"][0]["source"], "dev", "{list}");

    let r = one(
        &svc,
        "plugins.dev.unlink.request",
        json!({ "id": "dev.echo" }),
    )
    .await;
    assert_eq!(r["success"], true, "{r}");
    assert!(svc.state.get().dev_links.is_empty());
    let r = one(
        &svc,
        "plugins.dev.unlink.request",
        json!({ "id": "dev.echo" }),
    )
    .await;
    assert_eq!(r["error"]["code"], "not_found");
    svc.stop().await;
}

/// The app gets the entry file of a dev-linked hybrid plugin and nothing else.
#[tokio::test]
async fn hands_out_the_client_half_of_a_dev_link_only() {
    use crate::plugins::signing::sha256_hex;
    let home = temp();
    let work = temp();
    let dir = work.join("half");
    let link = |id: &str, scope: &str, entry: &str| {
        write(
            &dir.join(MANIFEST_FILENAME),
            &json!({ "id": id, "name": "Half", "version": "0.1.0", "apiVersion": 2,
                "scope": scope, "capabilities": ["rpc", "ui.view"],
                "entry": { "daemon": "daemon.js", "client": entry } })
            .to_string(),
        );
    };
    let code = "export default function activate() {}";
    link("dev.half", "hybrid", "dist/client.js");
    write(&dir.join("daemon.js"), "export function activate() {}");
    write(&dir.join("dist/client.js"), code);
    write(&work.join("secret.js"), "secret");
    install(&home, "acme.signed", "official", code, json!({}));
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    let get = async |id: &str| {
        // A path in the request is ignored: only the manifest names the file.
        let ask = json!({ "id": id, "path": "../secret.js", "entry": "../secret.js" });
        one(&svc, dev::GET_CLIENT, ask).await
    };
    // Before startup is done nobody can tell whether it is linked.
    assert_eq!(get("dev.half").await["error"]["code"], "not_active");
    svc.boot().await;
    assert_eq!(get("dev.half").await["error"]["code"], "not_found");
    let r = one(&svc, "plugins.dev.link.request", json!({ "path": dir })).await;
    assert_eq!(r["error"], Value::Null, "{r}");

    let r = get("dev.half").await;
    assert_eq!(r["error"], Value::Null, "{r}");
    assert_eq!(r["client"]["source"], code);
    assert_eq!(r["client"]["sha256"], sha256_hex(code.as_bytes()));
    assert_eq!(r["client"]["manifest"]["id"], "dev.half");
    let r = get("acme.signed").await;
    assert_eq!(r["error"]["code"], "not_found", "installed: {r}");

    // What the loaded manifest may say after an edit, or from a link read at startup.
    let entry = async |scope: &str, path: &str| {
        link("dev.half", scope, path);
        let mut plugins = svc.plugins.lock().await;
        plugins.get_mut("dev.half").unwrap().manifest = read_manifest(&dir).unwrap();
        drop(plugins);
        get("dev.half").await
    };
    let outside = work.join("secret.js").to_string_lossy().to_string();
    for path in ["../secret.js", "dist/../../secret.js", &outside, ""] {
        let r = entry("hybrid", path).await;
        assert_eq!(r["error"]["code"], "invalid_request", "{path}: {r}");
        assert_eq!(r["client"], Value::Null);
    }
    assert_eq!(
        entry("hybrid", "gone.js").await["error"]["code"],
        "not_found"
    );
    assert_eq!(
        entry("hybrid", "dist").await["error"]["code"],
        "invalid_request"
    );
    assert_eq!(
        entry("daemon", "dist/client.js").await["error"]["code"],
        "invalid_request"
    );
    std::fs::write(dir.join("bin.js"), [0xff, 0xfe]).unwrap();
    assert_eq!(
        entry("hybrid", "bin.js").await["error"]["code"],
        "invalid_request"
    );
    std::fs::write(dir.join("big.js"), vec![b' '; 4 * 1024 * 1024 + 1]).unwrap();
    assert_eq!(
        entry("hybrid", "big.js").await["error"]["code"],
        "invalid_request"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(work.join("secret.js"), dir.join("file-link.js")).unwrap();
        symlink(&work, dir.join("dir-link")).unwrap();
        for path in ["file-link.js", "dir-link/secret.js"] {
            let r = entry("hybrid", path).await;
            assert_eq!(r["error"]["code"], "invalid_request", "{path}: {r}");
            assert!(!r.to_string().contains("\"secret\""));
        }
        symlink(dir.join("dist/client.js"), dir.join("inside.js")).unwrap();
        assert_eq!(entry("hybrid", "inside.js").await["client"]["source"], code);
    }

    // A link whose manifest is broken at startup is not mistaken for an unlinked one.
    svc.stop().await;
    std::fs::write(dir.join(MANIFEST_FILENAME), "{").unwrap();
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    svc.boot().await;
    let r = one(&svc, dev::GET_CLIENT, json!({ "id": "dev.half" })).await;
    assert_eq!(r["error"]["code"], "not_active", "{r}");
    svc.stop().await;

    link("dev.half", "hybrid", "dist/client.js");
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    svc.boot().await;
    let r = one(&svc, dev::GET_CLIENT, json!({ "id": "dev.half" })).await;
    assert_eq!(r["client"]["source"], code, "{r}");
    let r = one(
        &svc,
        "plugins.dev.unlink.request",
        json!({ "id": "dev.half" }),
    )
    .await;
    assert_eq!(r["success"], true, "{r}");
    let r = one(&svc, dev::GET_CLIENT, json!({ "id": "dev.half" })).await;
    assert_eq!(r["error"]["code"], "not_found", "{r}");
    svc.stop().await;
}

/// A linked folder that needs Node is the host's to answer for at once, and can be unlinked.
#[tokio::test]
async fn a_dev_link_the_host_runs_is_known_at_once() {
    let home = temp();
    let svc = PluginService::with(
        &home,
        Some(PluginHost::new(fake_host(&home), &home)),
        Policy::default(),
        "1.0.0-next.1",
    );
    svc.boot().await;
    let link = |name: &str| {
        let dir = home.join(name);
        write(
            &dir.join(MANIFEST_FILENAME),
            &json!({ "id": "dev.node", "name": "Dev", "version": "1.0.0", "apiVersion": 2,
                "scope": "daemon", "capabilities": ["rpc"], "entry": { "daemon": "daemon.js" } })
            .to_string(),
        );
        write(
            &dir.join("daemon.js"),
            "export function activate(ctx) { ctx.rpc.handle('get', () => fetch('http://x')); }",
        );
        dir
    };
    let refused = json!({ "path": link("refused") });
    let r = one(&svc, "plugins.dev.link.request", refused).await;
    assert_eq!(r["error"]["code"], "invalid_request", "{r}");
    assert!(svc.plugins.lock().await.is_empty());

    let r = one(
        &svc,
        "plugins.dev.link.request",
        json!({ "path": link("ok") }),
    )
    .await;
    assert_eq!(r["plugin"]["id"], "dev.node", "{r}");
    let call = json!({ "pluginId": "dev.node", "method": "get", "params": null });
    let r = one(&svc, "plugins.rpc.call.request", call).await;
    assert_eq!(r["result"], json!({ "node": "dev.node" }), "{r}");
    assert!(svc.claim("dev.node").await);
    let r = one(
        &svc,
        "plugins.dev.unlink.request",
        json!({ "id": "dev.node" }),
    )
    .await;
    assert_eq!(r["success"], true, "{r}");
    assert!(svc.state.load().dev_links.is_empty());
    svc.stop().await;
    let _ = std::fs::remove_dir_all(home);
}

/// The Node host watches the links it runs, so this service hears of an edit from its event.
#[tokio::test]
async fn a_link_the_host_reloads_is_read_again() {
    let home = temp();
    let dir = home.join("ok");
    let edit = |version: &str, capabilities: Value, code: &str| {
        write(
            &dir.join(MANIFEST_FILENAME),
            &json!({ "id": "dev.node", "name": "Dev", "version": version, "apiVersion": 2,
                "scope": "hybrid", "capabilities": capabilities,
                "entry": { "daemon": "daemon.js", "client": "client.js" } })
            .to_string(),
        );
        write(&dir.join("client.js"), code);
    };
    edit("1.0.0", json!(["rpc"]), "one");
    write(
        &dir.join("daemon.js"),
        "export function activate(ctx) { ctx.rpc.handle('get', () => fetch('http://x')); }",
    );
    let host = PluginHost::new(fake_host(&home), &home);
    let svc = PluginService::with(&home, Some(host), Policy::default(), "1.0.0-next.1");
    svc.boot().await;
    let r = one(&svc, "plugins.dev.link.request", json!({ "path": dir })).await;
    assert_eq!(r["error"], Value::Null, "{r}");
    let get = async || one(&svc, dev::GET_CLIENT, json!({ "id": "dev.node" })).await;
    assert_eq!(get().await["client"]["source"], "one");

    // Before any event: new code never comes with the old manifest.
    edit("2.0.0", json!(["rpc", "network"]), "two");
    let r = get().await;
    assert_eq!(r["client"]["source"], "two", "{r}");
    assert_eq!(r["client"]["manifest"]["version"], "2.0.0");
    assert_eq!(
        r["client"]["manifest"]["capabilities"],
        json!(["rpc", "network"])
    );
    let loaded = async || {
        let plugins = svc.plugins.lock().await;
        let p = plugins.get("dev.node").unwrap();
        (
            s(&p.manifest, "version").to_string(),
            p.record.granted_capabilities.len(),
        )
    };
    assert_eq!(loaded().await, ("1.0.0".into(), 1));

    // Clients hear of it once it has been read.
    let mut events = svc.subscribe();
    let reload = json!({ "pluginId": "dev.node", "method": "reload", "params": null });
    one(&svc, "plugins.rpc.call.request", reload).await;
    tokio::time::timeout(Duration::from_secs(10), async {
        while events.recv().await.unwrap()["payload"]["reason"] != "reloaded" {}
    })
    .await
    .expect("reloaded");
    assert_eq!(loaded().await, ("2.0.0".into(), 2));

    // A folder that holds another plugin now doesn't answer for this one.
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILENAME)).unwrap();
    write(
        &dir.join(MANIFEST_FILENAME),
        &text.replace("dev.node", "dev.other"),
    );
    assert_eq!(get().await["error"]["code"], "not_active");
    svc.stop().await;
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn features_unlock_for_trusted_and_linked_plugins_only() {
    let home = temp();
    let feature = json!({ "contributes": { "features": ["companion"] } });
    install(
        &home,
        "t.user",
        "user",
        "export function activate() {}",
        feature.clone(),
    );
    let svc = PluginService::with(&home, None, Policy::default(), "1.0.0-next.1");
    svc.boot().await;
    assert!(!svc.is_feature_unlocked("companion").await);
    let source = svc.feature_plugin_source("frogg.companion").unwrap();
    assert_eq!(source["repoUrl"], crate::plugins::updates::OFFICIAL_URL);
    let deny = Policy::from_value(&json!({ "deny": ["frogg.*"] }));
    let denied = PluginService::with(&temp(), None, deny, "1.0.0");
    assert_eq!(denied.feature_plugin_source("frogg.companion"), None);

    install(
        &home,
        "t.dev",
        "user",
        "export function activate() {}",
        feature,
    );
    let dir = home.join("plugins/t.dev/1.0.0");
    let linked = PluginService::with(&home.join("b"), None, Policy::default(), "1.0.0-next.1");
    linked.boot().await;
    let r = one(&linked, "plugins.dev.link.request", json!({ "path": dir })).await;
    assert_eq!(r["error"], Value::Null, "{r}");
    assert!(linked.is_feature_unlocked("companion").await);
    let _ = std::fs::remove_dir_all(home);
}

/// Serves one signed source with these versions; each is (version, daemon code).
async fn source(id: &str, versions: &[(&str, &str)]) -> (String, String) {
    use crate::plugins::signing::{generate_key_pair, sha256_hex, sign_index};
    use crate::plugins::tar::{create_tar_gz, TarEntry};
    let keys = generate_key_pair();
    let file = |path: &str, data: Vec<u8>| TarEntry {
        path: path.into(),
        data,
        mode: 0o644,
    };
    let mut routes = HashMap::new();
    for (v, code) in versions {
        let manifest = json!({ "id": id, "name": "Echo", "version": v, "apiVersion": 2,
            "scope": "daemon", "capabilities": ["rpc"], "entry": { "daemon": "daemon.js" } });
        let tgz = create_tar_gz(&[
            file(MANIFEST_FILENAME, manifest.to_string().into_bytes()),
            file("daemon.js", code.as_bytes().to_vec()),
        ])
        .unwrap();
        routes.insert(format!("/{v}.tgz"), tgz);
    }
    let base = serve_bytes(routes.clone()).await;
    let list: Vec<Value> = versions
        .iter()
        .map(|(v, _)| {
            json!({ "version": v, "apiVersion": 2, "scope": "daemon", "capabilities": ["rpc"],
                "tarball": format!("{base}/{v}.tgz"),
                "sha256": sha256_hex(&routes[&format!("/{v}.tgz")]), "name": "Echo" })
        })
        .collect();
    let body = json!({ "schemaVersion": 1, "name": "Acme", "generatedAt": "t",
        "plugins": [ { "id": id, "versions": list } ] })
    .to_string();
    let sig = sign_index(body.as_bytes(), &keys.private_key).unwrap();
    routes.insert("/index.json".into(), body.into_bytes());
    routes.insert("/index.json.sig".into(), sig.into_bytes());
    let base = serve_bytes(routes).await;
    (format!("{base}/index.json"), keys.public_key)
}

const GOOD: &str = "export function activate() {}";
const BAD: &str = "export function activate() { throw new Error('no start'); }";

#[tokio::test]
async fn an_update_that_does_not_start_goes_back_and_is_not_retried() {
    let id = "acme.echo";
    let (url, key) = source(id, &[("1.0.0", GOOD), ("1.1.0", GOOD), ("2.0.0", BAD)]).await;
    let home = temp();
    let policy = Policy::from_value(&json!({ "officialRepo": false, "autoUpdate": "all",
        "repos": [ { "url": url, "publicKey": key, "name": "Brand" } ] }));
    let svc = PluginService::with(&home, None, policy, "1.0.0");
    svc.boot().await;
    let got = one(
        &svc,
        "plugins.install.request",
        json!({ "id": id, "repoUrl": url, "version": "1.0.0", "grantedCapabilities": ["rpc"] }),
    )
    .await;
    assert_eq!(got["plugin"]["status"], "active", "{got}");

    let mut events = svc.events.subscribe();
    assert!(svc.run_auto_update().await.is_empty());
    let list = one(&svc, "plugins.list.request", json!({})).await;
    let p = &list["plugins"][0];
    assert_eq!(p["version"], "1.0.0", "{p}");
    assert_eq!(p["status"], "active");
    assert_eq!(p["updateAvailable"], "2.0.0");
    assert_eq!(p["updateError"]["version"], "2.0.0");
    assert!(s(&p["updateError"], "message").contains("no start"), "{p}");
    let dir = home.join("plugins").join(id);
    assert!(dir.join("1.0.0").exists() && !dir.join("2.0.0").exists());
    let mut told = false;
    while let Ok(e) = events.try_recv() {
        told |= e["type"] == "plugins.notify" && e["payload"]["level"] == "error";
    }
    assert!(told);

    // Not by itself again, but when asked.
    assert!(svc.run_auto_update().await.is_empty());
    while let Ok(e) = events.try_recv() {
        assert_ne!(e["type"], "plugins.notify");
    }
    let asked = one(&svc, "plugins.update.request", json!({ "id": id })).await;
    assert_eq!(asked["error"]["code"], "update_failed", "{asked}");
    let ok = one(
        &svc,
        "plugins.update.request",
        json!({ "id": id, "version": "1.1.0" }),
    )
    .await;
    assert_eq!(ok["plugin"]["version"], "1.1.0", "{ok}");
    assert_eq!(ok["plugin"]["updateError"], Value::Null);
    svc.stop().await;
}

#[tokio::test]
async fn a_dev_link_is_offered_the_published_version_and_moves_to_it() {
    for (code, works) in [(GOOD, true), (BAD, false)] {
        let id = "acme.echo";
        let (url, key) = source(id, &[("1.1.0", code)]).await;
        let home = temp();
        let link = temp().join("echo");
        write(
            &link.join(MANIFEST_FILENAME),
            &json!({ "id": id, "name": "Echo", "version": "1.0.0", "apiVersion": 2,
                "scope": "daemon", "capabilities": ["rpc"], "entry": { "daemon": "daemon.js" } })
            .to_string(),
        );
        write(&link.join("daemon.js"), GOOD);
        let policy =
            Policy::from_value(&json!({ "officialRepo": false, "developerMode": "allowed",
            "repos": [ { "url": url, "publicKey": key, "name": "Brand" } ] }));
        let svc = PluginService::with(&home, None, policy, "1.0.0-next.1");
        svc.boot().await;
        let linked = one(
            &svc,
            "plugins.dev.link.request",
            json!({ "path": link.to_string_lossy() }),
        )
        .await;
        assert_eq!(linked["plugin"]["status"], "active", "{linked}");
        assert_eq!(linked["plugin"]["published"], Value::Null);
        let kept = home.join("plugins/data").join(id).join("kept");
        write(&kept, "x");

        let ids = svc.update_records().await;
        svc.read_sources(ids).await;
        let list = one(&svc, "plugins.list.request", json!({})).await;
        let p = &list["plugins"][0];
        assert_eq!(p["published"]["version"], "1.1.0", "{p}");
        assert_eq!(p["published"]["repoUrl"], url);

        let ask = json!({ "id": id, "repoUrl": url, "grantedCapabilities": ["rpc"] });
        let refused = one(&svc, "plugins.install.request", ask.clone()).await;
        assert_eq!(refused["error"]["code"], "already_installed");
        let mut replace = ask;
        replace["replaceDevLink"] = json!(true);
        let moved = one(&svc, "plugins.install.request", replace).await;
        let list = one(&svc, "plugins.list.request", json!({})).await;
        let p = &list["plugins"][0];
        assert_eq!(p["status"], "active", "{p}");
        if works {
            assert_eq!(moved["error"], Value::Null, "{moved}");
            assert_eq!(p["version"], "1.1.0");
            assert_eq!(p["source"], "brand");
            assert!(svc.state.get().dev_links.is_empty());
        } else {
            assert_eq!(moved["error"]["code"], "update_failed", "{moved}");
            assert_eq!(p["source"], "dev");
            assert_eq!(svc.state.get().dev_links.len(), 1);
            assert!(svc.state.get().installed.is_empty());
        }
        assert!(kept.exists() && link.join("daemon.js").exists());
        svc.stop().await;
    }
}

#[test]
fn a_source_that_cannot_be_reached_keeps_its_last_index() {
    let cache = crate::plugins::updates::IndexCache::default();
    cache.put_result("u", Ok(Default::default()));
    let at = cache.get("u").unwrap().fetched_at;
    cache.put_result("u", Err("offline".into()));
    let c = cache.get("u").unwrap();
    assert!(c.index.is_some());
    assert_eq!(c.fetched_at, at);
    assert_eq!(c.error.as_deref(), Some("offline"));
    cache.put_result("u", Ok(Default::default()));
    assert!(cache.get("u").unwrap().error.is_none());
}

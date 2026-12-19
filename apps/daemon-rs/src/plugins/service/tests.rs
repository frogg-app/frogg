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
    assert!(is_stable_version("1.3.5") && is_stable_version("1.3.5-acme.2"));
    assert!(!is_stable_version("1.8.0-next.8") && !is_stable_version("2.0.0-beta.1"));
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
    // No Node host here: repo requests fail with a typed reply.
    let r = one(&svc, "plugins.repos.list.request", json!({})).await;
    assert_eq!(r["error"]["code"], "not_active");
    assert_eq!(r["repos"], json!([]));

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
const state = JSON.parse(fs.readFileSync(process.env.FROGG_HOME + "/plugins/state.json", "utf8"));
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
    else if (m.type === "plugins.rpc.call.request") payload.result = { node: m.pluginId };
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
    assert_eq!(r["repos"], json!([]));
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

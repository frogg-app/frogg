use super::*;

fn temp() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("frogg-engine-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn spec(root: &Path, caps: &[&str], api: u64) -> EngineSpec {
    EngineSpec {
        manifest: json!({
            "id": "t.plugin", "version": "1.0.0", "apiVersion": api,
            "entry": { "daemon": "dist/daemon.js" },
        }),
        root_dir: root.to_path_buf(),
        data_dir: root.join("data"),
        dev: false,
        granted: caps.iter().map(|s| s.to_string()).collect(),
        remote_control: false,
        host_version: "9.9.9".into(),
        features: vec!["todos".into()],
        availability: json!({ "agents": true, "workspaces": true, "todos": true,
            "speech": { "stt": false, "tts": false } }),
        activate_timeout: Duration::from_secs(5),
        rpc_timeout: Duration::from_secs(5),
    }
}

fn write(root: &Path, rel: &str, src: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, src).unwrap();
}

/// Answers host calls like a front with one agent and one workspace; records the rest.
fn serve(mut rx: tmpsc::UnboundedReceiver<Outbound>) -> tmpsc::UnboundedReceiver<Outbound> {
    let (tx, seen) = tmpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut settings = serde_json::Map::new();
        while let Some(o) = rx.recv().await {
            match o {
                Outbound::Call {
                    method,
                    params,
                    reply,
                } => {
                    let r = match method.as_str() {
                        "providers.register" => json!({ "result": {} }),
                        "agents.dispatch" => {
                            let m = &params["message"];
                            let agent = json!({ "id": "a1", "provider": "claude", "cwd": "/w",
                                "status": "idle", "createdAt": "t", "updatedAt": "t", "labels": {},
                                "pendingPermissions": [] });
                            match m["type"].as_str().unwrap() {
                                "fetch_agents_request" => {
                                    json!({ "result": { "frames": [ { "message": {
                                    "type": "fetch_agents_response", "payload": { "entries": [ { "agent": agent } ] } } } ] } })
                                }
                                "fetch_agent_request" => {
                                    json!({ "result": { "frames": [ { "message": {
                                    "type": "fetch_agent_response", "payload": { "agent": agent } } } ] } })
                                }
                                _ => {
                                    json!({ "error": { "code": "invalid_request", "message": "nope" } })
                                }
                            }
                        }
                        "workspaces.snapshot" => json!({ "result": {
                            "projects": [ { "projectId": "p1", "displayName": "P", "rootPath": "/p" } ],
                            "workspaces": [ { "workspaceId": "w1", "projectId": "p1", "displayName": "W", "cwd": "/w", "kind": "local" } ] } }),
                        "settings.set" => {
                            for (k, v) in params["values"].as_object().unwrap() {
                                settings.insert(k.clone(), v.clone());
                            }
                            json!({ "result": null })
                        }
                        "settings.get" => {
                            json!({ "result": settings.get(params["key"].as_str().unwrap()).cloned() })
                        }
                        _ => {
                            json!({ "error": { "code": "invalid_request", "message": format!("Unknown host call {method}") } })
                        }
                    };
                    reply.send(r);
                }
                other => {
                    let _ = tx.send(other);
                }
            }
        }
    });
    seen
}

#[tokio::test]
async fn activates_and_serves_rpc_with_host_calls() {
    let root = temp();
    write(
        &root,
        "dist/daemon.js",
        r#"
import { greet } from "./lib/greet.js";
let stopped = false;
export function activate(ctx) {
  ctx.log.info("hello", { n: 1 });
  ctx.ui.setBadge("b", "3");
  ctx.ui.setNotice("gone", { title: "x" });
  ctx.ui.setNotice("gone", null);
  ctx.ui.setNotice("join", { title: "PC wants to join", actions: [{ label: "Approve", method: "ok", params: { code: "c" }, more: 1 }] });
  ctx.rpc.handle("greet", async (p) => ({ text: greet(p.name), v: ctx.host.version, api: ctx.apiVersion }));
  ctx.rpc.handle("agents", async () => (await ctx.agents.list()).map((a) => a.id));
  ctx.rpc.handle("ws", async () => (await ctx.workspaces.list()).map((w) => w.title));
  ctx.rpc.handle("wait", () => new Promise((r) => setTimeout(() => r("waited"), 20)));
  ctx.rpc.handle("store", async (p) => { await ctx.settings.set("k", p); return ctx.settings.get("k"); });
  ctx.rpc.handle("boom", () => { throw new Error("kaput"); });
  ctx.rpc.handle("manage", () => ctx.agents.cancel("a1", { actor: "x" }));
  ctx.rpc.handle("emit", () => ctx.events.emit("ping", { a: 1 }));
  ctx.signal.addEventListener("abort", () => { stopped = true; });
}
"#,
    );
    write(
        &root,
        "dist/lib/greet.js",
        "export const greet = (n) => `hi ${n}`;",
    );
    let (tx, rx) = tmpsc::unbounded_channel();
    let mut seen = serve(rx);
    let caps = [
        "rpc",
        "ui.contribute",
        "agent.read",
        "agent.manage",
        "workspaces.read",
        "settings.store",
    ];
    let engine = PluginEngine::spawn(spec(&root, &caps, 2), tx).unwrap();
    assert_eq!(engine.activate().await, Activation::Active);

    let r = engine
        .call("greet", json!({ "name": "bob" }), json!({}))
        .await
        .unwrap();
    assert_eq!(r, json!({ "text": "hi bob", "v": "9.9.9", "api": 2 }));
    assert_eq!(
        engine.call("agents", json!(null), json!({})).await.unwrap(),
        json!(["a1"])
    );
    assert_eq!(
        engine.call("ws", json!(null), json!({})).await.unwrap(),
        json!(["W"])
    );
    assert_eq!(
        engine.call("wait", json!(null), json!({})).await.unwrap(),
        json!("waited")
    );
    assert_eq!(
        engine
            .call("store", json!({ "x": 2 }), json!({}))
            .await
            .unwrap(),
        json!({ "x": 2 })
    );
    let e = engine
        .call("boom", json!(null), json!({}))
        .await
        .unwrap_err();
    assert_eq!(
        (e.code.as_str(), e.message.as_str()),
        ("plugin_error", "kaput")
    );
    let e = engine
        .call("missing", json!(null), json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, "not_found");
    // agent.manage is gated on the owner's remote-control switch.
    let e = engine
        .call("manage", json!(null), json!({}))
        .await
        .unwrap_err();
    assert!(e.message.contains("remote control is off"), "{e:?}");
    // No `rpc` events capability check beyond rpc: emit works.
    engine.call("emit", json!(null), json!({})).await.unwrap();

    let status = engine.status().await.unwrap();
    assert_eq!(status["badges"], json!({ "b": "3" }));

    // The forwarder task in `serve` may not have run since the last outbound (the `emit`
    // Event lands just before its reply), so wait for it instead of draining with try_recv.
    let mut all = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let notice = r#"Notices(Array [Object {"id": String("join"), "title": String("PC wants to join"), "level": String("info"), "actions": Array [Object {"label": String("Approve"), "method": String("ok"), "params": Object {"code": String("c")}}]}])"#;
    while !["hello", "Badges", notice, "ping"]
        .iter()
        .all(|k| all.contains(k))
    {
        match tokio::time::timeout_at(deadline, seen.recv()).await {
            Ok(Some(o)) => all.push_str(&format!("{o:?}\n")),
            _ => break,
        }
    }
    assert!(all.contains("hello"), "{all}");
    assert!(all.contains(notice), "{all}");
    assert!(all.contains("Badges"), "{all}");
    assert!(all.contains("ping"), "{all}");

    engine.deactivate().await;
    let e = engine
        .call("greet", json!({}), json!({}))
        .await
        .unwrap_err();
    assert_eq!(e.code, "not_active");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn node_imports_fall_back() {
    for (src, why) in [
        (
            "import fs from \"node:fs\"; export function activate() {}",
            "node:fs",
        ),
        (
            "import x from \"discord.js\"; export function activate() {}",
            "discord.js",
        ),
        (
            "const p = process.env.HOME; export function activate() {}",
            "process",
        ),
    ] {
        let root = temp();
        write(&root, "dist/daemon.js", src);
        let (tx, rx) = tmpsc::unbounded_channel();
        let _seen = serve(rx);
        let engine = PluginEngine::spawn(spec(&root, &[], 1), tx).unwrap();
        match engine.activate().await {
            Activation::NeedsNode(msg) => assert!(msg.contains(why), "{msg}"),
            other => panic!("{why}: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(root);
    }
}

#[tokio::test]
async fn errors_and_escapes() {
    let root = temp();
    write(&root, "dist/daemon.js", "export const nothing = 1;");
    let (tx, rx) = tmpsc::unbounded_channel();
    let _seen = serve(rx);
    let engine = PluginEngine::spawn(spec(&root, &[], 1), tx).unwrap();
    match engine.activate().await {
        Activation::Error(m) => assert!(m.contains("must export activate"), "{m}"),
        other => panic!("{other:?}"),
    }

    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn escape_is_refused() {
    let root2 = temp();
    write(
        &root2,
        "dist/daemon.js",
        "import \"../../outside.js\"; export function activate() {}",
    );
    let (tx, rx) = tmpsc::unbounded_channel();
    let _seen = serve(rx);
    let engine = PluginEngine::spawn(spec(&root2, &[], 1), tx).unwrap();
    match engine.activate().await {
        Activation::Error(m) => assert!(m.contains("inside the plugin directory"), "{m}"),
        other => panic!("{other:?}"),
    }

    let _ = std::fs::remove_dir_all(root2);
}

#[tokio::test]
async fn runaway_loop_is_interrupted() {
    // A runaway loop is interrupted instead of hanging the thread.
    let root3 = temp();
    write(
        &root3,
        "dist/daemon.js",
        "export function activate(ctx) { ctx.rpc.handle('spin', () => { for(;;){} }); }",
    );
    let (tx, rx) = tmpsc::unbounded_channel();
    let _seen = serve(rx);
    let engine = PluginEngine::spawn(spec(&root3, &["rpc"], 1), tx).unwrap();
    assert_eq!(engine.activate().await, Activation::Active);
    let e = tokio::time::timeout(
        Duration::from_secs(25),
        engine.call("spin", json!(null), json!({})),
    )
    .await
    .expect("interrupted")
    .unwrap_err();
    // The interrupt is uncatchable, so the handler never settles and the call times out.
    assert_eq!(e.code, "timeout");
    // The engine is still alive.
    assert_eq!(engine.status().await.unwrap()["status"], "active");
    let _ = std::fs::remove_dir_all(root3);
}

#[tokio::test]
async fn front_pushes_reach_listeners_and_capabilities_gate() {
    let root = temp();
    write(
        &root,
        "dist/daemon.js",
        r#"
const seen = [];
export function activate(ctx) {
  ctx.todos.onChange((c) => seen.push(c.kind));
  ctx.host.onRemoteControlChange((on) => seen.push("rc:" + on));
  ctx.rpc.handle("seen", () => seen);
  ctx.rpc.handle("noread", async () => { try { await ctx.agents.list(); } catch (e) { return e.message; } });
  ctx.rpc.handle("rc", () => ctx.host.remoteControl);
}
"#,
    );
    let (tx, rx) = tmpsc::unbounded_channel();
    let _seen = serve(rx);
    let engine =
        PluginEngine::spawn(spec(&root, &["rpc", "todos.read", "agent.write"], 2), tx).unwrap();
    assert_eq!(engine.activate().await, Activation::Active);
    engine.push("todos.change", json!({ "kind": "created" }));
    engine.set_remote_control(true);
    assert_eq!(
        engine.call("rc", json!(null), json!({})).await.unwrap(),
        json!(true)
    );
    assert_eq!(
        engine.call("seen", json!(null), json!({})).await.unwrap(),
        json!(["created", "rc:true"])
    );
    assert_eq!(
        engine.call("noread", json!(null), json!({})).await.unwrap(),
        json!("capability agent.read not granted")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn attention_carries_the_agent_summary() {
    let root = temp();
    write(
        &root,
        "dist/daemon.js",
        r#"
const seen = [];
export function activate(ctx) {
  ctx.agents.onAttention((e) => seen.push(e));
  ctx.rpc.handle("seen", () => seen);
}
"#,
    );
    let (tx, rx) = tmpsc::unbounded_channel();
    let _seen = serve(rx);
    let engine = PluginEngine::spawn(spec(&root, &["rpc", "agent.read"], 2), tx).unwrap();
    assert_eq!(engine.activate().await, Activation::Active);
    engine.push(
        "attention",
        json!({ "agentId": "a1", "reason": "finished", "message": "done", "clientActive": false }),
    );
    let mut seen = json!([]);
    for _ in 0..50 {
        seen = engine.call("seen", json!(null), json!({})).await.unwrap();
        if seen.as_array().is_some_and(|a| !a.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let e = &seen[0];
    assert_eq!(e["agentId"], "a1");
    assert_eq!(e["reason"], "finished");
    assert_eq!(e["message"], "done");
    assert_eq!(e["agent"]["id"], "a1");
    assert_eq!(e["agent"]["provider"], "claude");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_jobs_report_their_error_and_the_queue_continues() {
    // A bare context: the prelude's queueMicrotask turns throws into promise rejections.
    let rt = Runtime::new().unwrap();
    let ctx = Context::full(&rt).unwrap();
    ctx.with(|ctx| {
        ctx.eval::<(), _>(
            "queueMicrotask(() => { throw new Error('job boom'); });
             queueMicrotask(() => { globalThis.after = 1; });",
        )
        .unwrap();
        let message = run_pending_job(&ctx).unwrap_err();
        assert!(message.starts_with("job boom"), "{message}");
        assert_eq!(run_pending_job(&ctx), Ok(true));
        assert_eq!(ctx.eval::<i32, _>("globalThis.after").unwrap(), 1);
        assert_eq!(run_pending_job(&ctx), Ok(false));
    });
}

#[tokio::test]
async fn fractional_timer_delays_are_whole_milliseconds() {
    let root = temp();
    write(
        &root,
        "dist/daemon.js",
        "export function activate(ctx) { ctx.rpc.handle('t', () => new Promise((done) => {
           let n = 0; const every = setInterval(() => n++, 50.5); setInterval(() => n++, Infinity);
           setTimeout(() => { clearInterval(every); done(n); }, 400.5); })); }",
    );
    let (tx, rx) = tmpsc::unbounded_channel();
    let _seen = serve(rx);
    let engine = PluginEngine::spawn(spec(&root, &["rpc"], 1), tx).unwrap();
    assert_eq!(engine.activate().await, Activation::Active);
    let start = Instant::now();
    let n = engine.call("t", json!(null), json!({})).await.unwrap();
    assert!(start.elapsed() >= Duration::from_millis(400));
    assert!((1..=8).contains(&n.as_i64().unwrap()), "{n}");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn providers_need_a_host_that_takes_them() {
    let root = temp();
    write(
        &root,
        "dist/daemon.js",
        r#"
export async function activate(ctx) {
  ctx.rpc.handle("has", () => Boolean(ctx.providers));
  await ctx.providers?.register({ id: "mine", extends: "acp", label: "Mine", command: ["x"] });
}
"#,
    );
    for (offered, caps, expected) in [
        (true, &["rpc", "process.spawn"][..], true),
        (true, &["rpc"][..], false),
        (false, &["rpc", "process.spawn"][..], false),
    ] {
        let (tx, rx) = tmpsc::unbounded_channel();
        let _seen = serve(rx);
        let mut spec = spec(&root, caps, 2);
        spec.availability["providers"] = json!(offered);
        let engine = PluginEngine::spawn(spec, tx).unwrap();
        assert_eq!(engine.activate().await, Activation::Active);
        let has = engine.call("has", json!(null), json!({})).await.unwrap();
        assert_eq!(has, json!(expected));
    }
    let _ = std::fs::remove_dir_all(root);
}

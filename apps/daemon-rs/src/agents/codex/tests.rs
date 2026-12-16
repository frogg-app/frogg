use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use super::*;

fn fixture() -> String {
    format!(
        "{}/tests/fixtures/codex/fake-app-server.py",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn provider() -> CodexProvider {
    CodexProvider::new(CodexLaunch {
        command: "python3".into(),
        args: vec![fixture()],
        frogg_home: None,
        ..Default::default()
    })
}

fn input(agent: &str, session: &str, prompt: &str, mode: Option<&str>) -> TurnInput {
    TurnInput {
        agent_id: agent.into(),
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        prompt: prompt.into(),
        session_id: session.into(),
        model: Some("gpt-test".into()),
        mode_id: mode.map(str::to_owned),
        thinking_option_id: Some("high".into()),
        provider_options: None,
        provider_account_id: None,
        persistence: None,
        config: serde_json::Value::Null,
        ..Default::default()
    }
}

fn items(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e["type"] == "timeline")
        .map(|e| e["item"].clone())
        .collect()
}

#[test]
fn maps_a_turn_of_notifications() {
    let mut m = TurnMapper::new("t", Some("/work"));
    let mut out = Vec::new();
    let notes = [
        (
            "turn/started",
            json!({ "threadId": "t", "turn": { "id": "u1" } }),
        ),
        (
            "item/agentMessage/delta",
            json!({ "threadId": "t", "itemId": "a", "delta": "Hi" }),
        ),
        (
            "item/completed",
            json!({ "threadId": "t", "item": { "type": "agentMessage", "id": "a", "text": "Hi there" } }),
        ),
        (
            "item/agentMessage/delta",
            json!({ "threadId": "t", "itemId": "b", "delta": "Next" }),
        ),
        (
            "item/agentMessage/delta",
            json!({ "threadId": "other", "itemId": "c", "delta": "x" }),
        ),
        (
            "item/started",
            json!({ "threadId": "t", "item": { "type": "commandExecution", "id": "c1", "command": "ls", "status": "inProgress" } }),
        ),
        (
            "item/started",
            json!({ "threadId": "t", "item": { "type": "commandExecution", "id": "c1", "command": "ls", "status": "inProgress" } }),
        ),
    ];
    for (method, params) in notes {
        assert_eq!(
            m.on_notification(method, &params, &mut out),
            Outcome::Continue
        );
    }
    assert_eq!(m.turn_id.as_deref(), Some("u1"));
    assert_eq!(
        items(&out),
        vec![
            json!({ "type": "assistant_message", "messageId": "a", "text": "Hi" }),
            json!({ "type": "assistant_message", "messageId": "a", "text": " there" }),
            json!({ "type": "assistant_message", "messageId": "b", "text": "\n\n---\n\nNext" }),
            json!({ "type": "tool_call", "callId": "c1", "name": "shell", "status": "running",
                    "error": null, "detail": { "type": "shell", "command": "ls" } }),
        ]
    );
    out.clear();
    let failed =
        json!({ "threadId": "t", "turn": { "status": "failed", "error": { "message": "boom" } } });
    assert_eq!(
        m.on_notification("turn/completed", &failed, &mut out),
        Outcome::Done
    );
    assert_eq!(
        out,
        vec![json!({ "type": "turn_failed", "provider": "codex", "error": "boom" })]
    );
}

#[test]
fn mode_table_drives_turn_params() {
    let full = input("a", "s", "p", Some("full-access"));
    let params = turn_start_params(&full, &policy(&full), "t");
    assert_eq!(params["approvalPolicy"], "never");
    assert_eq!(
        params["sandboxPolicy"],
        json!({ "type": "dangerFullAccess" })
    );
    assert_eq!(params["effort"], "high");
    let review = input("a", "s", "p", Some("auto-review"));
    let params = turn_start_params(&review, &policy(&review), "t");
    assert_eq!(params["approvalsReviewer"], "auto_review");
    assert_eq!(params["sandboxPolicy"]["type"], "workspaceWrite");
    // No mode: Codex's own configured approval and sandbox stand.
    let none = input("a", "s", "p", None);
    let params = turn_start_params(&none, &policy(&none), "t");
    assert!(params.get("approvalPolicy").is_none());
    assert!(params.get("sandboxPolicy").is_none());
    let mut opts = input("a", "s", "p", Some("auto"));
    opts.provider_options = Some(json!({ "approval_policy": "untrusted" }));
    let params = turn_start_params(&opts, &policy(&opts), "t");
    assert!(params.get("approvalPolicy").is_none());
    assert_eq!(params["config"], json!({ "approval_policy": "untrusted" }));
}

async fn collect(
    rx: &mut mpsc::Receiver<ProviderEvent>,
    mut on_permission: impl FnMut(Value) -> Option<Value>,
) -> Vec<Value> {
    let mut events = Vec::new();
    while let Some(e) = tokio::time::timeout(Duration::from_secs(20), rx.recv())
        .await
        .expect("provider stalled")
    {
        match e {
            ProviderEvent::Stream(v) => events.push(v),
            ProviderEvent::Permission { request, reply } => {
                if let Some(answer) = on_permission(request) {
                    let _ = reply.send(answer);
                }
            }
        }
    }
    events
}

fn has_python() -> bool {
    std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_ok()
}

#[tokio::test]
async fn drives_a_fake_app_server_through_turns_approval_and_interrupt() {
    if !has_python() {
        eprintln!("python3 missing; skipping");
        return;
    }
    let log = std::env::temp_dir().join(format!("fake-codex-{}.jsonl", uuid::Uuid::new_v4()));
    std::env::set_var("FAKE_CODEX_LOG", &log);
    let provider = provider();
    let session = uuid::Uuid::new_v4().to_string();

    // Full turn: unknown session -> thread/start, real id reported.
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel) = watch::channel(false);
    let turn = provider.run_turn(
        input("agent-1", &session, "hello", Some("auto")),
        tx,
        cancel,
    );
    let handle = tokio::spawn(turn);
    let events = collect(&mut rx, |_| None).await;
    handle.await.unwrap();
    assert_eq!(events[0]["type"], "thread_started");
    assert_eq!(events[0]["sessionId"], "thread-new");
    let rows = items(&events);
    assert_eq!(
        rows[0],
        json!({ "type": "tool_call", "callId": "cmd-1", "name": "shell", "status": "running",
                "error": null, "detail": { "type": "shell", "command": "echo hi", "cwd": "/work" } })
    );
    assert_eq!(rows[1]["status"], "completed");
    assert_eq!(rows[1]["detail"]["output"], "hi\n");
    assert_eq!(rows[1]["detail"]["exitCode"], 0);
    assert_eq!(rows[2], json!({ "type": "reasoning", "text": "Thinking" }));
    let text: String = rows
        .iter()
        .filter(|r| r["type"] == "assistant_message")
        .map(|r| r["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "Hello!");
    assert_eq!(rows.last().unwrap()["type"], "todo");
    let last = events.last().unwrap();
    assert_eq!(last["type"], "turn_completed");
    assert_eq!(
        last["usage"],
        json!({ "inputTokens": 10, "outputTokens": 5,
                "contextWindowMaxTokens": 1000, "contextWindowUsedTokens": 15 })
    );

    // Approval on the same process and thread: denied, then answered.
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel) = watch::channel(false);
    let handle = tokio::spawn(provider.run_turn(
        input("agent-1", "thread-new", "please approve", Some("auto")),
        tx,
        cancel,
    ));
    let mut asked = None;
    let events = collect(&mut rx, |request| {
        asked = Some(request);
        Some(json!({ "behavior": "deny", "message": "no" }))
    })
    .await;
    handle.await.unwrap();
    let asked = asked.expect("permission asked");
    assert_eq!(asked["id"], "permission-cmd-2");
    assert_eq!(asked["name"], "CodexBash");
    assert_eq!(asked["title"], "Run command: rm -rf build");
    assert_eq!(asked["description"], "cleanup");
    let rows = items(&events);
    assert!(rows.iter().any(|r| r["metadata"]["denied"] == true
        && r["status"] == "failed"
        && r["name"] == "shell"));
    assert!(rows.iter().any(|r| r["text"] == "decision=decline"));
    assert_eq!(events.last().unwrap()["type"], "turn_completed");

    // Interrupt: cancel flips, turn/interrupt is sent, the turn ends canceled.
    let (tx, mut rx) = mpsc::channel(64);
    let (cancel_tx, cancel) = watch::channel(false);
    let handle = tokio::spawn(provider.run_turn(
        input("agent-1", "thread-new", "hang please", None),
        tx,
        cancel,
    ));
    let first = rx.recv().await;
    assert!(matches!(first, Some(ProviderEvent::Stream(ref e)) if e["type"] == "thread_started"));
    tokio::time::sleep(Duration::from_millis(300)).await;
    cancel_tx.send(true).unwrap();
    let events = collect(&mut rx, |_| None).await;
    handle.await.unwrap();
    assert_eq!(events.last().unwrap()["type"], "turn_canceled");

    let frames: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let methods: Vec<&str> = frames.iter().filter_map(|f| f["method"].as_str()).collect();
    assert_eq!(methods.iter().filter(|m| **m == "initialize").count(), 1);
    assert_eq!(methods.iter().filter(|m| **m == "thread/start").count(), 1);
    assert!(methods.contains(&"turn/interrupt"));
    let init = frames.iter().find(|f| f["method"] == "initialize").unwrap();
    assert_eq!(
        init["params"]["clientInfo"]["name"],
        "codex_app_server_daemon"
    );
    assert!(init.get("jsonrpc").is_none());
    let start = frames.iter().find(|f| f["method"] == "turn/start").unwrap();
    assert_eq!(start["params"]["model"], "gpt-test");
    assert_eq!(start["params"]["approvalPolicy"], "on-request");
    assert_eq!(start["params"]["threadId"], "thread-new");
    let _ = std::fs::remove_file(&log);

    // History through thread/read; fresh (v4) ids skip the round trip.
    let history = provider.history("thread-known");
    assert_eq!(
        history,
        vec![
            json!({ "type": "user_message", "text": "hi", "messageId": "u1" }),
            json!({ "type": "assistant_message", "text": "hello", "messageId": "a1" }),
        ]
    );
    assert!(provider
        .history(&uuid::Uuid::new_v4().to_string())
        .is_empty());
}

#[tokio::test]
async fn missing_binary_fails_the_turn() {
    let provider = CodexProvider::new(CodexLaunch {
        command: "/nonexistent/codex-binary".into(),
        args: vec!["app-server".into()],
        frogg_home: None,
        ..Default::default()
    });
    let (tx, mut rx) = mpsc::channel(8);
    let (_c, cancel) = watch::channel(false);
    provider
        .run_turn(input("a", "s", "hi", None), tx, cancel)
        .await;
    let events = collect(&mut rx, |_| None).await;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["type"], "turn_failed");
    assert!(events[0]["error"]
        .as_str()
        .unwrap()
        .contains("Codex binary not found"));
}

#[test]
fn accounts_pick_codex_home() {
    let home = std::env::temp_dir().join(format!("frogg-codex-acct-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("config.json"),
        json!({ "providerAccounts": { "codex": { "activeAccountId": "a1", "accounts": [
            { "id": "a1", "provider": "codex", "configDir": "/acct/one" },
            { "id": "a2", "provider": "codex", "configDir": "/acct/two" },
        ] } } })
        .to_string(),
    )
    .unwrap();
    let env = |a: Option<Option<&str>>| account_env(Some(&home), &a.map(|o| o.map(str::to_owned)));
    assert_eq!(env(None), vec![("CODEX_HOME".into(), "/acct/one".into())]);
    assert_eq!(
        env(Some(Some("a2"))),
        vec![("CODEX_HOME".into(), "/acct/two".into())]
    );
    assert_eq!(
        env(Some(Some("gone"))),
        vec![("CODEX_HOME".into(), "/acct/one".into())]
    );
    assert!(env(Some(None))[0].1.ends_with(".codex"));
    assert!(account_env(None, &None).is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

/// A provider on the fixture that logs to its own file (through the launch
/// env, so parallel tests do not share it), with a configured id and env.
fn logged(id: &str, env: &[(&str, &str)]) -> (CodexProvider, std::path::PathBuf) {
    let log = std::env::temp_dir().join(format!("fake-codex-{}.jsonl", uuid::Uuid::new_v4()));
    let mut spec_env: std::collections::BTreeMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    spec_env.insert("FAKE_CODEX_LOG".into(), log.to_string_lossy().into_owned());
    let spec = crate::agents::provider::ProviderSpec {
        id: id.into(),
        extends: "codex".into(),
        label: Some("My Codex".into()),
        command: Some(vec!["python3".into(), fixture()]),
        env: spec_env,
        ..Default::default()
    };
    let mut provider = CodexProvider::from_spec(&spec);
    // `app-server` is appended for the real binary; the fixture ignores it.
    provider.launch.frogg_home = None;
    (provider, log)
}

fn frames(log: &std::path::Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn turn_starts(log: &std::path::Path) -> Vec<Value> {
    frames(log)
        .into_iter()
        .filter(|f| f["method"] == "turn/start")
        .map(|f| f["params"].clone())
        .collect()
}

async fn turn(
    provider: &CodexProvider,
    input: TurnInput,
    on_permission: impl FnMut(Value) -> Option<Value>,
) -> Vec<Value> {
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel) = watch::channel(false);
    let handle = tokio::spawn(provider.run_turn(input, tx, cancel));
    let events = collect(&mut rx, on_permission).await;
    handle.await.unwrap();
    events
}

fn plan_input(agent: &str, prompt: &str) -> TurnInput {
    let mut i = input(agent, "", prompt, Some("auto"));
    i.config = json!({ "featureValues": { "plan_mode": true }, "systemPrompt": "Be brief." });
    i
}

#[tokio::test]
async fn plan_mode_asks_approval_then_implements_in_code_mode() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let mut asked = Vec::new();
    let events = turn(&provider, plan_input("plan-a", "make a plan"), |r| {
        asked.push(r);
        Some(json!({ "behavior": "allow" }))
    })
    .await;
    assert_eq!(asked.len(), 1);
    let card = &asked[0];
    assert_eq!(card["kind"], "plan");
    assert_eq!(card["name"], "CodexPlanApproval");
    assert_eq!(card["input"]["plan"], "1. Do it\n2. Check it");
    assert_eq!(card["metadata"]["source"], "codex_plan_approval");
    assert_eq!(card["actions"][1]["id"], "implement");
    let rows = items(&events);
    // The plan renders only as the card.
    assert!(!rows.iter().any(|r| r["detail"]["type"] == "plan"));
    let follow = rows.iter().find(|r| r["type"] == "user_message").unwrap();
    assert!(follow["text"]
        .as_str()
        .unwrap()
        .starts_with("The user approved the plan."));
    assert!(follow["text"].as_str().unwrap().contains("1. Do it"));
    // One terminal for the whole manager turn, after the implementation.
    let terminals: Vec<_> = events
        .iter()
        .filter(|e| super::super::provider::is_terminal(e))
        .collect();
    assert_eq!(terminals.len(), 1, "{events:#?}");
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let starts = turn_starts(&log);
    assert_eq!(starts[0]["collaborationMode"]["mode"], "plan");
    assert_eq!(
        starts[0]["collaborationMode"]["settings"]["developer_instructions"],
        "Plan first.\n\nBe brief."
    );
    assert_eq!(starts[0]["developerInstructions"], "Be brief.");
    assert_eq!(starts[1]["collaborationMode"]["mode"], "default");
    // Plan mode stays off after approval, though the stored flag is still on.
    turn(&provider, plan_input("plan-a", "next"), |_| None).await;
    assert_eq!(turn_starts(&log)[2]["collaborationMode"]["mode"], "default");

    // Dismissing records the plan and ends the turn.
    let events = turn(&provider, plan_input("plan-b", "make a plan"), |_| {
        Some(json!({ "behavior": "deny", "message": "no" }))
    })
    .await;
    let rows = items(&events);
    let denied = rows.iter().find(|r| r["name"] == "plan_approval").unwrap();
    assert_eq!(denied["metadata"]["approved"], false);
    assert_eq!(denied["detail"]["text"], "1. Do it\n2. Check it");
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    assert_eq!(turn_starts(&log).len(), 4);
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn child_thread_notifications_fold_into_the_sub_agent_call() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let events = turn(&provider, input("sub", "", "spawn a helper", None), |_| {
        None
    })
    .await;
    let sub: Vec<&Value> = events
        .iter()
        .filter(|e| e["type"] == "provider_subagent")
        .collect();
    assert!(sub.iter().any(|e| e["event"]["type"] == "upsert"
        && e["event"]["id"] == "child-1"
        && e["event"]["toolCallId"] == "sa-1"));
    assert!(
        sub.iter()
            .any(|e| e["event"]["type"] == "timeline"
                && e["event"]["item"]["text"] == "child says hi")
    );
    assert!(sub.iter().any(|e| e["event"]["item"]["callId"] == "ccmd-1"));
    let rows = items(&events);
    // Child items never leak into the root timeline as their own rows.
    assert!(!rows
        .iter()
        .any(|r| r["messageId"] == "cm-1" || r["callId"] == "ccmd-1"));
    let calls: Vec<&Value> = rows.iter().filter(|r| r["callId"] == "sa-1").collect();
    let last = calls.last().unwrap();
    assert_eq!(last["status"], "completed");
    let log_text = last["detail"]["log"].as_str().unwrap();
    assert!(log_text.contains("[Assistant] child says hi"), "{log_text}");
    assert!(log_text.contains("[Shell] ls"), "{log_text}");
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn custom_spec_images_and_mcp_reach_codex() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged(
        "my-codex",
        &[
            ("OPENAI_BASE_URL", "http://localhost:1234/"),
            ("OPENAI_API_KEY", "k"),
        ],
    );
    assert_eq!(provider.id(), "my-codex");
    let image = std::env::temp_dir().join(format!("codex-img-{}.png", uuid::Uuid::new_v4()));
    std::fs::write(&image, b"png").unwrap();
    let mut i = input("custom", "", "look", None);
    i.images = vec![
        super::super::provider::ImageInput {
            data: String::new(),
            mime_type: "image/png".into(),
            path: Some(image.to_string_lossy().into_owned()),
        },
        super::super::provider::ImageInput {
            data: "aGk=".into(),
            mime_type: "image/jpeg".into(),
            path: None,
        },
    ];
    i.mcp_servers = Some(json!({
        "frogg": { "type": "http", "url": "http://127.0.0.1:1/mcp", "headers": { "Authorization": "Bearer t" } },
        "local": { "type": "stdio", "command": "node", "args": ["s.js"] },
    }));
    i.config = json!({ "toolPolicy": { "preapproved": [{ "server": "local", "tool": "read" }] } });
    let events = turn(&provider, i, |_| None).await;
    assert!(events.iter().all(|e| e["provider"] == "my-codex"));
    let env = frames(&log)
        .into_iter()
        .find(|f| f.get("env").is_some())
        .unwrap();
    assert_eq!(env["env"]["OPENAI_BASE_URL"], "http://localhost:1234/");
    let start = &turn_starts(&log)[0];
    assert_eq!(start["input"][0]["text"], "look");
    assert_eq!(
        start["input"][1],
        json!({ "type": "localImage", "path": image.to_string_lossy() })
    );
    let made = start["input"][2]["path"].as_str().unwrap();
    assert!(made.ends_with(".jpg"));
    assert_eq!(std::fs::read(made).unwrap(), b"hi");
    let config = &start["config"];
    assert_eq!(config["model_provider"], "my-codex");
    assert_eq!(
        config["model_providers"]["my-codex"],
        json!({ "name": "My Codex", "base_url": "http://localhost:1234/v1", "wire_api": "responses",
                "env_key": "OPENAI_API_KEY", "requires_openai_auth": false })
    );
    assert_eq!(
        config["mcp_servers"]["frogg"],
        json!({ "url": "http://127.0.0.1:1/mcp", "http_headers": { "Authorization": "Bearer t" } })
    );
    assert_eq!(config["mcp_servers"]["local"]["command"], "node");
    assert_eq!(
        config["mcp_servers"]["local"]["enabled_tools"],
        json!(["read"])
    );
    let _ = std::fs::remove_file(&log);
    let _ = std::fs::remove_file(&image);
}

#[tokio::test]
async fn commands_models_compact_skills_and_close() {
    if !has_python() {
        return;
    }
    let home = std::env::temp_dir().join(format!("codex-home-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(home.join("prompts")).unwrap();
    std::fs::write(
        home.join("prompts/greet.md"),
        "---\ndescription: Say hello\nargument-hint: NAME\n---\nHello $1 ($ARGUMENTS) $$5",
    )
    .unwrap();
    let home_str = home.to_string_lossy().into_owned();
    let (provider, log) = logged("codex", &[("CODEX_HOME", &home_str)]);

    let list = provider.list_commands(None, "/", json!({})).await.unwrap();
    let names: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["compact", "prompts:greet", "review"]);
    let greet = &list[1];
    assert_eq!(greet["argumentHint"], "NAME");
    assert_eq!(list[2]["kind"], "skill");

    let models = provider.models("/").await.unwrap();
    assert_eq!(models[0]["label"], "GPT-5");
    assert_eq!(models[0]["isDefault"], false);
    assert_eq!(models[1]["isDefault"], true, "config default wins");
    assert_eq!(models[0]["defaultThinkingOptionId"], "high");
    let ids: Vec<&str> = models[0]["thinkingOptions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["low", "medium", "high"]);
    assert_eq!(models[0]["thinkingOptions"][2]["isDefault"], true);
    assert_eq!(
        models[0]["thinkingOptions"][2]["description"],
        "Configured default reasoning effort"
    );

    let events = turn(&provider, input("cmd", "", "/compact", None), |_| None).await;
    let rows = items(&events);
    assert_eq!(
        rows[0],
        json!({ "type": "compaction", "status": "loading" })
    );
    assert_eq!(
        rows[1],
        json!({ "type": "compaction", "status": "completed" })
    );
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    assert!(turn_starts(&log).is_empty());

    turn(&provider, input("cmd", "", "/review src", None), |_| None).await;
    turn(
        &provider,
        input("cmd", "", "/prompts:greet Ann", None),
        |_| None,
    )
    .await;
    let starts = turn_starts(&log);
    assert_eq!(
        starts[0]["input"][0],
        json!({ "type": "skill", "name": "review", "path": "/skills/review/SKILL.md" })
    );
    assert_eq!(starts[0]["input"][1]["text"], "$review src");
    assert_eq!(starts[1]["input"][0]["text"], "Hello Ann (Ann) $5");

    let inits = |log: &std::path::Path| {
        frames(log)
            .iter()
            .filter(|f| f["method"] == "initialize")
            .count()
    };
    let before = inits(&log);
    provider.close("cmd").await.unwrap();
    assert!(provider.sessions.lock().unwrap().get("cmd").is_none());
    turn(&provider, input("cmd", "", "hello", None), |_| None).await;
    assert_eq!(
        inits(&log),
        before + 1,
        "a closed agent gets a new app-server"
    );
    let _ = std::fs::remove_file(&log);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn prompt_expansion_and_slash_parsing() {
    assert_eq!(
        commands::expand_prompt("$A and $AB, $1 $$", Some("A=x AB=y z")),
        "x and y, z $"
    );
    assert_eq!(
        commands::parse_slash("  /review  a b "),
        Some(("review".into(), Some("a b".into())))
    );
    assert_eq!(commands::parse_slash("/a/b"), None);
}

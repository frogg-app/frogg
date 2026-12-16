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

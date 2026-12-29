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
fn the_users_codex_sandbox_settings_reach_the_turn() {
    let sent = |mode: &str, options: Option<Value>, resolved: ResolvedSandbox| {
        let mut i = input("a", "s", "p", Some(mode));
        i.provider_options = options;
        let mut policy = policy(&i);
        policy.resolved = resolved;
        turn_start_params(&i, &policy, "t")["sandboxPolicy"].clone()
    };
    let config = || ResolvedSandbox {
        policy: None,
        workspace_write: Some(json!({ "network_access": true, "writable_roots": ["/extra"] })),
    };
    let from_config = sent("auto", None, config());
    assert_eq!(from_config["networkAccess"], true);
    assert_eq!(from_config["writableRoots"], json!(["/extra"]));
    assert_eq!(from_config["excludeSlashTmp"], false);
    // A provider option wins over it.
    let option = json!({ "sandbox_workspace_write": { "network_access": false } });
    let narrowed = sent("auto", Some(option), config());
    assert_eq!(narrowed["networkAccess"], false);
    assert_eq!(narrowed["writableRoots"], json!(["/extra"]));
    // What the thread started with is newer than the config file.
    let thread = |policy: Value| ResolvedSandbox {
        policy: Some(policy),
        ..config()
    };
    let workspace = json!({ "type": "workspaceWrite", "writableRoots": ["/thread"] });
    let kept = sent("auto", None, thread(workspace.clone()));
    assert_eq!(kept["writableRoots"], json!(["/thread"]));
    // The mode decides the kind; the thread's sandbox never loosens it.
    let read_only = sent("read-only", None, thread(workspace));
    assert_eq!(read_only, json!({ "type": "readOnly" }));
    let full = thread(json!({ "type": "dangerFullAccess" }));
    assert_eq!(sent("auto", None, full)["type"], "workspaceWrite");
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

#[test]
fn an_output_schema_is_made_strict() {
    let schema = json!({ "type": "object", "required": ["b"], "properties": {
        "a": { "type": "array", "items": { "properties": { "c": { "type": "string" } } } },
        "b": { "type": "string" } } });
    let strict = strict_schema(&schema).unwrap();
    assert_eq!(strict["additionalProperties"], false);
    assert_eq!(strict["required"], json!(["b", "a"]));
    let nested = &strict["properties"]["a"]["items"];
    assert_eq!(nested["additionalProperties"], false);
    assert_eq!(nested["required"], json!(["c"]));

    assert!(strict_schema(&json!({ "type": "string" })).is_err());
    let open = json!({ "type": "object", "additionalProperties": true });
    assert!(strict_schema(&open)
        .unwrap_err()
        .contains("require $ to set"));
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
            ProviderEvent::DeferredPermission {
                request,
                follow_up,
                on_deny,
            } => events.push(json!({
                "type": "deferred_permission", "request": request,
                "prompt": follow_up.prompt, "featureValues": follow_up.feature_values,
                "onDeny": on_deny,
            })),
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
    let mut first = input("agent-1", &session, "hello", Some("auto"));
    first.output_schema = Some(json!({ "type": "object" }));
    let turn = provider.run_turn(first, tx, cancel);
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
    let schema = json!({ "type": "object", "additionalProperties": false });
    assert_eq!(start["params"]["outputSchema"], schema);
    assert_eq!(start["params"]["model"], "gpt-test");
    assert_eq!(start["params"]["approvalPolicy"], "on-request");
    assert_eq!(start["params"]["threadId"], "thread-new");
    let _ = std::fs::remove_file(&log);

    // History through thread/read; fresh (v4) ids skip the round trip.
    let load = |session: &str| provider.load_history(json!({ "sessionId": session }));
    let history = load("thread-known").await.unwrap();
    assert_eq!(
        history,
        vec![
            json!({ "type": "user_message", "text": "hi", "messageId": "u1" }),
            json!({ "type": "assistant_message", "text": "hello", "messageId": "a1" }),
        ]
    );
    assert!(load(&uuid::Uuid::new_v4().to_string())
        .await
        .unwrap()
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
    assert_eq!(env(Some(Some("default:codex"))), env(Some(None)));
    assert!(account_env(None, &None).is_empty());
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn history_is_read_on_the_chats_account() {
    if !has_python() {
        return;
    }
    let home = std::env::temp_dir().join(format!("frogg-codex-acct-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let account = |id: &str| json!({ "id": id, "provider": "codex", "configDir": home.join(id) });
    let config = json!({ "providerAccounts": { "codex": { "activeAccountId": "a1",
        "accounts": [account("a1"), account("a2")] } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let (mut provider, log) = logged("codex", &[]);
    provider.launch.frogg_home = Some(home.clone());
    let handle = json!({ "sessionId": "thread-known" });
    for account in [Some(json!("a2")), None] {
        let handle = crate::agents::provider::with_account(handle.clone(), account.as_ref());
        assert_eq!(provider.load_history(handle).await.unwrap().len(), 2);
        let read = frames(&log);
        let env = read.iter().rev().find(|f| f.get("env").is_some()).unwrap();
        let expected = home.join(if account.is_some() { "a2" } else { "a1" });
        assert_eq!(env["env"]["CODEX_HOME"], json!(expected));
    }
    std::fs::remove_dir_all(home).ok();
    std::fs::remove_file(log).ok();
}

#[tokio::test]
async fn history_brings_times_and_sub_agents() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let handle = json!({ "sessionId": "spawned" });
    let history = provider.load_history(handle.clone()).await.unwrap();
    let (subs, rows): (Vec<Value>, Vec<Value>) = history
        .into_iter()
        .partition(|i| i["type"] == "provider_subagent");
    let ended = "2026-01-01T00:01:00.000Z";
    assert_eq!(rows[0]["_ts"], "2026-01-01T00:00:00.000Z");
    assert_eq!(rows[1]["_ts"], ended);
    let said: Vec<(&str, &str)> = subs
        .iter()
        .map(|e| &e["event"])
        .filter(|e| e["item"]["type"] == "assistant_message" && e["timestamp"] == ended)
        .map(|e| {
            (
                e["id"].as_str().unwrap(),
                e["item"]["text"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(said, [("spawned-1", "child"), ("spawned-2", "grandchild")]);
    let opened: Vec<_> = subs
        .iter()
        .map(|e| &e["event"])
        .filter(|e| e["type"] == "upsert")
        .map(|e| (e["id"].as_str().unwrap(), e["toolCallId"].as_str().unwrap()))
        .collect();
    assert_eq!(
        opened,
        [
            ("spawned-1", "sa-1"),
            ("gone", "sa-1"),
            ("spawned-2", "sa-2")
        ]
    );
    std::fs::remove_file(log).ok();
}

/// A provider on the fixture that logs to its own file (through the launch
/// env, so parallel tests do not share it), with a configured id and env.
pub(crate) fn logged(id: &str, env: &[(&str, &str)]) -> (CodexProvider, std::path::PathBuf) {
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
    i.config = json!({ "featureValues": { "plan_mode": true }, "systemPrompt": "Be brief.",
        "daemonAppendSystemPrompt": "House rules." });
    i
}

#[tokio::test]
async fn plan_mode_ends_the_turn_with_a_deferred_approval_card() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let events = turn(&provider, plan_input("plan-a", "make a plan"), |_| {
        panic!("the plan card is not a turn permission")
    })
    .await;
    let cards: Vec<_> = events
        .iter()
        .filter(|e| e["type"] == "deferred_permission")
        .collect();
    assert_eq!(cards.len(), 1);
    let card = &cards[0]["request"];
    assert_eq!(card["kind"], "plan");
    assert_eq!(card["name"], "CodexPlanApproval");
    assert_eq!(card["input"]["plan"], "1. Do it\n2. Check it");
    assert_eq!(card["metadata"]["source"], "codex_plan_approval");
    assert_eq!(card["actions"][1]["id"], "implement");
    // Approval turns plan mode off and runs the implementation prompt.
    assert_eq!(cards[0]["featureValues"], json!({ "plan_mode": false }));
    let prompt = cards[0]["prompt"].as_str().unwrap();
    assert!(prompt.starts_with("The user approved the plan."));
    assert!(prompt.contains("1. Do it"));
    let deny = &cards[0]["onDeny"];
    assert_eq!(deny["name"], "plan_approval");
    assert_eq!(deny["metadata"]["approved"], false);
    assert_eq!(deny["callId"], card["id"]);
    // The plan renders only as the card, and the turn ends after it.
    assert!(!items(&events).iter().any(|r| r["detail"]["type"] == "plan"));
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let starts = turn_starts(&log);
    assert_eq!(starts.len(), 1);
    assert_eq!(starts[0]["collaborationMode"]["mode"], "plan");
    assert_eq!(
        starts[0]["collaborationMode"]["settings"]["developer_instructions"],
        "Plan first.\n\nBe brief.\n\nHouse rules."
    );
    let sent = starts[0]["developerInstructions"].as_str().unwrap();
    assert!(sent.starts_with("Be brief.\n\nHouse rules.\n\n"), "{sent}");
    // The follow-up turn the manager runs has plan mode off in its config.
    let mut next = plan_input("plan-a", prompt);
    next.config["featureValues"]["plan_mode"] = json!(false);
    let events = turn(&provider, next, |_| None).await;
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    assert_eq!(turn_starts(&log)[1]["collaborationMode"]["mode"], "default");
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn fast_mode_and_features_follow_the_model() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let mut fast = input("fast-a", "", "hello", Some("auto"));
    fast.model = Some("gpt-5-codex".into());
    fast.config = json!({ "featureValues": { "fast_mode": true } });
    turn(&provider, fast.clone(), |_| None).await;
    fast.model = Some("other-model".into());
    turn(&provider, fast, |_| None).await;
    let starts = turn_starts(&log);
    assert_eq!(starts[0]["serviceTier"], "fast");
    assert!(starts[1].get("serviceTier").is_none());

    let config = json!({ "model": "gpt-5", "featureValues": { "fast_mode": true } });
    let features = provider.features("fast-a", &config).unwrap();
    assert_eq!(features[0]["id"], "fast_mode");
    assert_eq!(features[0]["value"], true);
    assert_eq!(features[1]["id"], "plan_mode");
    assert_eq!(features[1]["value"], false);
    let other = provider
        .features("none", &json!({ "model": "llama" }))
        .unwrap();
    assert_eq!(other.as_array().unwrap().len(), 1);
    assert!(provider
        .check_feature(&json!({ "model": "llama" }), "fast_mode", &json!(true))
        .unwrap_err()
        .contains("not available for model 'llama'"));
    assert!(provider
        .check_feature(&config, "fast_mode", &json!(true))
        .is_ok());
    assert!(provider
        .check_feature(&config, "nope", &json!(true))
        .is_err());
    let draft = provider
        .draft_features("/", &config)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(draft, features);
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn steer_reaches_the_running_turn() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let provider = Arc::new(provider);
    assert!(provider.supports_steer());
    // No session yet: the manager falls back to interrupt-and-queue.
    assert!(!provider
        .steer("steer-a", "x".into(), vec![], None, true)
        .await
        .unwrap());
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel) = watch::channel(false);
    let handle =
        tokio::spawn(provider.run_turn(input("steer-a", "", "steer me", None), tx, cancel));
    // Wait for the turn to start.
    let mut events = Vec::new();
    while provider
        .sessions
        .lock()
        .unwrap()
        .get("steer-a")
        .map_or(true, |s| s.active_turn.lock().unwrap().is_none())
    {
        if let Ok(Some(ProviderEvent::Stream(e))) =
            tokio::time::timeout(Duration::from_millis(50), rx.recv()).await
        {
            events.push(e);
        }
    }
    // Slash commands are not steered.
    assert!(!provider
        .steer("steer-a", "/compact".into(), vec![], None, true)
        .await
        .unwrap());
    // They run beside the turn.
    assert!(provider.out_of_band("steer-a", "/review").is_none());
    let goal = provider.out_of_band("steer-a", "/goal ship it").unwrap();
    assert_eq!(
        goal.await.unwrap()[0]["item"]["text"],
        "Goal set: ship it\n\n"
    );
    let compacted = provider.out_of_band("steer-a", "/compact").unwrap();
    assert_eq!(compacted.await.unwrap(), Vec::<Value>::new());
    assert!(provider
        .steer(
            "steer-a",
            "also this".into(),
            vec![],
            Some("steer-msg".into()),
            true
        )
        .await
        .unwrap());
    events.extend(collect(&mut rx, |_| None).await);
    handle.await.unwrap();
    let text: String = items(&events)
        .iter()
        .filter(|i| i["type"] == "assistant_message")
        .map(|i| i["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(text, "steered=also this");
    let compactions = items(&events)
        .into_iter()
        .filter(|i| i["type"] == "compaction");
    assert_eq!(compactions.count(), 2);
    assert!(!frames(&log).iter().any(|f| f["method"] == "turn/interrupt"));
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let steer = frames(&log)
        .into_iter()
        .find(|f| f["method"] == "turn/steer")
        .unwrap();
    assert_eq!(steer["params"]["expectedTurnId"], "turn-1");
    assert_eq!(steer["params"]["threadId"], "thread-new");
    // The steered prompt is a rewind target: it rewinds with the turn it joined.
    assert_eq!(steer["params"]["clientUserMessageId"], "steer-msg");
    assert_eq!(
        provider
            .turns
            .lock()
            .unwrap()
            .get("steer-msg")
            .map(String::as_str),
        Some("turn-1")
    );
    // The turn is over: nothing to steer.
    assert!(!provider
        .steer("steer-a", "late".into(), vec![], None, true)
        .await
        .unwrap());
    assert!(steer_rejected("expected active turn id `a` but found `b`"));
    assert!(steer_rejected("no active turn to steer"));
    assert!(!steer_rejected("timed out"));
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn goals_follow_the_codex_version() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let list = provider.list_commands(None, "/", json!({})).await.unwrap();
    assert!(list.as_array().unwrap().iter().any(|c| c["name"] == "goal"));
    for (prompt, reply) in [
        ("/goal ship it", "Goal set: ship it\n\n"),
        ("/goal pause", "Goal paused.\n\n"),
        ("/goal resume", "Goal resumed.\n\n"),
        ("/goal clear", "Goal cleared.\n\n"),
        ("/goal", "Usage: /goal <objective>|pause|resume|clear\n\n"),
    ] {
        let events = turn(&provider, input("goal-a", "", prompt, None), |_| None).await;
        assert_eq!(items(&events)[0]["text"], reply, "{prompt}");
        assert_eq!(events.last().unwrap()["type"], "turn_completed");
    }
    let sets: Vec<Value> = frames(&log)
        .into_iter()
        .filter(|f| {
            f["method"]
                .as_str()
                .is_some_and(|m| m.starts_with("thread/goal/"))
        })
        .map(|f| json!([f["method"], f["params"]]))
        .collect();
    assert_eq!(
        sets,
        vec![
            json!(["thread/goal/set", { "threadId": "thread-new", "objective": "ship it", "status": "active" }]),
            json!(["thread/goal/set", { "threadId": "thread-new", "status": "paused" }]),
            json!(["thread/goal/set", { "threadId": "thread-new", "status": "active" }]),
            json!(["thread/goal/clear", { "threadId": "thread-new" }]),
        ]
    );
    assert!(turn_starts(&log).is_empty());
    let _ = std::fs::remove_file(&log);

    // Older binaries: no `--enable goals`, no /goal (it goes to Codex as text).
    let (old, log) = logged("codex", &[("FAKE_CODEX_VERSION", "0.127.9")]);
    let list = old.list_commands(None, "/", json!({})).await.unwrap();
    assert!(!list.as_array().unwrap().iter().any(|c| c["name"] == "goal"));
    turn(&old, input("goal-b", "", "/goal x", None), |_| None).await;
    assert_eq!(turn_starts(&log).len(), 1);
    let _ = std::fs::remove_file(&log);

    assert!(commands::version_at_least(
        "codex-cli 0.128.0",
        GOALS_MIN_VERSION
    ));
    assert!(commands::version_at_least("v1.0.0-beta", GOALS_MIN_VERSION));
    assert!(!commands::version_at_least(
        "codex-cli 0.99.1",
        GOALS_MIN_VERSION
    ));
    assert!(!commands::version_at_least("unknown", GOALS_MIN_VERSION));
}

#[tokio::test]
async fn rewind_forks_and_rolls_back_the_thread() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    assert_eq!(provider.capabilities()["supportsRewindConversation"], true);
    // Legacy history, no live session: fork, then roll back from the target on.
    provider
        .rewind("rw-legacy", "u1", "conversation", &TurnInput::default())
        .await
        .unwrap();
    assert_eq!(
        provider.session_after_rewind("rw-legacy").as_deref(),
        Some("fork-of-rw-legacy")
    );
    assert_eq!(provider.session_after_rewind("rw-legacy"), None);
    let all = frames(&log);
    let fork = all.iter().find(|f| f["method"] == "thread/fork").unwrap();
    assert_eq!(fork["params"]["threadId"], "rw-legacy");
    assert!(fork["params"].get("beforeTurnId").is_none());
    let rollback = all
        .iter()
        .find(|f| f["method"] == "thread/rollback")
        .unwrap();
    assert_eq!(
        rollback["params"],
        json!({ "threadId": "fork-of-rw-legacy", "numTurns": 2 })
    );

    // A live agent on a paginated thread, targeted by the client message id of
    // the prompt that started turn t2 (recorded from turn/start).
    let mut live = input("rw-agent", "rw-paged", "hello", None);
    live.message_id = Some("client-1".into());
    turn(&provider, live, |_| None).await;
    provider
        .turns
        .lock()
        .unwrap()
        .insert("client-1".into(), "t2".into());
    let target = TurnInput {
        cwd: "/work/rw".into(),
        model: Some("gpt-5.2".into()),
        config: json!({ "featureValues": { "fast_mode": true } }),
        ..TurnInput::default()
    };
    provider
        .rewind("rw-paged", "client-1", "conversation", &target)
        .await
        .unwrap();
    assert_eq!(
        provider.session_after_rewind("rw-paged").as_deref(),
        Some("fork-of-rw-paged")
    );
    let fork = frames(&log)
        .into_iter()
        .rfind(|f| f["method"] == "thread/fork")
        .unwrap();
    assert_eq!(fork["params"]["beforeTurnId"], "t2");
    // The fork runs where and as the agent does.
    assert_eq!(fork["params"]["cwd"], "/work/rw");
    assert_eq!(fork["params"]["model"], "gpt-5.2");
    assert_eq!(fork["params"]["serviceTier"], "fast");
    // The agent's next turn runs on the fork.
    turn(
        &provider,
        input("rw-agent", "rw-paged", "again", None),
        |_| None,
    )
    .await;
    assert_eq!(
        turn_starts(&log).last().unwrap()["threadId"],
        "fork-of-rw-paged"
    );

    let missing = provider
        .rewind("rw-legacy", "nope", "conversation", &TurnInput::default())
        .await;
    assert!(missing
        .unwrap_err()
        .contains("could not find user message nope"));
    assert!(provider
        .rewind("rw-legacy", "u1", "files", &TurnInput::default())
        .await
        .is_err());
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
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    assert!(env["env"]["FROGG_AGENT_ID"].is_string());
    assert_eq!(env["env"]["FROGG_AGENT_CWD"], json!(cwd));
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
    assert_eq!(names, vec!["compact", "goal", "prompts:greet", "review"]);
    let greet = &list[2];
    assert_eq!(greet["argumentHint"], "NAME");
    assert_eq!(list[3]["kind"], "skill");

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

#[tokio::test]
async fn a_thread_that_cannot_be_resumed_fails_the_turn() {
    if !has_python() {
        eprintln!("python3 missing; skipping");
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let started = || {
        let all = frames(&log);
        all.iter().any(|f| f["method"] == "thread/start")
    };
    let events = turn(&provider, input("a", "thread-gone", "hi", None), |_| None).await;
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["type"], "turn_failed");
    assert_eq!(
        events[0]["error"],
        "Failed to resume Codex thread thread-gone: no rollout found"
    );
    // Archived in Codex: brought back, also when something else already did.
    for (agent, thread) in [("b", "thread-archived"), ("c", "thread-archived-raced")] {
        let events = turn(&provider, input(agent, thread, "hi", None), |_| None).await;
        assert_eq!(events[0]["sessionId"], thread);
        assert_eq!(events.last().unwrap()["type"], "turn_completed");
    }
    assert!(!started());
    // An id Codex reported is resumed even when it looks like one the manager made up.
    let id = uuid::Uuid::new_v4().to_string();
    let mut reported = input("d", &id, "hi", None);
    reported.persistence = Some(json!({ "sessionId": id, "nativeHandle": id }));
    let events = turn(&provider, reported, |_| None).await;
    assert_eq!(events[0]["type"], "turn_failed");
    assert!(!started());
    let _ = std::fs::remove_file(&log);
}

fn text_of(events: &[Value]) -> String {
    let rows = items(events);
    let texts = rows.iter().filter(|r| r["type"] == "assistant_message");
    texts.map(|r| r["text"].as_str().unwrap()).collect()
}

fn ends(events: &[Value]) -> usize {
    let is_end = |e: &&Value| crate::agents::provider::is_terminal(e);
    events.iter().filter(is_end).count()
}

#[tokio::test]
async fn another_turn_ending_does_not_end_this_one() {
    if !has_python() {
        eprintln!("python3 missing; skipping");
        return;
    }
    // Nobody reads between turns: what Codex did meanwhile is still queued.
    let (provider, log) = logged("codex", &[]);
    turn(&provider, input("a", "", "then-auto", None), |_| None).await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    let events = turn(&provider, input("a", "", "hello", None), |_| None).await;
    assert_eq!(text_of(&events), "by itselfHello!");
    assert_eq!(ends(&events), 1);
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    // A prompt Codex added to the turn it was running ends with that turn.
    let events = turn(&provider, input("a", "", "joins", None), |_| None).await;
    assert_eq!(text_of(&events), "joined");
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn work_between_turns_is_reported_and_its_questions_answered() {
    if !has_python() {
        eprintln!("python3 missing; skipping");
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let (sink, mut background) = mpsc::unbounded_channel();
    provider.watch_background(sink);
    let mut next = async || {
        let next = tokio::time::timeout(Duration::from_secs(10), background.recv());
        match next.await.expect("nothing reported").unwrap() {
            Background::Turn { events, cancel, .. } => (events, cancel),
            Background::Event { event, .. } => panic!("{event}"),
        }
    };
    let allow = |_| Some(json!({ "behavior": "allow" }));

    let events = turn(&provider, input("a", "", "then-auto", None), |_| None).await;
    assert_eq!(text_of(&events), "Hello!");
    let (mut events, _cancel) = next().await;
    let events = collect(&mut events, |_| None).await;
    assert_eq!(events[0]["type"], "turn_started");
    assert_eq!(text_of(&events), "by itself");
    assert_eq!(ends(&events), 1);

    turn(&provider, input("a", "", "then-ask", None), |_| None).await;
    let (mut events, _cancel) = next().await;
    let events = collect(&mut events, allow).await;
    assert_eq!(text_of(&events), "accept");

    // Asked by a sub-agent outside any turn; refused this time.
    turn(&provider, input("a", "", "then-child-ask", None), |_| None).await;
    let (mut events, _cancel) = next().await;
    let deny = |_| Some(json!({ "behavior": "deny" }));
    let events = collect(&mut events, deny).await;
    assert_eq!(items(&events)[0]["metadata"]["denied"], true);
    assert_eq!(events.last().unwrap()["type"], "turn_completed");

    // Interrupted, and the next turn is an ordinary one.
    turn(&provider, input("a", "", "then-hang", None), |_| None).await;
    let (mut events, cancel) = next().await;
    cancel.send(true).unwrap();
    let events = collect(&mut events, |_| None).await;
    assert_eq!(events.last().unwrap()["type"], "turn_canceled");
    let events = turn(&provider, input("a", "", "hello", None), |_| None).await;
    assert_eq!(text_of(&events), "Hello!");
    let answers: Vec<Value> = frames(&log)
        .iter()
        .filter(|f| f["id"] == 901 || f["id"] == 902)
        .map(|f| f["result"]["decision"].clone())
        .collect();
    assert_eq!(answers, ["accept", "decline"]);

    // The app-server goes with its session.
    let session = Arc::downgrade(provider.sessions.lock().unwrap().get("a").unwrap());
    drop(provider);
    for _ in 0..100 {
        if session.upgrade().is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(session.upgrade().is_none());
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn a_dead_app_server_is_replaced_and_the_thread_resumed() {
    if !has_python() {
        eprintln!("python3 missing; skipping");
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let last = |events: &[Value]| events.last().unwrap()["type"].clone();
    let send = |prompt: &str| {
        turn(&provider, input("a", "thread-known", prompt, None), |_| {
            None
        })
    };
    let resumes = || {
        let all = frames(&log);
        let count = |m: &str| all.iter().filter(|f| f["method"] == m).count();
        assert_eq!(count("thread/start"), 0, "the conversation was lost");
        assert_eq!(count("initialize"), count("thread/resume"));
        count("thread/resume")
    };

    // It exits while the chat is idle: the next message works, on the same thread.
    assert_eq!(last(&send("exit-idle").await), "turn_completed");
    for _ in 0..250 {
        if provider.process_id("a").is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(provider.process_id("a"), None);
    let events = send("hello").await;
    assert_eq!(events[0]["sessionId"], "thread-known");
    assert_eq!(last(&events), "turn_completed");
    assert_eq!(resumes(), 2);

    // A refused turn keeps the process.
    let pid = provider.process_id("a");
    assert!(pid.is_some());
    assert_eq!(last(&send("refuse").await), "turn_failed");
    assert_eq!(provider.process_id("a"), pid);

    // It exits on turn/start: that turn fails, the next one works.
    assert_eq!(last(&send("exit-start").await), "turn_failed");
    assert_eq!(last(&send("hello").await), "turn_completed");
    assert_eq!(resumes(), 3);
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn a_compaction_can_be_stopped() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[("FAKE_CODEX_COMPACT", "slow")]);
    let (tx, mut rx) = mpsc::channel(64);
    let (cancel_tx, cancel) = watch::channel(false);
    let compaction = input("compact-a", "", "/compact", None);
    let handle = tokio::spawn(provider.run_turn(compaction, tx, cancel));
    let mut asked = 0;
    let events = collect(&mut rx, |_| {
        asked += 1;
        let cancel_tx = cancel_tx.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            cancel_tx.send(true).unwrap();
        });
        Some(json!({ "behavior": "allow" }))
    });
    let events = events.await;
    handle.await.unwrap();
    assert_eq!(asked, 1);
    assert_eq!(events.last().unwrap()["type"], "turn_canceled");
    assert!(frames(&log).iter().any(|f| f["method"] == "turn/interrupt"));
    // Its end does not count for the next turn.
    let events = turn(&provider, input("compact-a", "", "hello", None), |_| None).await;
    let texts = items(&events);
    assert!(texts.iter().any(|i| i["type"] == "assistant_message"));
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
}

#[tokio::test]
async fn archiving_a_chat_archives_its_thread() {
    if !has_python() {
        return;
    }
    let (provider, log) = logged("codex", &[]);
    let thread = json!({ "sessionId": "thread-x", "nativeHandle": "thread-x" });
    let asked = || {
        let all = frames(&log).into_iter();
        all.filter(|f| f["params"]["threadId"] == "thread-x")
            .map(|f| f["method"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let set = |archived| provider.archive_native(thread.clone(), archived).unwrap();
    set(true).await.unwrap();
    set(false).await.unwrap();
    assert_eq!(asked(), ["thread/archive", "thread/unarchive"]);
    // Already active, and lost altogether.
    let active = json!({ "sessionId": "thread-archived-raced" });
    provider
        .archive_native(active, false)
        .unwrap()
        .await
        .unwrap();
    let nowhere = json!({ "sessionId": "gone" });
    let failed = provider.archive_native(nowhere, false).unwrap().await;
    assert!(failed.unwrap_err().contains("no archived rollout found"));
}

#[tokio::test]
async fn a_side_chat_forks_the_whole_thread_and_deletes_its_rollout() {
    let home = std::env::temp_dir().join(format!("fake-codex-home-{}", uuid::Uuid::new_v4()));
    let (provider, log) = logged("codex", &[("CODEX_HOME", home.to_str().unwrap())]);
    let mut agent = input("side", "rw-legacy", "", None);
    agent.persistence = Some(json!({ "sessionId": "rw-legacy", "nativeHandle": "rw-legacy" }));
    let handle = provider.fork(&agent).await.unwrap();
    assert_eq!(handle["nativeHandle"], "fork-of-rw-legacy");
    let all = frames(&log);
    let fork = all.iter().find(|f| f["method"] == "thread/fork").unwrap();
    assert_eq!(fork["params"]["threadId"], "rw-legacy");
    assert!(all.iter().all(|f| f["method"] != "thread/rollback"));

    let day = home.join("sessions/2026/12/29");
    std::fs::create_dir_all(&day).unwrap();
    let (own, other) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let file = |id: &uuid::Uuid| day.join(format!("rollout-2026-12-29T03-02-00-{id}.jsonl"));
    std::fs::write(file(&own), "{}").unwrap();
    std::fs::write(file(&other), "{}").unwrap();
    let forget = provider.forget(json!({ "sessionId": own.to_string() }));
    forget.await.unwrap();
    assert!(!file(&own).exists() && file(&other).exists());
    std::fs::remove_dir_all(home).ok();
}

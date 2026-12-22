use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, watch};

use super::mapper::{self, Action, Translator};
use super::*;

fn launch() -> OpenCodeLaunch {
    OpenCodeLaunch {
        command: "python3".into(),
        args: vec![format!(
            "{}/tests/fixtures/opencode/fake-opencode.py",
            env!("CARGO_MANIFEST_DIR")
        )],
        home: std::env::temp_dir().join("frogg-rs-opencode-test"),
        env: Vec::new(),
        frogg_home: None,
    }
}

/// The server for OpenCode's own sign-in.
async fn own_server(provider: &OpenCodeProvider) -> Option<Arc<Server>> {
    let slot = provider
        .servers
        .slots
        .lock()
        .unwrap()
        .get(&Vec::new())
        .cloned();
    slot?.lock().await.clone()
}

fn input(agent: &str, session: &str, prompt: &str) -> TurnInput {
    TurnInput {
        agent_id: agent.into(),
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        prompt: prompt.into(),
        session_id: session.into(),
        model: Some("anthropic/claude-test".into()),
        mode_id: Some("build".into()),
        thinking_option_id: Some("high".into()),
        provider_options: None,
        provider_account_id: None,
        persistence: None,
        config: json!({}),
        ..Default::default()
    }
}

/// Runs a turn, answering each permission with `answer`, optionally canceling
/// once the turn is under way.
async fn turn(
    provider: &OpenCodeProvider,
    input: TurnInput,
    answer: Option<Value>,
    cancel_after: Option<Duration>,
) -> Vec<Value> {
    let (tx, mut rx) = mpsc::channel(64);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let run = provider.run_turn(input, tx, cancel_rx);
    let collect = async {
        let mut events = Vec::new();
        while let Some(e) = rx.recv().await {
            match e {
                ProviderEvent::Stream(v) => {
                    let done = crate::agents::provider::is_terminal(&v);
                    events.push(v);
                    if done {
                        break;
                    }
                }
                ProviderEvent::Permission { request, reply } => {
                    events.push(json!({ "type": "permission", "request": request }));
                    let _ = reply.send(answer.clone().unwrap_or(json!({ "behavior": "deny" })));
                }
                ProviderEvent::DeferredPermission { .. } => {}
            }
        }
        events
    };
    let canceler = async {
        if let Some(d) = cancel_after {
            tokio::time::sleep(d).await;
            let _ = cancel_tx.send(true);
        }
        std::future::pending::<()>().await;
    };
    let work = async {
        tokio::select! {
            (_, events) = futures_join(run, collect) => events,
            _ = canceler => unreachable!(),
        }
    };
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .expect("turn timed out")
}

async fn futures_join<A: std::future::Future, B: std::future::Future>(
    a: A,
    b: B,
) -> (A::Output, B::Output) {
    tokio::join!(a, b)
}

fn items(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e["type"] == "timeline")
        .map(|e| e["item"].clone())
        .collect()
}

fn last(events: &[Value]) -> &Value {
    events.last().expect("no events")
}

#[tokio::test]
async fn runs_a_turn_and_resumes_its_session() {
    let log = std::env::temp_dir().join(format!("fake-opencode-{}.log", uuid::Uuid::new_v4()));
    std::env::set_var("FAKE_OPENCODE_LOG", &log);
    // Its own home: every fake server numbers its sessions alike.
    let mut own = launch();
    own.home = std::env::temp_dir().join(format!("fake-opencode-{}", uuid::Uuid::new_v4()));
    let home = own.home.clone();
    let provider = OpenCodeProvider::new(own);
    // Reads the context windows, which a turn does beside its work.
    provider.models("").await.unwrap();
    let events = turn(&provider, input("a1", "made-up-uuid", "hello"), None, None).await;

    let started = events
        .iter()
        .find(|e| e["type"] == "thread_started")
        .unwrap();
    let session = started["sessionId"].as_str().unwrap().to_string();
    assert!(session.starts_with("ses_"));
    let bound = home.join(format!("agent-env/{session}.json"));
    let bound: Value = serde_json::from_str(&std::fs::read_to_string(bound).unwrap()).unwrap();
    assert_eq!(bound["FROGG_AGENT_ID"], "a1");
    let _ = std::fs::remove_dir_all(&home);
    let items = items(&events);
    let text: String = items
        .iter()
        .filter(|i| i["type"] == "assistant_message")
        .map(|i| i["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "Hello there");
    let tool = items.iter().find(|i| i["type"] == "tool_call").unwrap();
    assert_eq!(tool["callId"], "call_1");
    assert_eq!(tool["status"], "completed");
    assert_eq!(tool["detail"]["type"], "shell");
    assert_eq!(tool["detail"]["command"], "ls");
    assert!(events.iter().any(|e| e["type"] == "usage_updated"));
    let done = last(&events);
    assert_eq!(done["type"], "turn_completed");
    assert_eq!(done["usage"]["inputTokens"], 10.0);
    assert_eq!(done["usage"]["contextWindowUsedTokens"], 17.0);
    assert_eq!(done["usage"]["contextWindowMaxTokens"], 200000.0);

    // The prompt carried model, agent and variant.
    let entries: Vec<Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let prompt = entries
        .iter()
        .find(|e| e["path"].as_str().unwrap().ends_with("/prompt_async"))
        .unwrap();
    assert_eq!(
        prompt["body"]["model"],
        json!({ "providerID": "anthropic", "modelID": "claude-test" })
    );
    assert_eq!(prompt["body"]["agent"], "build");
    assert_eq!(prompt["body"]["variant"], "high");
    assert!(prompt["directory"].is_string());

    // Another agent given the stored id resumes it instead of creating one.
    let events = turn(&provider, input("a2", &session, "again"), None, None).await;
    let started = events
        .iter()
        .find(|e| e["type"] == "thread_started")
        .unwrap();
    assert_eq!(started["sessionId"], session.as_str());
    assert_eq!(last(&events)["type"], "turn_completed");

    // History replays the stored messages.
    let history = provider
        .load_history(json!({ "provider": "opencode", "sessionId": session }))
        .await
        .unwrap();
    let kinds: Vec<&str> = history
        .iter()
        .map(|i| i["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_message",
            "assistant_message",
            "tool_call",
            "user_message",
            "assistant_message"
        ]
    );
    assert_eq!(history[0]["text"], "hello");
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn permissions_round_trip() {
    let provider = OpenCodeProvider::new(launch());
    let allow = json!({ "behavior": "allow", "selectedActionId": "allow_always" });
    let events = turn(&provider, input("p1", "", "perm"), Some(allow), None).await;
    let asked = events.iter().find(|e| e["type"] == "permission").unwrap();
    assert_eq!(asked["request"]["title"], "Run shell command");
    assert_eq!(asked["request"]["detail"]["command"], "rm -rf build");
    assert_eq!(asked["request"]["description"], "Scope: rm *");
    assert!(items(&events).iter().any(
        |i| i["type"] == "assistant_message" && i["text"].as_str().unwrap().contains("always")
    ));
    assert_eq!(last(&events)["type"], "turn_completed");

    let deny = json!({ "behavior": "deny", "message": "no" });
    let events = turn(&provider, input("p2", "", "perm"), Some(deny), None).await;
    let tool = items(&events)
        .into_iter()
        .find(|i| i["type"] == "tool_call")
        .unwrap();
    assert_eq!(tool["status"], "failed");
}

#[tokio::test]
async fn questions_reply_with_answers() {
    let provider = OpenCodeProvider::new(launch());
    let answer =
        json!({ "behavior": "allow", "updatedInput": { "answers": { "Colour": "Blue" } } });
    let events = turn(&provider, input("q1", "", "ask"), Some(answer), None).await;
    let asked = events.iter().find(|e| e["type"] == "permission").unwrap();
    assert_eq!(asked["request"]["kind"], "question");
    assert_eq!(
        asked["request"]["input"]["questions"][0]["header"],
        "Colour"
    );
    let text: String = items(&events)
        .iter()
        .filter(|i| i["type"] == "assistant_message")
        .map(|i| i["text"].as_str().unwrap().to_string())
        .collect();
    assert!(text.contains("[[\"Blue\"]]"), "{text}");
}

#[tokio::test]
async fn errors_fail_the_turn() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("f1", "", "fail"), None, None).await;
    let done = last(&events);
    assert_eq!(done["type"], "turn_failed");
    assert_eq!(done["error"], "bad key");
}

#[tokio::test]
async fn cancel_aborts_the_session() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(
        &provider,
        input("c1", "", "hang"),
        None,
        Some(Duration::from_millis(1500)),
    )
    .await;
    assert_eq!(last(&events)["type"], "turn_canceled");
}

#[tokio::test]
async fn missing_binary_fails_the_turn() {
    let provider = OpenCodeProvider::new(OpenCodeLaunch {
        command: "/nonexistent/opencode".into(),
        args: Vec::new(),
        home: std::env::temp_dir(),
        env: Vec::new(),
        frogg_home: None,
    });
    let events = turn(&provider, input("m1", "", "hello"), None, None).await;
    assert_eq!(last(&events)["type"], "turn_failed");
}

#[test]
fn a_prompt_carries_every_part_of_the_system_prompt() {
    let input = TurnInput {
        prompt: "hi".into(),
        output_schema: Some(json!({ "type": "object" })),
        config: json!({ "systemPrompt": " Be brief. ", "daemonAppendSystemPrompt": "House rules." }),
        ..Default::default()
    };
    let body = prompt_body(&input);
    let system = body["system"].as_str().unwrap();
    assert!(
        system.starts_with("Be brief.\n\nHouse rules.\n\n"),
        "{system}"
    );
    let format = json!({ "type": "json_schema", "schema": { "type": "object" } });
    assert_eq!(body["format"], format);
}

#[test]
fn event_records_survive_any_chunking() {
    let stream =
        "data: {\"t\":\"h\u{e9}llo \u{1f438}\"}\r\n\r\n: ping\n\ndata: {\"n\":\ndata: 2}\n\n";
    let expected = [json!({ "t": "h\u{e9}llo \u{1f438}" }), json!({ "n": 2 })];
    for size in 1..=stream.len() {
        let mut records = SseRecords::default();
        let chunks = stream.as_bytes().chunks(size);
        let got: Vec<Value> = chunks.flat_map(|c| records.push(c)).collect();
        assert_eq!(got, expected, "chunks of {size}");
    }
}

#[test]
fn translator_materializes_deltas_once() {
    let mut t = Translator::new("s");
    let stream = |actions: Vec<Action>| -> Vec<Value> {
        actions
            .into_iter()
            .filter_map(|a| match a {
                Action::Stream(v) => Some(v),
                Action::Permission(_) => None,
            })
            .collect()
    };
    let ev = |kind: &str, props: Value| json!({ "type": kind, "properties": props });
    stream(t.translate(&ev(
        "message.updated",
        json!({ "info": { "id": "m", "sessionID": "s", "role": "assistant" } }),
    )));
    let a = stream(t.translate(&ev(
        "message.part.delta",
        json!({ "sessionID": "s", "messageID": "m", "partID": "p", "field": "text", "delta": "Hel" }),
    )));
    assert_eq!(a[0]["item"]["text"], "Hel");
    // The final part emits only the unseen suffix, then later deltas are dropped.
    let b = stream(t.translate(&ev(
        "message.part.updated",
        json!({ "part": { "id": "p", "sessionID": "s", "messageID": "m", "type": "text",
                          "text": "Hello", "time": { "end": 1 } } }),
    )));
    assert_eq!(b[0]["item"]["text"], "lo");
    let c = stream(t.translate(&ev(
        "message.part.delta",
        json!({ "sessionID": "s", "messageID": "m", "partID": "p", "field": "text", "delta": "x" }),
    )));
    assert!(c.is_empty());
    // Reasoning, retry, other sessions and aborts.
    let r = stream(t.translate(&ev(
        "message.part.delta",
        json!({ "sessionID": "s", "messageID": "m", "partID": "r", "field": "reasoning", "delta": "hmm" }),
    )));
    assert_eq!(r[0]["item"], json!({ "type": "reasoning", "text": "hmm" }));
    let retry = stream(t.translate(&ev(
        "session.status",
        json!({ "sessionID": "s", "status": { "type": "retry", "attempt": 2, "message": "busy" } }),
    )));
    assert_eq!(
        retry[0]["item"]["message"],
        "Provider retry (attempt 2): busy"
    );
    assert!(t
        .translate(&ev("session.idle", json!({ "sessionID": "other" })))
        .is_empty());
    let aborted = stream(t.translate(&ev(
        "session.error",
        json!({ "sessionID": "s", "error": { "name": "MessageAbortedError" } }),
    )));
    assert_eq!(aborted[0]["type"], "turn_canceled");
    let todo = stream(t.translate(&ev(
        "todo.updated",
        json!({ "sessionID": "s", "todos": [{ "content": "a", "status": "in_progress" }] }),
    )));
    assert_eq!(todo[0]["item"]["items"][0]["status"], "in_progress");
}

#[test]
fn tool_details_and_titles() {
    let read = mapper::tool_call(&json!({ "id": "x", "callID": "c", "tool": "read",
        "state": { "status": "running", "input": { "filePath": "/a.rs" } } }))
    .unwrap();
    assert_eq!(
        read["detail"],
        json!({ "type": "read", "filePath": "/a.rs" })
    );
    assert_eq!(read["status"], "running");
    let failed = mapper::tool_call(&json!({ "id": "x", "tool": "edit",
        "state": { "status": "error", "error": "boom", "input": { "filePath": "/a", "oldString": "1", "newString": "2" } } }))
    .unwrap();
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["detail"]["type"], "edit");
    assert_eq!(
        mapper::permission_title("external_directory"),
        "Access external directory"
    );
    assert_eq!(mapper::permission_title("web-fetch_tool"), "Web Fetch Tool");
    assert_eq!(
        mapper::permission_reply(&json!({ "behavior": "allow", "selectedActionId": "allow_once" })),
        "once"
    );
}

fn texts(events: &[Value]) -> String {
    items(events)
        .iter()
        .filter(|i| i["type"] == "assistant_message")
        .map(|i| i["text"].as_str().unwrap_or("").to_string())
        .collect()
}

#[tokio::test]
async fn images_go_as_file_parts() {
    let provider = OpenCodeProvider::new(launch());
    let mut turn_input = input("f1", "", "files");
    turn_input.images = vec![crate::agents::provider::ImageInput {
        data: "AAAA".into(),
        mime_type: "image/png".into(),
        path: None,
    }];
    let events = turn(&provider, turn_input, None, None).await;
    assert_eq!(texts(&events), "files text,file:image/png");
    assert_eq!(
        file_part(2, "image/png", "data:image/jpeg;base64,BBBB"),
        json!({ "type": "file", "mime": "image/jpeg", "filename": "attachment-2.jpg",
                "url": "data:image/jpeg;base64,BBBB" })
    );
}

#[tokio::test]
async fn registers_mcp_servers_once() {
    let provider = OpenCodeProvider::new(launch());
    let mut turn_input = input("mcp1", "", "mcp");
    turn_input.mcp_servers = Some(json!({
        "frogg": { "type": "http", "url": "http://127.0.0.1:1/mcp", "headers": { "Authorization": "Bearer t" } },
        "local": { "type": "stdio", "command": "srv", "args": ["-v"] },
    }));
    let events = turn(&provider, turn_input.clone(), None, None).await;
    assert_eq!(texts(&events), "mcp frogg,local");
    assert_eq!(
        mcp_config(
            &json!({ "type": "stdio", "command": "srv", "args": ["-v"], "env": { "A": "1" } })
        ),
        json!({ "type": "local", "command": ["srv", "-v"], "environment": { "A": "1" }, "enabled": true })
    );
    let server = own_server(&provider).await.unwrap();
    assert!(server.mcp_agents.lock().unwrap().contains("mcp1"));
}

#[tokio::test]
async fn lists_and_runs_slash_commands() {
    let provider = OpenCodeProvider::new(launch());
    // A draft without a model lists nothing.
    assert_eq!(
        provider
            .list_commands(None, "/tmp", json!({}))
            .await
            .unwrap(),
        json!([])
    );
    let commands = provider
        .list_commands(
            Some("c1"),
            &std::env::temp_dir().to_string_lossy(),
            json!({}),
        )
        .await
        .unwrap();
    let names: Vec<&str> = commands
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["compact", "summarize", "init", "tidy"]);
    assert_eq!(commands[2]["argumentHint"], "$ARGUMENTS");
    assert_eq!(commands[3]["kind"], "skill");

    let events = turn(&provider, input("c1", "", "/init  now please"), None, None).await;
    assert_eq!(texts(&events), "command init now please");
    assert_eq!(last(&events)["type"], "turn_completed");

    // An unknown command is a plain prompt.
    let events = turn(&provider, input("c1", "", "/nope"), None, None).await;
    assert_eq!(texts(&events), "ok");

    // /compact summarizes; the summary text is not shown.
    let events = turn(&provider, input("c1", "", "/compact"), None, None).await;
    assert_eq!(texts(&events), "");
    assert!(items(&events)
        .iter()
        .any(|i| i["type"] == "compaction" && i["status"] == "completed"));
    assert_eq!(last(&events)["type"], "turn_completed");
    assert_eq!(parse_slash_command("/a/b"), None);
    assert_eq!(parse_slash_command(" /x "), Some(("x".into(), "".into())));
}

#[tokio::test]
async fn models_and_modes_come_from_the_server() {
    let provider = OpenCodeProvider::new(launch());
    assert_eq!(provider.modes()[0]["id"], "build");
    let models = provider.models("").await.unwrap();
    assert_eq!(
        models,
        json!([{
            "provider": "opencode",
            "id": "anthropic/claude-test",
            "label": "Claude Test",
            "description": "Anthropic - claude",
            "metadata": {
                "providerId": "anthropic", "providerName": "Anthropic", "modelId": "claude-test",
                "family": "claude", "contextWindowMaxTokens": 200000.0,
                "limit": { "context": 200000, "output": 8000 },
            },
            "thinkingOptions": [
                { "id": "default", "label": "Default", "isDefault": true },
                { "id": "high", "label": "high" },
                { "id": "max", "label": "max" },
            ],
            "defaultThinkingOptionId": "default",
        }])
    );
    let ids: Vec<Value> = provider
        .modes()
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].clone())
        .collect();
    assert_eq!(ids, [json!("build"), json!("plan"), json!("review")]);
    assert_eq!(provider.modes()[2]["description"], "Reviews code");
    assert!(server_models("opencode", &json!({ "all": [], "connected": [] })).is_err());
}

#[tokio::test]
async fn spec_id_and_env_reach_events_and_server() {
    let log = std::env::temp_dir().join(format!("fake-opencode-spec-{}.log", uuid::Uuid::new_v4()));
    let spec = crate::agents::provider::ProviderSpec {
        id: "oc-work".into(),
        extends: "opencode".into(),
        command: Some(vec![launch().command, launch().args[0].clone()]),
        env: [(
            "FAKE_OPENCODE_LOG".to_string(),
            log.to_string_lossy().into_owned(),
        )]
        .into(),
        ..Default::default()
    };
    let provider = OpenCodeProvider::from_spec(&spec);
    assert_eq!(provider.id(), "oc-work");
    let events = turn(&provider, input("s1", "", "hello"), None, None).await;
    assert!(
        events.iter().all(|e| e["provider"] == "oc-work"),
        "{events:#?}"
    );
    assert!(std::fs::read_to_string(&log)
        .unwrap()
        .contains("prompt_async"));
    let _ = std::fs::remove_file(&log);
}

#[tokio::test]
async fn task_tools_link_their_child_session() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("t1", "", "task"), None, None).await;
    let tasks: Vec<Value> = items(&events)
        .into_iter()
        .filter(|i| i["callId"] == "call_task")
        .collect();
    assert_eq!(tasks.len(), 3, "{tasks:#?}");
    assert_eq!(tasks[0]["detail"]["type"], "sub_agent");
    assert_eq!(tasks[0]["detail"]["subAgentType"], "general");
    assert!(tasks[0]["detail"].get("childSessionId").is_none());
    let child = tasks[1]["detail"]["childSessionId"].as_str().unwrap();
    assert!(child.starts_with("ses_"));
    assert_eq!(tasks[2]["status"], "completed");
    assert_eq!(tasks[2]["detail"]["childSessionId"], child);
    assert_eq!(tasks[2]["detail"]["log"], "found it");
}

fn subagent_events(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e["type"] == "provider_subagent")
        .map(|e| {
            assert_eq!(e["provider"], "opencode");
            e["event"].clone()
        })
        .collect()
}

#[tokio::test]
async fn child_sessions_stream_as_provider_subagents() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("t2", "", "task"), None, None).await;
    let subs = subagent_events(&events);
    let child = subs[0]["id"].as_str().unwrap().to_string();
    assert!(child.starts_with("ses_"));
    assert_eq!(subs[0]["type"], "upsert");
    assert_eq!(subs[0]["status"], "running");
    assert_eq!(subs[0]["title"], "explore");
    assert_eq!(subs[0]["description"], "Look around");
    assert_eq!(subs[0]["cwd"], "/tmp/child");
    assert_eq!(subs[1]["type"], "upsert");
    assert_eq!(subs[1]["toolCallId"], "call_task");
    assert_eq!(subs[1]["title"], "general");
    assert!(
        subs[1].get("status").is_none(),
        "link upserts carry no status"
    );
    assert!(subs.iter().all(|s| s["id"] == child.as_str()));
    let rows: Vec<&Value> = subs.iter().filter(|s| s["type"] == "timeline").collect();
    let text: String = rows
        .iter()
        .filter(|r| r["item"]["type"] == "assistant_message")
        .map(|r| r["item"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "child found b");
    assert!(rows
        .iter()
        .any(|r| r["item"]["type"] == "tool_call" && r["item"]["callId"] == "call_c1"));
    assert_eq!(subs.last().unwrap()["status"], "completed");
    // Child activity never leaks into the parent timeline.
    assert!(items(&events).iter().all(|i| i["callId"] != "call_c1"));
    assert!(items(&events)
        .iter()
        .all(|i| i["text"] != "child found b" && i["text"] != "child "));
    assert_eq!(last(&events)["type"], "turn_completed");
}

#[tokio::test]
async fn deleted_child_sessions_are_removed() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("t3", "", "task-delete"), None, None).await;
    let subs = subagent_events(&events);
    let removed = subs.last().unwrap();
    assert_eq!(removed["type"], "remove");
    assert_eq!(removed["id"], subs[0]["id"]);
}

#[tokio::test]
async fn close_releases_sessions_and_stops_the_server() {
    let provider = OpenCodeProvider::new(launch());
    turn(&provider, input("x1", "", "hello"), None, None).await;
    turn(&provider, input("internal-x2", "", "hello"), None, None).await;
    let server = own_server(&provider).await.unwrap();
    let internal = provider.sessions.lock().unwrap()["internal-x2"].clone();
    provider.close("internal-x2").await.unwrap();
    let (status, _) = server
        .http
        .call("GET", &format!("/session/{internal}"), None, None)
        .await
        .unwrap();
    assert_eq!(status, 404, "internal sessions are deleted");
    assert!(server.alive().await, "x1 still holds the server");
    provider.close("x1").await.unwrap();
    assert!(own_server(&provider).await.is_none());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!server.alive().await);
    provider.close("x1").await.unwrap();
}

/// A subagent's assistant text, deltas joined.
fn child_text(subs: &[&Value], id: &str) -> String {
    subs.iter()
        .filter(|s| s["id"] == id && s["item"]["type"] == "assistant_message")
        .map(|s| s["item"]["text"].as_str().unwrap_or(""))
        .collect()
}

fn session_of(events: &[Value]) -> String {
    events
        .iter()
        .find(|e| e["type"] == "thread_started")
        .unwrap()["sessionId"]
        .as_str()
        .unwrap()
        .to_string()
}

#[tokio::test]
async fn child_descriptors_carry_a_subtitle_and_fallback_title() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("p1", "", "task"), None, None).await;
    let subs = subagent_events(&events);
    // Detection: the session record's agent, model and variant.
    assert_eq!(subs[0]["subtitle"], "explore · claude-test · Extra High");
    // The task link names the subagent type.
    assert_eq!(subs[1]["subtitle"], "general · claude-test · Extra High");
    // The child's finished assistant message adds its tokens.
    let subtitles: Vec<&str> = subs.iter().filter_map(|s| s["subtitle"].as_str()).collect();
    assert_eq!(
        subtitles.last(),
        Some(&"explore · claude-test · High · 1.5k tokens"),
        "{subs:#?}"
    );
    // The title was claimed by detection, so assistant facts never retitle.
    assert!(subs.iter().skip(2).all(|s| s.get("title").is_none()));

    // Without a session-record agent, the assistant's agent becomes the title.
    let mut p = mapper::Presentation::default();
    let info = json!({ "sessionID": "c", "role": "assistant", "agent": "scout" });
    let e = p.assistant_upsert("c", &info).unwrap();
    assert_eq!(e["event"]["title"], "scout");
    assert_eq!(e["event"]["subtitle"], "scout");
    assert!(p.assistant_upsert("c", &info).is_none(), "no repeat upsert");
}

#[tokio::test]
async fn grandchild_sessions_are_followed() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("g1", "", "task-deep"), None, None).await;
    let subs = subagent_events(&events);
    let child = subs[0]["id"].as_str().unwrap().to_string();
    let grand = subs
        .iter()
        .find(|s| s["type"] == "upsert" && s["id"] != child.as_str())
        .expect("grandchild descriptor");
    assert_eq!(grand["title"], "general");
    assert_eq!(grand["description"], "Dig");
    assert_eq!(grand["status"], "running");
    let gid = grand["id"].as_str().unwrap();
    let refs: Vec<&Value> = subs.iter().collect();
    assert_eq!(child_text(&refs, gid), "grandchild dug");
    assert!(subs
        .iter()
        .any(|s| s["id"] == gid && s["status"] == "completed"));
    // Grandchild rows stay out of the child's and parent's timelines.
    assert_eq!(child_text(&refs, &child), "child found b");
    assert!(!texts(&events).contains("dug"));
}

#[tokio::test]
async fn children_of_earlier_turns_keep_streaming() {
    let provider = OpenCodeProvider::new(launch());
    let first = turn(&provider, input("k1", "", "task"), None, None).await;
    let session = session_of(&first);
    let child = subagent_events(&first)[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let second = turn(&provider, input("k1", &session, "poke"), None, None).await;
    let subs = subagent_events(&second);
    let refs: Vec<&Value> = subs.iter().collect();
    // Not rediscovered: no second descriptor, no replayed transcript.
    assert_eq!(child_text(&refs, &child), "child again", "{subs:#?}");
    assert_eq!(subs.last().unwrap()["status"], "completed");
    assert!(subs.iter().all(|s| s.get("description").is_none()));
    assert!(!texts(&second).contains("again"));
}

#[tokio::test]
async fn resumed_sessions_recover_their_children() {
    let provider = OpenCodeProvider::new(launch());
    let first = turn(&provider, input("r1", "", "task-deep"), None, None).await;
    let session = session_of(&first);
    let child = subagent_events(&first)[0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // A restarted daemon: nothing known about the session's children.
    provider.children.lock().unwrap().clear();
    let history = provider
        .load_history(json!({ "provider": "opencode", "sessionId": session }))
        .await
        .unwrap();
    let subs: Vec<&Value> = history
        .iter()
        .filter(|i| i["type"] == "provider_subagent")
        .map(|i| &i["event"])
        .collect();
    let detected = subs
        .iter()
        .find(|s| s["id"] == child.as_str())
        .expect("child descriptor");
    assert_eq!(detected["status"], "completed", "status snapshot");
    assert_eq!(detected["description"], "Look around");
    assert_eq!(detected["title"], "explore");
    assert!(subs
        .iter()
        .any(|s| s["id"] == child.as_str() && s["item"]["text"] == "child found b"));
    assert!(subs.iter().any(|s| s["item"]["text"] == "grandchild dug"));
    assert!(subs.iter().any(|s| s["id"] == child.as_str()
        && s["subtitle"] == "explore · claude-test · High · 1.5k tokens"));
    // The timeline itself has no child rows.
    assert!(history
        .iter()
        .all(|i| i["type"] == "provider_subagent" || i["text"] != "child found b"));
    // The next turn follows the recovered child without replaying it again.
    let next = turn(&provider, input("r1", &session, "poke"), None, None).await;
    let subs = subagent_events(&next);
    let refs: Vec<&Value> = subs.iter().collect();
    assert_eq!(child_text(&refs, &child), "child again");
}

#[tokio::test]
async fn steers_the_running_turn() {
    let provider = Arc::new(OpenCodeProvider::new(launch()));
    assert!(provider.supports_steer());
    assert!(!provider
        .steer("s1", "x".into(), vec![], None, true)
        .await
        .unwrap());
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel) = watch::channel(false);
    let handle = tokio::spawn(provider.run_turn(input("s1", "", "steer"), tx, cancel));
    tokio::time::timeout(Duration::from_secs(20), async {
        while !provider.running.lock().unwrap().contains_key("s1") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    // A listed slash command is not steered.
    assert!(!provider
        .steer("s1", "/init".into(), vec![], None, true)
        .await
        .unwrap());
    assert!(provider
        .steer("s1", "also this".into(), vec![], None, true)
        .await
        .unwrap());
    let mut events = Vec::new();
    while let Some(ProviderEvent::Stream(e)) =
        tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .unwrap()
    {
        let done = crate::agents::provider::is_terminal(&e);
        events.push(e);
        if done {
            break;
        }
    }
    handle.await.unwrap();
    assert_eq!(last(&events)["type"], "turn_completed");
    assert_eq!(texts(&events), "steered also this");
    assert!(!provider
        .steer("s1", "late".into(), vec![], None, true)
        .await
        .unwrap());
}

#[tokio::test]
async fn rewind_reverts_the_session_and_hides_rewound_messages() {
    let provider = OpenCodeProvider::new(launch());
    let caps = provider.capabilities();
    assert_eq!(caps["supportsRewindBoth"], true);
    assert_eq!(caps["supportsRewindConversation"], false);

    let events = turn(&provider, input("rw", "made-up-uuid", "first"), None, None).await;
    let session = session_of(&events);
    // The prompt echoes once with OpenCode's message id, the rewind target.
    let echoes: Vec<Value> = items(&events)
        .into_iter()
        .filter(|i| i["type"] == "user_message")
        .collect();
    assert_eq!(echoes.len(), 1);
    assert_eq!(echoes[0]["text"], "first");
    let events = turn(&provider, input("rw", &session, "second"), None, None).await;
    let target = items(&events)
        .into_iter()
        .find(|i| i["type"] == "user_message")
        .unwrap()["messageId"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(target.starts_with("msg_"));

    let agent = input("rw", &session, "");
    let err = provider
        .rewind(&session, &target, "conversation", &agent)
        .await
        .unwrap_err();
    assert!(err.contains("together"), "{err}");
    assert!(provider
        .rewind(&session, "msg_nope", "both", &agent)
        .await
        .is_err());
    provider
        .rewind(&session, &target, "both", &agent)
        .await
        .unwrap();

    let history = provider
        .load_history(json!({ "provider": "opencode", "sessionId": session }))
        .await
        .unwrap();
    let texts: Vec<&str> = history.iter().filter_map(|i| i["text"].as_str()).collect();
    assert_eq!(texts, ["first", "ok"]);
}

#[test]
fn unreverted_drops_messages_from_the_revert_point() {
    let msgs =
        json!([{ "info": { "id": "m1" } }, { "info": { "id": "m2" } }, { "info": { "id": "m3" } }]);
    let ids = |v: Value| v.as_array().unwrap().len();
    assert_eq!(ids(mapper::unreverted(msgs.clone(), None)), 3);
    assert_eq!(
        ids(mapper::unreverted(
            msgs.clone(),
            Some(&json!({ "messageID": "m2" }))
        )),
        1
    );
    assert_eq!(
        ids(mapper::unreverted(
            msgs.clone(),
            Some(&json!({ "messageID": "m2", "partID": "p" }))
        )),
        3
    );
    assert_eq!(
        ids(mapper::unreverted(
            msgs,
            Some(&json!({ "messageID": "zz" }))
        )),
        3
    );
}

/// What reaches the chat between turns, until a turn that said `last`. Requests are allowed.
async fn idle_until(idle: &mut mpsc::UnboundedReceiver<Background>, last: &str) -> Vec<String> {
    let mut seen = Vec::new();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), idle.recv());
        let next = next.await.unwrap_or_else(|_| panic!("only {seen:?}"));
        match next.unwrap() {
            Background::Event { event, .. } => seen.push(format!("event:{}", event["type"])),
            Background::Turn { mut events, .. } => {
                let mut said = Vec::new();
                while let Some(event) = events.recv().await {
                    match event {
                        ProviderEvent::Permission { request, reply } => {
                            seen.push(format!("ask:{}", request["title"].as_str().unwrap()));
                            reply.send(json!({ "behavior": "allow" })).unwrap();
                        }
                        ProviderEvent::Stream(event) => said.push(event),
                        ProviderEvent::DeferredPermission { .. } => {}
                    }
                }
                assert!(crate::agents::provider::is_terminal(said.last().unwrap()));
                seen.push(format!("turn:{}", texts(&said)));
                if texts(&said) == last {
                    return seen;
                }
            }
        }
    }
}

#[tokio::test]
async fn what_opencode_does_between_turns_reaches_the_chat() {
    let provider = OpenCodeProvider::new(launch());
    let (sink, mut idle) = mpsc::unbounded_channel();
    provider.watch_background(sink);
    let events = turn(&provider, input("w1", "", "wake"), None, None).await;
    assert_eq!(texts(&events), "ok");
    assert_eq!(
        idle_until(&mut idle, "woke once").await,
        ["ask:Run shell command", "turn:", "turn:woke once"]
    );
    // The next turn does not end with what is left of the one before.
    let session = session_of(&events);
    for prompt in ["hello", "again"] {
        let events = turn(&provider, input("w1", &session, prompt), None, None).await;
        assert_eq!(last(&events)["type"], "turn_completed");
        let said = if prompt == "hello" {
            "Hello there"
        } else {
            "ok"
        };
        assert_eq!(texts(&events), said);
    }
    assert!(idle.try_recv().is_err());
    // A closed agent is not read any more.
    let followed = Arc::downgrade(&provider.followed.lock().unwrap()["w1"]);
    provider.close("w1").await.unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(followed.upgrade().is_none());
}

#[tokio::test]
async fn a_dropped_event_stream_is_caught_up_with() {
    let provider = OpenCodeProvider::new(launch());
    let allow = Some(json!({ "behavior": "allow" }));
    for (prompt, said, end) in [
        ("drop", "one two three", "turn_completed"),
        ("drop-late", "one two three", "turn_completed"),
        ("drop-ask", "one reply once", "turn_completed"),
        ("drop-fail", "one ", "turn_failed"),
    ] {
        let events = turn(&provider, input(prompt, "", prompt), allow.clone(), None).await;
        assert_eq!(texts(&events), said, "{prompt}: {events:#?}");
        assert_eq!(last(&events)["type"], end, "{prompt}");
        let asked = events.iter().filter(|e| e["type"] == "permission").count();
        assert_eq!(asked, usize::from(prompt == "drop-ask"), "{prompt}");
        let echoes = items(&events)
            .iter()
            .filter(|i| i["type"] == "user_message")
            .count();
        assert_eq!(echoes, 1, "{prompt}");
        if end == "turn_failed" {
            assert_eq!(last(&events)["error"], "it broke");
        }
    }
}

#[tokio::test]
async fn a_dead_server_fails_the_turn() {
    let provider = Arc::new(OpenCodeProvider::new(launch()));
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel) = watch::channel(false);
    let handle = tokio::spawn(provider.run_turn(input("z1", "", "hang"), tx, cancel));
    tokio::time::timeout(Duration::from_secs(20), async {
        while !provider.running.lock().unwrap().contains_key("z1") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let server = own_server(&provider).await.unwrap();
    server.child.lock().await.kill().await.unwrap();
    let mut end = Value::Null;
    while let Ok(Some(ProviderEvent::Stream(e))) =
        tokio::time::timeout(Duration::from_secs(20), rx.recv()).await
    {
        end = e;
    }
    handle.await.unwrap();
    assert_eq!(end["type"], "turn_failed");
    assert_eq!(end["error"], "OpenCode event stream closed");
    let events = turn(&provider, input("z1", "", "hello"), None, None).await;
    assert_eq!(last(&events)["type"], "turn_completed");
}

#[tokio::test]
async fn auto_accept_is_a_feature_and_the_old_full_access_mode_means_it() {
    let provider = OpenCodeProvider::new(OpenCodeLaunch::from_env());
    let on = |config: Value| provider.features("a", &config).unwrap()[0]["value"].clone();
    assert_eq!(on(json!({})), false);
    assert_eq!(on(json!({ "modeId": "full-access" })), true);
    let off = json!({ "modeId": "full-access", "featureValues": { "auto_accept": false } });
    assert_eq!(on(off.clone()), false);
    let toggled = json!({ "modeId": "plan", "featureValues": { "auto_accept": true } });
    assert_eq!(on(toggled.clone()), true);
    let draft = provider.draft_features("", &toggled).unwrap().await;
    assert_eq!(draft.unwrap()[0]["value"], true);
    assert!(provider.check_feature(&off, "warp", &json!(true)).is_err());
    assert!(!auto_accept(&off, Some("full-access")));
    assert!(auto_accept(&json!({}), Some("full-access")));
    let policy = json!({ "toolPolicy": {}, "featureValues": { "auto_accept": true } });
    assert!(!auto_accept(&policy, None));
}

#[tokio::test]
async fn lists_past_sessions_and_what_they_ran_with() {
    let provider = OpenCodeProvider::new(launch());
    let listed = provider.importable_sessions(Some("/a b".into()), 20).await;
    let listed = listed.unwrap();
    assert_eq!(listed[0]["providerHandleId"], "ses_past");
    assert_eq!(listed[0]["cwd"], "/a b");
    assert_eq!(listed[0]["title"], "Past chat");
    assert_eq!(listed[0]["lastActivityMs"], 2000);
    assert_eq!(listed[1]["title"], Value::Null);
    assert_eq!(listed[1]["lastActivityMs"], 500);

    let messages = json!([
        { "info": { "role": "user", "agent": "plan",
                    "model": { "providerID": "a", "modelID": "x/y" } } },
        { "info": { "role": "assistant", "agent": "build", "providerID": "b", "modelID": "z" } },
    ]);
    let known = import_config(&json!({ "title": "T" }), &messages);
    let expected = json!({ "title": "T", "model": "a/x/y", "modeId": "plan" });
    assert_eq!(known, expected);
    let session = json!({ "agent": "build", "model": { "providerID": "c", "id": "m" } });
    let known = import_config(&session, &messages);
    assert_eq!(known, json!({ "model": "c/m", "modeId": "build" }));
}

#[tokio::test]
async fn each_account_has_its_own_server() {
    let home = std::env::temp_dir().join(format!("frogg-oc-acc-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let config = json!({ "providerAccounts": { "opencode": { "enabled": true, "accounts": [
        { "id": "work", "name": "Work", "provider": "opencode", "configDir": "/acc/work" },
    ] } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let mut own = launch();
    own.frogg_home = Some(home.clone());
    let provider = OpenCodeProvider::new(own);
    let on = |agent: &str, account: Option<&str>| TurnInput {
        provider_account_id: Some(account.map(str::to_owned)),
        ..input(agent, "", "hello")
    };
    turn(&provider, on("own", None), None, None).await;
    turn(&provider, on("work", Some("work")), None, None).await;
    let key = vec![("OPENCODE_CONFIG_DIR".to_string(), "/acc/work".to_string())];
    let slot = provider.servers.slots.lock().unwrap()[&key].clone();
    let work = slot.lock().await.clone().unwrap();
    let own = own_server(&provider).await.unwrap();
    assert_ne!(own.http.base, work.http.base);
    #[cfg(target_os = "linux")]
    for (server, expected) in [(&own, false), (&work, true)] {
        let pid = server.child.lock().await.id().unwrap();
        let env = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
        let env = String::from_utf8_lossy(&env).into_owned();
        assert_eq!(env.contains("OPENCODE_CONFIG_DIR=/acc/work"), expected);
    }

    let events = turn(&provider, on("gone", Some("deleted")), None, None).await;
    assert_eq!(last(&events)["type"], "turn_failed");
    let error = last(&events)["error"].as_str().unwrap();
    assert!(error.contains("no longer exists"), "{error}");

    provider.close("work").await.unwrap();
    assert!(slot.lock().await.is_none());
    assert!(own.alive().await, "the other account's server goes on");
    provider.close("own").await.unwrap();
    let _ = std::fs::remove_dir_all(&home);
}

#[tokio::test]
async fn archiving_a_chat_archives_its_session() {
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("arc", "", "hello"), None, None).await;
    let started = events.iter().find(|e| e["type"] == "thread_started");
    let session = started.unwrap()["sessionId"].clone();
    let chat = json!({ "sessionId": session, "metadata": { "cwd": "/tmp" } });
    for archived in [true, false] {
        let set = provider.archive_native(chat.clone(), archived).unwrap();
        set.await.unwrap();
    }
    let gone = json!({ "sessionId": "ses_gone", "metadata": { "cwd": "/tmp" } });
    assert!(provider.archive_native(gone, true).unwrap().await.is_err());
    provider.close("arc").await.unwrap();
}

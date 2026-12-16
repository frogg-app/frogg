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
    }
}

fn input(agent: &str, session: &str, prompt: &str) -> TurnInput {
    TurnInput {
        agent_id: agent.into(),
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        prompt: prompt.into(),
        session_id: session.into(),
        model: Some("anthropic/claude-test".into()),
        mode_id: Some("full-access".into()),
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
    let provider = OpenCodeProvider::new(launch());
    let events = turn(&provider, input("a1", "made-up-uuid", "hello"), None, None).await;

    let started = events
        .iter()
        .find(|e| e["type"] == "thread_started")
        .unwrap();
    let session = started["sessionId"].as_str().unwrap().to_string();
    assert!(session.starts_with("ses_"));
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
        .await;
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
    });
    let events = turn(&provider, input("m1", "", "hello"), None, None).await;
    assert_eq!(last(&events)["type"], "turn_failed");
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

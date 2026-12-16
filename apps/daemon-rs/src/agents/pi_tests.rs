use std::path::PathBuf;

use super::*;

fn which(bin: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(bin))
            .find(|p| p.is_file())
    })
}

fn fake(omp: bool) -> Option<PiProvider> {
    let python = which("python3")?;
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-pi-agent.py");
    let base = if omp { PiFlavor::omp() } else { PiFlavor::pi() };
    Some(PiProvider::new(PiFlavor {
        command: vec![
            python.to_string_lossy().into_owned(),
            script.to_string_lossy().into_owned(),
        ],
        ..base
    }))
}

fn input(agent: &str, prompt: &str) -> TurnInput {
    TurnInput {
        agent_id: agent.into(),
        cwd: std::env::temp_dir().to_string_lossy().into_owned(),
        prompt: prompt.into(),
        session_id: String::new(),
        model: None,
        mode_id: None,
        thinking_option_id: None,
        provider_options: None,
        provider_account_id: None,
        persistence: None,
        config: json!({}),
        ..Default::default()
    }
}

/// Runs a turn, answering permissions with `answer`, canceling after `cancel_after`.
async fn collect(
    provider: &PiProvider,
    turn: TurnInput,
    answer: Value,
    cancel_after: Option<Duration>,
) -> Vec<Value> {
    let (tx, mut rx) = mpsc::channel(32);
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let task = tokio::spawn(provider.run_turn(turn, tx, cancel_rx));
    if let Some(delay) = cancel_after {
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = cancel_tx.send(true);
        });
    } else {
        std::mem::forget(cancel_tx);
    }
    let mut events = Vec::new();
    while let Some(event) = tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("turn stalled")
    {
        match event {
            ProviderEvent::Stream(event) => events.push(event),
            ProviderEvent::Permission { request, reply } => {
                events.push(json!({ "type": "permission", "request": request }));
                let _ = reply.send(answer.clone());
            }
        }
    }
    task.await.unwrap();
    events
}

fn types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| {
            let kind = e["type"].as_str().unwrap().to_string();
            match e["item"]["type"].as_str() {
                Some(item) => format!("{kind}:{item}"),
                None => kind,
            }
        })
        .collect()
}

#[tokio::test]
async fn pi_turn_maps_timeline_and_persists_session() {
    let Some(provider) = fake(false) else { return };
    let events = collect(&provider, input("a1", "hi"), Value::Null, None).await;
    assert_eq!(
        types(&events),
        [
            "thread_started",
            "turn_started",
            "timeline:reasoning",
            "timeline:assistant_message",
            "timeline:assistant_message",
            "timeline:tool_call",
            "timeline:tool_call",
            "turn_completed",
        ]
    );
    let session_id = events[0]["sessionId"].as_str().unwrap().to_string();
    assert!(session_id.starts_with("pi-fake-pi-"));
    assert_eq!(events[3]["item"]["messageId"], "r1");
    assert_eq!(events[6]["item"]["status"], "completed");
    assert_eq!(events[6]["item"]["detail"]["type"], "shell");
    assert_eq!(events[6]["item"]["detail"]["command"], "ls");
    assert_eq!(events[6]["item"]["detail"]["output"], "a.txt");
    assert_eq!(events[6]["item"]["detail"]["exitCode"], 0);

    let handle = provider.persistence_handle("a1").unwrap();
    assert_eq!(handle["provider"], "pi");
    assert_eq!(handle["sessionId"], session_id.as_str());
    let file = handle["nativeHandle"].as_str().unwrap().to_string();

    // The same process serves the next turn.
    let events = collect(&provider, input("a1", "fail now"), Value::Null, None).await;
    let last = events.last().unwrap();
    assert_eq!(last["type"], "turn_failed");
    assert!(last["error"]
        .as_str()
        .unwrap()
        .starts_with("rate limited (stopReason=error, model=fake/m1"));

    // History from the stored session file, through a fresh process.
    let history = provider.load_history(handle.clone()).await;
    let kinds: Vec<_> = history
        .iter()
        .map(|i| i["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user_message",
            "reasoning",
            "assistant_message",
            "tool_call",
            "tool_call"
        ]
    );
    assert_eq!(history[0]["text"], "hi");
    assert_eq!(history[4]["status"], "completed");

    // A restarted daemon resumes the session file with --session.
    let resumed = fake(false).unwrap();
    let mut turn = input("a1", "again");
    turn.persistence = Some(handle);
    let events = collect(&resumed, turn, Value::Null, None).await;
    assert_eq!(events[0]["sessionId"], session_id.as_str());
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let _ = std::fs::remove_file(file);
}

#[tokio::test]
async fn pi_confirm_permission_and_cancel() {
    let Some(provider) = fake(false) else { return };
    let allow = json!({ "behavior": "allow",
        "updatedInput": { "answers": { "Response": "Yes" } } });
    let events = collect(&provider, input("a2", "permission please"), allow, None).await;
    let permission = events.iter().find(|e| e["type"] == "permission").unwrap();
    assert_eq!(permission["request"]["kind"], "question");
    assert_eq!(permission["request"]["name"], "Pi confirm");
    assert_eq!(permission["request"]["title"], "Proceed?\n\nRun the thing");
    let text = events
        .iter()
        .find(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    assert_eq!(text["item"]["text"], r#"answer {"confirmed": true}"#);

    let deny = json!({ "behavior": "deny" });
    let events = collect(&provider, input("a2", "permission again"), deny, None).await;
    let text = events
        .iter()
        .find(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    assert_eq!(text["item"]["text"], r#"answer {"cancelled": true}"#);

    let events = collect(
        &provider,
        input("a2", "hang"),
        Value::Null,
        Some(Duration::from_millis(300)),
    )
    .await;
    let last = events.last().unwrap();
    assert_eq!(last["type"], "turn_canceled");
    assert_eq!(
        events
            .iter()
            .filter(|e| crate::agents::provider::is_terminal(e))
            .count(),
        1
    );

    // The session still works after the abort.
    let events = collect(&provider, input("a2", "hi"), Value::Null, None).await;
    assert_eq!(events.last().unwrap()["type"], "turn_completed");

    let events = collect(&provider, input("a2", "noturn"), Value::Null, None).await;
    assert_eq!(types(&events), ["turn_completed"]);
}

#[tokio::test]
async fn omp_tool_approval_and_missing_binary() {
    let Some(provider) = fake(true) else { return };
    let allow = json!({ "behavior": "allow" });
    let events = collect(&provider, input("o1", "permission"), allow, None).await;
    let permission = events.iter().find(|e| e["type"] == "permission").unwrap();
    let request = &permission["request"];
    assert_eq!(request["kind"], "tool");
    assert_eq!(request["provider"], "omp");
    assert_eq!(request["title"], "Allow tool: bash");
    assert_eq!(request["detail"]["command"], "rm -rf build");
    let text = events
        .iter()
        .find(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    assert_eq!(text["item"]["text"], r#"answer {"value": "Approve"}"#);
    assert_eq!(events.last().unwrap()["type"], "turn_completed");

    let missing = PiProvider::new(PiFlavor {
        command: vec!["/nonexistent/omp".into()],
        ..PiFlavor::omp()
    });
    let events = collect(&missing, input("o2", "hi"), Value::Null, None).await;
    assert_eq!(types(&events), ["turn_failed"]);
}

#[test]
fn maps_tool_details() {
    let edit = tool_detail(
        "edit",
        &json!({ "path": "a.rs", "old_string": "x", "new_string": "y" }),
        &json!({ "details": { "diff": "@@" } }),
    );
    assert_eq!(
        edit,
        json!({ "type": "edit", "filePath": "a.rs", "oldString": "x", "newString": "y",
            "unifiedDiff": "@@" })
    );
    let task = tool_detail(
        "subagent",
        &json!({ "agent": "explore", "task": "look" }),
        &json!("done "),
    );
    assert_eq!(task["type"], "sub_agent");
    assert_eq!(task["log"], "done");
    assert_eq!(
        tool_name(
            "mcp",
            &json!({ "server": "gh", "tool": "gh_issues" }),
            &Value::Null
        ),
        "gh.issues"
    );
    assert_eq!(
        tool_detail("custom", &json!(1), &Value::Null)["type"],
        "unknown"
    );
}

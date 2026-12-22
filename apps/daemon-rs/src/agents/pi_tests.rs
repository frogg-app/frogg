use std::path::PathBuf;

use super::*;

fn which(bin: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|paths| {
        std::env::split_paths(&paths)
            .map(|dir| dir.join(bin))
            .find(|p| p.is_file())
    })
}

/// A temp dir removed on drop: where the fake keeps its session files.
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fake(omp: bool) -> Option<(PiProvider, TempDir)> {
    let python = which("python3")?;
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fake-pi-agent.py");
    let dir = std::env::temp_dir().join(format!("frogg-pi-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).ok()?;
    let base = if omp { PiFlavor::omp() } else { PiFlavor::pi() };
    let provider = PiProvider::new(PiFlavor {
        command: vec![
            python.to_string_lossy().into_owned(),
            script.to_string_lossy().into_owned(),
        ],
        env: vec![
            ("FAKE_PI_DIR".into(), dir.to_string_lossy().into_owned()),
            // No global Pi mcp.json leaks in.
            (
                "PI_CODING_AGENT_DIR".into(),
                dir.join("agent").to_string_lossy().into_owned(),
            ),
        ],
        ..base
    });
    Some((provider, TempDir(dir)))
}

/// The JSON the fake answers a "launch" prompt with.
fn launch_reply(events: &[Value]) -> Value {
    let text = events
        .iter()
        .find(|e| e["item"]["type"] == "assistant_message")
        .and_then(|e| e["item"]["text"].as_str())
        .expect("reply");
    serde_json::from_str(text).unwrap()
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
            ProviderEvent::DeferredPermission { .. } => {}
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
    let Some((provider, _dir)) = fake(false) else {
        return;
    };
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
            "usage_updated",
            "turn_completed",
        ]
    );
    assert_eq!(
        events[7]["usage"],
        json!({ "inputTokens": 10, "cachedInputTokens": 2, "outputTokens": 5,
            "totalCostUsd": 0.5, "contextWindowMaxTokens": 1000, "contextWindowUsedTokens": 17 })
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
    let history = provider.load_history(handle.clone()).await.unwrap();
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
    let (resumed, _resumed_dir) = fake(false).unwrap();
    let mut turn = input("a1", "again");
    turn.persistence = Some(handle);
    let events = collect(&resumed, turn, Value::Null, None).await;
    assert_eq!(events[0]["sessionId"], session_id.as_str());
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let _ = std::fs::remove_file(file);
}

/// What `BetweenTurns` reports until a turn completes with `last`, as `kind:text`.
async fn idle_until(idle: &mut mpsc::UnboundedReceiver<Background>, last: &str) -> Vec<String> {
    let mut seen = Vec::new();
    let text = |e: &Value| e["item"]["text"].as_str().unwrap_or_default().to_owned();
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), idle.recv());
        match next
            .await
            .unwrap_or_else(|_| panic!("only {seen:?}"))
            .unwrap()
        {
            Background::Event { event, .. } => seen.push(format!("event:{}", text(&event))),
            Background::Turn { mut events, .. } => {
                let mut said = String::new();
                while let Some(event) = events.recv().await {
                    match event {
                        ProviderEvent::Permission { request, reply } => {
                            seen.push(format!("ask:{}", request["title"].as_str().unwrap()));
                            let yes = json!({ "answers": { "Response": "Yes" } });
                            reply
                                .send(json!({ "behavior": "allow", "updatedInput": yes }))
                                .unwrap();
                        }
                        ProviderEvent::Stream(event) => {
                            said.push_str(&text(&event));
                            if event["type"] == "turn_completed" {
                                seen.push(format!("turn:{said}"));
                            }
                        }
                        ProviderEvent::DeferredPermission { .. } => {}
                    }
                }
                if said == last {
                    return seen;
                }
            }
        }
    }
}

#[tokio::test]
async fn pi_between_turns_reaches_the_chat() {
    let Some((provider, _dir)) = fake(false) else {
        return;
    };
    let (sink, mut idle) = mpsc::unbounded_channel();
    provider.watch_background(sink);
    let events = collect(&provider, input("b1", "later"), Value::Null, None).await;
    assert_eq!(types(&events).last().unwrap(), "turn_completed");
    let seen = idle_until(&mut idle, "confirmed True").await;
    assert_eq!(
        seen,
        [
            "event:a note",
            "ask:Go on?\n\nReally",
            "turn:",
            "turn:confirmed True"
        ]
    );
    // The next turn reads again, and /compact keeps what an extension says meanwhile.
    let events = collect(&provider, input("b1", "/compact chatty"), Value::Null, None).await;
    assert_eq!(events[0]["item"]["text"], "packing", "{events:?}");
    let events = collect(&provider, input("b1", "hi"), Value::Null, None).await;
    assert_eq!(types(&events)[0], "thread_started");
    assert_eq!(types(&events).last().unwrap(), "turn_completed");
}

#[tokio::test]
async fn pi_confirm_permission_and_cancel() {
    let Some((provider, _dir)) = fake(false) else {
        return;
    };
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
    provider.close("a2").await.unwrap();
}

#[tokio::test]
async fn omp_tool_approval_and_missing_binary() {
    let Some((provider, _dir)) = fake(true) else {
        return;
    };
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

#[tokio::test]
async fn pi_images_mcp_and_extension_at_launch() {
    let Some((provider, dir)) = fake(false) else {
        return;
    };
    // A global Pi mcp.json whose servers are kept.
    std::fs::create_dir_all(dir.0.join("agent")).unwrap();
    std::fs::write(
        dir.0.join("agent/mcp.json"),
        r#"{"settings":{"x":1},"mcp-servers":{"old":{"command":"o"}}}"#,
    )
    .unwrap();
    let image = ImageInput {
        data: "aGk=".into(),
        mime_type: "image/png".into(),
        path: Some("/tmp/shot.png".into()),
    };
    let mut turn = input("m1", "launch");
    turn.images = vec![image.clone()];
    turn.config = json!({ "systemPrompt": "Be brief." });
    turn.mcp_servers = Some(json!({
        "frogg": { "type": "http", "url": "http://127.0.0.1:1/mcp",
            "headers": { "Authorization": "Bearer t" } },
        "local": { "type": "stdio", "command": "srv", "args": ["-v"] },
    }));
    let events = collect(&provider, turn, Value::Null, None).await;
    let reply = launch_reply(&events);
    // No model with image input: the saved copy is pointed to.
    assert_eq!(
        reply["message"],
        "launch\n\n[Image available at: /tmp/shot.png]"
    );
    assert!(reply["images"].is_null());
    assert_eq!(reply["extension"], true);
    assert_eq!(reply["agent"], "m1");
    let argv: Vec<&str> = reply["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(argv.contains(&"--mcp-config") && argv.contains(&"--extension"));
    assert_eq!(
        reply["mcp"],
        json!({ "settings": { "x": 1 }, "mcpServers": {
            "old": { "command": "o" },
            "frogg": { "url": "http://127.0.0.1:1/mcp", "headers": { "Authorization": "Bearer t" },
                "auth": false, "oauth": false },
            "local": { "command": "srv", "args": ["-v"] } } })
    );
    let ext_at = argv.iter().position(|a| *a == "--extension").unwrap() + 1;
    let ext_path = PathBuf::from(argv[ext_at]);
    // A vision model gets the image itself.
    let mut turn = input("m1", "launch");
    turn.model = Some("fake/vis".into());
    turn.images = vec![image];
    let reply = launch_reply(&collect(&provider, turn, Value::Null, None).await);
    assert_eq!(reply["message"], "launch");
    assert_eq!(
        reply["images"],
        json!([{ "type": "image", "data": "aGk=", "mimeType": "image/png" }])
    );
    // Closing kills the process and removes the temp files.
    provider.close("m1").await.unwrap();
    assert!(!ext_path.exists());
    assert!(provider.sessions.lock().unwrap().is_empty());
}

#[test]
fn extension_carries_the_system_prompt() {
    let source = extension_source(Some("Be \"brief\"."));
    assert!(source.contains(r#"systemPrompt: event.systemPrompt + "\n\n" + "Be \"brief\".","#));
    assert!(source.contains("FROGG_SUBMITTED_USER_ENTRY"));
    assert!(!extension_source(None).contains("before_agent_start"));
}

#[tokio::test]
async fn pi_slash_commands_list_and_run() {
    let Some((provider, _dir)) = fake(false) else {
        return;
    };
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let commands = provider.list_commands(None, &cwd, json!({})).await.unwrap();
    let names: Vec<&str> = commands
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["compact", "autocompact", "mcp", "review", "tdd"]);
    assert_eq!(
        commands[0],
        json!({ "name": "compact", "description": "Compact now",
            "argumentHint": "[instructions]", "kind": "command" })
    );
    assert_eq!(commands[3]["argumentHint"], "");
    assert_eq!(commands[4]["kind"], "skill");
    assert_eq!(commands[4]["description"], "skill");

    // No-turn command output is buffered and shown.
    let events = collect(&provider, input("c1", "/hello"), Value::Null, None).await;
    assert_eq!(
        types(&events),
        ["timeline:assistant_message", "turn_completed"]
    );
    assert_eq!(events[0]["item"]["text"], "Hello from command");

    // The live session answers once the agent runs.
    assert!(
        provider
            .list_commands(Some("c1"), &cwd, json!({}))
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .len()
            == 5
    );

    let events = collect(&provider, input("c1", "/compact"), Value::Null, None).await;
    assert_eq!(
        types(&events),
        [
            "timeline:compaction",
            "timeline:compaction",
            "turn_completed"
        ]
    );
    assert_eq!(events[0]["item"]["status"], "loading");
    assert_eq!(events[1]["item"]["trigger"], "manual");
    let events = collect(&provider, input("c1", "/compact boom"), Value::Null, None).await;
    assert_eq!(
        events[2]["item"]["text"],
        "[Error] Failed to compact context: nothing to compact"
    );

    let texts = |events: Vec<Value>| events[0]["item"]["text"].clone();
    let toggle = collect(&provider, input("c1", "/autocompact"), Value::Null, None).await;
    assert_eq!(texts(toggle), "Auto-compaction disabled.");
    let on = collect(&provider, input("c1", "/autocompact on"), Value::Null, None).await;
    assert_eq!(texts(on), "Auto-compaction enabled.");
    let bad = collect(
        &provider,
        input("c1", "/autocompact maybe"),
        Value::Null,
        None,
    )
    .await;
    assert_eq!(texts(bad), "[Error] Usage: /autocompact [on|off|toggle]");
    // Pi has no steer command: it goes to the agent as a prompt.
    let events = collect(&provider, input("c1", "/steer launch"), Value::Null, None).await;
    assert_eq!(launch_reply(&events)["message"], "/steer launch");
    provider.close("c1").await.unwrap();
}

#[tokio::test]
async fn pi_models_from_catalogue() {
    let Some((provider, _dir)) = fake(false) else {
        return;
    };
    let models = provider
        .models(&std::env::temp_dir().to_string_lossy())
        .await
        .unwrap();
    assert_eq!(models[0]["id"], "anthropic/opus");
    assert_eq!(models[0]["label"], "Claude Opus");
    assert_eq!(models[0]["description"], "anthropic/opus");
    assert_eq!(models[0]["defaultThinkingOptionId"], "medium");
    assert_eq!(models[0]["thinkingOptions"].as_array().unwrap().len(), 7);
    assert_eq!(models[1]["label"], "mini");
    assert!(models[1].get("thinkingOptions").is_none());
}

#[tokio::test]
async fn ask_user_combines_select_and_comment() {
    let Some((provider, _dir)) = fake(false) else {
        return;
    };
    let pick = json!({ "behavior": "allow",
        "updatedInput": { "answers": { "Response": "B", "Comment": "because" } } });
    let events = collect(&provider, input("q1", "askuser"), pick, None).await;
    let request = &events.iter().find(|e| e["type"] == "permission").unwrap()["request"];
    assert_eq!(request["name"], "Pi ask_user");
    let questions = request["input"]["questions"].as_array().unwrap();
    assert_eq!(questions.len(), 2);
    assert_eq!(
        questions[0]["options"],
        json!([{ "label": "A" }, { "label": "B" }])
    );
    assert_eq!(questions[0]["allowOther"], true);
    assert_eq!(questions[1]["header"], "Comment");
    let reply = events
        .iter()
        .rfind(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    assert_eq!(
        reply["item"]["text"],
        r#"asked {"comment": "because", "select": "B"}"#
    );
    // Only the one dialog reached the client.
    assert_eq!(
        events.iter().filter(|e| e["type"] == "permission").count(),
        1
    );

    let typed = json!({ "behavior": "allow",
        "updatedInput": { "answers": { "Response": "my own" } } });
    let events = collect(&provider, input("q1", "askuser"), typed, None).await;
    let reply = events
        .iter()
        .rfind(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    assert_eq!(
        reply["item"]["text"],
        format!(
            r#"asked {{"comment": "", "free": "my own", "select": {}}}"#,
            serde_json::to_string(ASK_USER_FREEFORM)
                .unwrap()
                .replace("\u{270f}\u{fe0f}", "\\u270f\\ufe0f")
        )
    );
    provider.close("q1").await.unwrap();
}

#[tokio::test]
async fn omp_commands_subagents_todos_and_notices() {
    let Some((provider, _dir)) = fake(true) else {
        return;
    };
    let cwd = std::env::temp_dir().to_string_lossy().into_owned();
    let commands = provider.list_commands(None, &cwd, json!({})).await.unwrap();
    let names: Vec<&str> = commands
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "compact",
            "autocompact",
            "handoff",
            "steer",
            "follow-up",
            "mcp",
            "review",
            "tdd"
        ]
    );
    assert_eq!(commands[6]["argumentHint"], "<path>");

    let mut turn = input("x1", "omp extras");
    turn.config = json!({ "systemPrompt": "Be brief." });
    let events = collect(&provider, turn, Value::Null, None).await;
    let cards: Vec<&Value> = events
        .iter()
        .filter(|e| e["item"]["callId"] == "task1")
        .map(|e| &e["item"])
        .collect();
    assert_eq!(cards.len(), 4);
    assert_eq!(
        cards[2]["detail"]["log"],
        "s1 started\n[read] a.rs\nfound it"
    );
    assert_eq!(cards[2]["detail"]["childSessionId"], "/tmp/child.jsonl");
    assert_eq!(cards[3]["status"], "completed");
    assert_eq!(
        cards[3]["detail"]["log"],
        "s1 started\n[read] a.rs\nfound it"
    );
    let todos: Vec<&Value> = events
        .iter()
        .filter(|e| e["item"]["type"] == "todo")
        .collect();
    // The reminder repeats the list and is dropped.
    assert_eq!(todos.len(), 1);
    assert_eq!(
        todos[0]["item"]["items"][1],
        json!({ "text": "two", "status": "in_progress", "completed": false })
    );
    let notice = events
        .iter()
        .find(|e| e["item"]["name"] == "omp_notice")
        .unwrap();
    assert_eq!(
        notice["item"]["detail"]["label"],
        "OMP warning notice from x"
    );
    let job = events
        .iter()
        .find(|e| e["item"]["name"] == "task_notification")
        .unwrap();
    assert_eq!(job["item"]["callId"], "omp-notice:j1");
    assert_eq!(job["item"]["status"], "failed");
    assert_eq!(job["item"]["detail"]["label"], "Background job j1 failed");
    assert_eq!(events.last().unwrap()["type"], "turn_completed");

    // OMP-only commands, and the system prompt flag.
    let events = collect(&provider, input("x1", "/steer go left"), Value::Null, None).await;
    assert_eq!(types(&events), ["turn_completed"]);
    let events = collect(
        &provider,
        input("x1", "/follow-up then right"),
        Value::Null,
        None,
    )
    .await;
    assert_eq!(types(&events), ["turn_completed"]);
    let events = collect(&provider, input("x1", "/handoff"), Value::Null, None).await;
    assert_eq!(
        events[0]["item"]["text"],
        "[Error] Failed to hand off turn: no plan"
    );
    let reply = launch_reply(&collect(&provider, input("x1", "launch"), Value::Null, None).await);
    assert_eq!(
        reply["steers"],
        json!(["steer:go left", "follow_up:then right"])
    );
    let argv = reply["argv"].as_array().unwrap();
    let at = argv
        .iter()
        .position(|a| a == "--append-system-prompt")
        .unwrap();
    assert_eq!(
        argv[at + 1],
        format!("Be brief.\n\n{}", crate::agents::PATH_LINK_PROMPT)
    );
    assert!(!argv.iter().any(|a| a == "--extension"));
    provider.close("x1").await.unwrap();
}

#[tokio::test]
async fn omp_starts_again_when_its_approval_mode_changes() {
    let Some((provider, _dir)) = fake(true) else {
        return;
    };
    let ids = |modes: Value| -> Vec<String> {
        let modes = modes.as_array().unwrap().iter();
        modes.map(|m| m["id"].as_str().unwrap().into()).collect()
    };
    assert_eq!(ids(provider.modes()), ["full", "write", "ask"]);
    assert!(ids(PiProvider::new(PiFlavor::pi()).modes()).is_empty());
    let mut files = Vec::new();
    for (mode, flag) in [
        (None, "yolo"),
        (Some("full"), "yolo"),
        (Some("ask"), "always-ask"),
        (Some("write"), "write"),
    ] {
        let mut turn = input("mode", "launch");
        turn.mode_id = mode.map(str::to_owned);
        let reply = launch_reply(&collect(&provider, turn, Value::Null, None).await);
        let argv = reply["argv"].as_array().unwrap();
        let at = argv.iter().position(|a| a == "--approval-mode").unwrap();
        assert_eq!(argv[at + 1], flag);
        let handle = provider.persistence_handle("mode").unwrap();
        assert_eq!(handle["metadata"]["modeId"], mode.unwrap_or("full"));
        files.push(handle["nativeHandle"].clone());
    }
    files.dedup();
    assert_eq!(files.len(), 1, "one conversation throughout: {files:?}");
    // A mode it does not have is an error, never another mode.
    let mut turn = input("mode", "launch");
    turn.mode_id = Some("plan".into());
    let events = collect(&provider, turn, Value::Null, None).await;
    assert_eq!(types(&events), ["turn_failed"]);
    let unknown = provider.configure("mode", json!({ "modeId": "plan" }));
    assert!(unknown.await.is_err());
    provider.close("mode").await.unwrap();
}

#[tokio::test]
async fn omp_uses_the_frogg_tools_through_its_host() {
    let Some((provider, _dir)) = fake(true) else {
        return;
    };
    // The daemon's MCP endpoint, which answers as an event stream.
    let answer = |headers: axum::http::HeaderMap, body: String| async move {
        assert_eq!(headers["authorization"], "Bearer agent-token");
        let request: Value = serde_json::from_str(&body).unwrap();
        let result = match request["method"].as_str() {
            Some("tools/list") => json!({ "tools": [{ "name": "list_agents", "title": "Agents",
                "description": "Lists agents", "inputSchema": { "type": "object" } }] }),
            _ => json!({ "content": [{ "type": "text", "text": request["params"].to_string() }],
                "structuredContent": { "n": 2 } }),
        };
        let reply = json!({ "jsonrpc": "2.0", "id": request["id"], "result": result });
        format!("event: message\ndata: {reply}\n\n")
    };
    let app = axum::Router::new().route("/mcp", axum::routing::post(answer));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });

    let mut turn = input("tools", "hosttool");
    turn.mcp_servers = Some(json!({ "frogg": { "type": "http", "url": url,
        "headers": { "Authorization": "Bearer agent-token" } } }));
    let reply = launch_reply(&collect(&provider, turn, Value::Null, None).await);
    let tool = &reply["tools"][0];
    assert_eq!(tool["name"], "list_agents");
    assert_eq!(tool["label"], "Agents");
    assert_eq!(tool["parameters"], json!({ "type": "object" }));
    let result = &reply["result"]["result"];
    let called = result["content"][0]["text"].as_str().unwrap();
    let called: Value = serde_json::from_str(called).unwrap();
    let expected = json!({ "name": "list_agents", "arguments": { "x": 1 } });
    assert_eq!(called, expected);
    assert_eq!(result["details"], json!({ "n": 2 }));
    provider.close("tools").await.unwrap();
}

#[test]
fn from_spec_merges_env() {
    let spec = crate::agents::provider::ProviderSpec {
        id: "my-omp".into(),
        extends: "omp".into(),
        label: Some("Mine".into()),
        env: [("A".to_string(), "1".to_string())].into_iter().collect(),
        ..Default::default()
    };
    let provider = PiProvider::from_spec(&spec);
    assert_eq!(provider.flavor.id, "my-omp");
    assert_eq!(provider.flavor.label, "Mine");
    assert_eq!(provider.flavor.env, [("A".to_string(), "1".to_string())]);
    assert!(provider.flavor.is_omp());
}

fn subagent_events(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e["type"] == "provider_subagent")
        .map(|e| {
            assert_eq!(e["provider"], "omp");
            e["event"].clone()
        })
        .collect()
}

#[tokio::test]
async fn omp_subagents_stream_as_provider_subagents() {
    let Some((provider, _dir)) = fake(true) else {
        return;
    };
    let events = collect(&provider, input("sa1", "omp subagents"), Value::Null, None).await;
    let subs = subagent_events(&events);
    assert!(subs.iter().all(|s| s["id"] == "s2"), "{subs:#?}");
    assert_eq!(subs[0]["type"], "upsert");
    assert_eq!(subs[0]["status"], "running");
    assert_eq!(subs[0]["title"], "explore");
    assert_eq!(subs[0]["description"], "Look around");
    assert_eq!(subs[0]["toolCallId"], "task2");
    assert_eq!(subs[1]["title"], "explore · sonnet (anthropic)");
    let rows: Vec<&Value> = subs
        .iter()
        .filter(|s| s["type"] == "timeline")
        .map(|s| &s["item"])
        .collect();
    assert_eq!(rows.len(), 3, "{rows:#?}");
    assert_eq!(rows[0]["type"], "assistant_message");
    assert_eq!(rows[0]["text"], "child looks");
    assert_eq!(rows[1]["callId"], "c1");
    assert_eq!(rows[1]["status"], "running");
    // The result pairs with the call from the earlier message.
    assert_eq!(rows[2]["callId"], "c1");
    assert_eq!(rows[2]["status"], "completed");
    assert_eq!(rows[2]["name"], rows[1]["name"]);
    let last = subs.last().unwrap();
    assert_eq!(last["status"], "completed");
    assert_eq!(last["title"], "explore · sonnet (anthropic)");
    // Subagent rows stay out of the parent timeline; the task card remains.
    assert!(events
        .iter()
        .all(|e| e["type"] != "timeline" || e["item"]["callId"] != "c1"));
    assert!(events
        .iter()
        .any(|e| e["item"]["callId"] == "task2" && e["item"]["detail"]["type"] == "sub_agent"));
    let reply = events
        .iter()
        .find(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    assert_eq!(reply["item"]["text"], "subagents events");
}

#[tokio::test]
async fn omp_running_subagents_end_canceled_on_interrupt() {
    let Some((provider, _dir)) = fake(true) else {
        return;
    };
    let events = collect(
        &provider,
        input("sa2", "omp subagents hang"),
        Value::Null,
        Some(Duration::from_millis(500)),
    )
    .await;
    let subs = subagent_events(&events);
    let last = subs.last().unwrap();
    assert_eq!(last["type"], "upsert");
    assert_eq!(last["status"], "canceled");
    assert_eq!(events.last().unwrap()["type"], "turn_canceled");
}

#[tokio::test]
async fn omp_history_replays_subagent_transcripts() {
    let Some((provider, _dir)) = fake(true) else {
        return;
    };
    collect(&provider, input("sa3", "omp subagents"), Value::Null, None).await;
    let handle = provider.persistence_handle("sa3").unwrap();
    let history = provider.load_history(handle).await.unwrap();
    let (subs, items): (Vec<&Value>, Vec<&Value>) = history
        .iter()
        .partition(|i| i["type"] == "provider_subagent");
    assert!(items.iter().any(|i| i["callId"] == "task2"), "{items:#?}");
    let events: Vec<&Value> = subs.iter().map(|s| &s["event"]).collect();
    let summary: Vec<String> = events
        .iter()
        .map(|e| {
            format!(
                "{}:{}:{}",
                e["type"].as_str().unwrap(),
                e["id"].as_str().unwrap(),
                e["status"]
                    .as_str()
                    .or(e["item"]["type"].as_str())
                    .unwrap_or("")
            )
        })
        .collect();
    assert_eq!(
        summary,
        [
            "upsert:s2:running",
            "timeline:s2:user_message",
            "timeline:s2:assistant_message",
            "timeline:s2:tool_call",
            "timeline:s2:tool_call",
            "upsert:g1:running",
            "timeline:g1:assistant_message",
            "upsert:g1:failed",
            "upsert:s2:completed",
        ]
    );
    assert_eq!(events[0]["title"], "explore · sonnet (anthropic)");
    assert_eq!(events[0]["toolCallId"], "task2");
    assert_eq!(events[0]["timestamp"], "2026-01-01T00:00:00.000Z");
    assert_eq!(events[1]["timestamp"], "2026-01-01T00:00:01.000Z");
    assert_eq!(events[5]["title"], "deep");
    assert_eq!(events[5]["toolCallId"], "gt");
}

async fn steer_into_turn(omp: bool) {
    let Some((provider, _dir)) = fake(omp) else {
        return;
    };
    let provider = Arc::new(provider);
    assert!(provider.supports_steer());
    // No session yet: the manager falls back to interrupt-and-queue.
    assert!(!provider
        .steer("st", "x".into(), vec![], None, true)
        .await
        .unwrap());
    let (tx, mut rx) = mpsc::channel(64);
    let (_cancel_tx, cancel) = watch::channel(false);
    let turn = tokio::spawn(provider.run_turn(input("st", "steerable"), tx, cancel));
    let mut events = Vec::new();
    // Wait for the turn to stream before steering.
    while let Some(ProviderEvent::Stream(event)) = rx.recv().await {
        let streaming = event["type"] == "timeline";
        events.push(event);
        if streaming {
            break;
        }
    }
    // Slash commands are not steered.
    assert!(!provider
        .steer("st", "/compact".into(), vec![], None, true)
        .await
        .unwrap());
    // They run beside the turn.
    assert!(provider.out_of_band("st", "compact").is_none());
    assert!(provider.out_of_band("st", "/review it").is_none());
    let compacted = provider.out_of_band("st", "/compact").unwrap();
    assert_eq!(compacted.await.unwrap(), Vec::<Value>::new());
    let refused = provider.out_of_band("st", "/compact boom").unwrap();
    assert_eq!(
        refused.await.unwrap()[0]["item"]["text"],
        "[Error] Failed to compact context: nothing to compact"
    );
    let set = provider.out_of_band("st", "/autocompact off").unwrap();
    assert_eq!(
        set.await.unwrap()[0]["item"]["text"],
        "Auto-compaction disabled."
    );
    assert!(provider
        .steer("st", "also this".into(), vec![], None, true)
        .await
        .unwrap());
    while let Some(ProviderEvent::Stream(event)) = rx.recv().await {
        events.push(event);
    }
    turn.await.unwrap();
    assert_eq!(events.last().unwrap()["type"], "turn_completed");
    let compactions = events.iter().filter(|e| e["item"]["type"] == "compaction");
    assert_eq!(compactions.count(), 4);
    assert!(
        events.iter().any(|e| e["item"]["text"]
            .as_str()
            .is_some_and(|t| t.contains("steered also this 0"))),
        "{events:#?}"
    );
    // Idle again: nothing to steer into.
    assert!(!provider
        .steer("st", "late".into(), vec![], None, true)
        .await
        .unwrap());
}

#[tokio::test]
async fn pi_steers_the_running_turn() {
    steer_into_turn(false).await;
}

#[tokio::test]
async fn omp_steers_the_running_turn() {
    steer_into_turn(true).await;
}

/// A two-turn session in the JSONL entry-tree format, as Pi and OMP write it.
fn tree_session(dir: &std::path::Path) -> String {
    let file = dir.join("tree.jsonl");
    let lines = [
        json!({ "type": "session", "id": "s0" }),
        json!({ "type": "message", "id": "u1", "parentId": "s0",
            "message": { "role": "user", "content": "first" } }),
        json!({ "type": "message", "id": "a1", "parentId": "u1",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "one" }] } }),
        json!({ "type": "message", "id": "u2", "parentId": "a1",
            "message": { "role": "user", "content": [{ "type": "text", "text": "second" }] } }),
        json!({ "type": "message", "id": "a2", "parentId": "u2",
            "message": { "role": "assistant", "content": [{ "type": "text", "text": "two" }] } }),
    ];
    let body: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(&file, body.join("\n") + "\n").unwrap();
    file.to_string_lossy().into_owned()
}

fn user_rows(history: &[Value]) -> Vec<(String, String)> {
    history
        .iter()
        .filter(|i| i["type"] == "user_message")
        .map(|i| {
            (
                i["text"].as_str().unwrap_or("").to_string(),
                i["messageId"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

async fn rewind_moves_the_branch(omp: bool) {
    let Some((provider, dir)) = fake(omp) else {
        return;
    };
    assert_eq!(provider.capabilities()["supportsRewindConversation"], true);
    let file = tree_session(&dir.0);
    let persistence = json!({ "provider": provider.id(), "sessionId": "s", "nativeHandle": file });
    // Stored history names each user message by its entry.
    let history = provider.load_history(persistence.clone()).await.unwrap();
    assert_eq!(
        user_rows(&history),
        [
            ("first".into(), "u1".into()),
            ("second".into(), "u2".into())
        ]
    );
    let mut agent = input("rw", "");
    agent.persistence = Some(persistence.clone());
    // Unknown targets and file rewinds are rejected.
    let err = provider
        .rewind("s", "nope", "conversation", &agent)
        .await
        .unwrap_err();
    assert!(err.contains("was not found"), "{err}");
    assert!(provider.rewind("s", "u2", "files", &agent).await.is_err());
    provider
        .rewind("s", "u2", "conversation", &agent)
        .await
        .unwrap();
    let history = provider.load_history(persistence.clone()).await.unwrap();
    assert_eq!(user_rows(&history), [("first".into(), "u1".into())]);
    assert!(history.iter().any(|i| i["text"] == "one"));
    assert!(!history.iter().any(|i| i["text"] == "two"));
    // Rewinding the first message empties the conversation.
    provider
        .rewind("s", "u1", "conversation", &agent)
        .await
        .unwrap();
    assert!(provider.load_history(persistence).await.unwrap().is_empty());
    let _ = provider.close("rw").await;
}

#[tokio::test]
async fn pi_rewinds_through_the_tree_extension() {
    rewind_moves_the_branch(false).await;
}

#[tokio::test]
async fn omp_rewinds_by_branching() {
    rewind_moves_the_branch(true).await;
}

#[tokio::test]
async fn rewind_needs_a_session() {
    let Some((provider, _dir)) = fake(false) else {
        return;
    };
    let err = provider
        .rewind("", "u1", "conversation", &input("none", ""))
        .await
        .unwrap_err();
    assert!(err.contains("not ready"), "{err}");
}

#[test]
fn live_user_messages_carry_their_entry_ids() {
    let mut pi = TurnMapper::new(PiFlavor::pi(), "s");
    let marker = format!(
        "FROGG_SUBMITTED_USER_ENTRY {}",
        json!({ "entry": { "id": "e1", "parentId": null, "text": "hi" } })
    );
    let notify = json!({ "type": "extension_ui_request", "id": "n", "method": "notify",
        "message": marker });
    let out = pi.on_event(&notify);
    assert_eq!(
        out[0]["item"],
        json!({ "type": "user_message", "text": "hi", "messageId": "e1" })
    );
    assert!(pi.on_event(&notify).is_empty(), "each entry once");

    let mut omp = TurnMapper::new(PiFlavor::omp(), "s");
    let end = json!({ "type": "message_end",
        "message": { "role": "user", "id": "o1", "content": [{ "type": "text", "text": "yo" }] } });
    let out = omp.on_event(&end);
    assert_eq!(
        out[0]["item"],
        json!({ "type": "user_message", "text": "yo", "messageId": "o1" })
    );
    assert!(omp.on_event(&end).is_empty());
    let bare = json!({ "type": "message_end", "message": { "role": "user", "content": "x" } });
    assert!(omp.on_event(&bare).is_empty());
}

#[test]
fn user_ids_pair_from_the_end() {
    let mut items = vec![
        json!({ "type": "assistant_message", "text": "summary" }),
        json!({ "type": "user_message", "text": "b" }),
        json!({ "type": "user_message", "text": "c" }),
    ];
    let entries = vec![
        json!({ "id": "a", "text": "a" }),
        json!({ "id": "b", "text": "b" }),
        json!({ "id": "c", "text": "c" }),
    ];
    attach_user_ids(&mut items, &entries);
    assert_eq!(items[1]["messageId"], "b");
    assert_eq!(items[2]["messageId"], "c");
}

#[tokio::test]
async fn a_chat_runs_on_the_account_chosen_for_it() {
    let Some((mut provider, dir)) = fake(false) else {
        return;
    };
    let config = json!({ "providerAccounts": { "pi": { "enabled": true, "accounts": [
        { "id": "work", "name": "Work", "provider": "pi", "configDir": "/acc/work" },
    ] } } });
    std::fs::write(dir.0.join("config.json"), config.to_string()).unwrap();
    provider.flavor.frogg_home = Some(dir.0.clone());
    let on = |agent: &str, account: &str| TurnInput {
        provider_account_id: Some(Some(account.into())),
        ..input(agent, "launch")
    };
    let events = collect(&provider, on("a", "work"), Value::Null, None).await;
    assert_eq!(launch_reply(&events)["account"], "/acc/work");
    let events = collect(&provider, on("b", "deleted"), Value::Null, None).await;
    let failed = events.last().unwrap();
    assert_eq!(failed["type"], "turn_failed");
    assert!(failed["error"]
        .as_str()
        .unwrap()
        .contains("no longer exists"));
    // The provider's own setting wins.
    provider
        .flavor
        .env
        .push(("PI_CONFIG_DIR".into(), "/set".into()));
    let events = collect(&provider, on("c", "work"), Value::Null, None).await;
    assert_eq!(launch_reply(&events)["account"], "/set");
}

#[tokio::test]
async fn the_params_of_a_provider_reach_the_program_and_the_import_list() {
    for omp in [false, true] {
        let Some((base, dir)) = fake(omp) else { return };
        let sessions = dir.0.join("elsewhere");
        std::fs::create_dir_all(&sessions).unwrap();
        let spec = super::super::provider::ProviderSpec {
            id: "mine".into(),
            extends: if omp { "omp" } else { "pi" }.into(),
            command: Some(base.flavor.command.clone()),
            env: base.flavor.env.iter().cloned().collect(),
            params: json!({ "sessionDir": sessions, "rpcTimeoutMs": 7000,
                "extensionTimeoutMs": 8000, "smolModel": "tiny", "planModel": "big" }),
            ..Default::default()
        };
        let provider = PiProvider::from_spec(&spec);
        let flavor = &provider.flavor;
        let extension = Duration::from_secs(if omp { 30 } else { 8 });
        assert_eq!(flavor.timeouts.rpc, Duration::from_secs(7));
        assert_eq!(flavor.timeouts.extension, extension);
        let launch = Launch {
            approval: omp.then_some("yolo"),
            ..Default::default()
        };
        let argv = launch_argv(flavor, &input("p", "hi"), &launch).join(" ");
        assert_eq!(argv.contains("--smol tiny --plan big"), omp, "{argv}");
        let key = flavor.layout().session_dir_env;
        let set: Vec<_> = flavor.env.iter().filter(|(k, _)| k == key).collect();
        assert_eq!(set.len(), 1);
        assert_eq!(set[0].1, sessions.to_string_lossy());

        let header = json!({ "type": "session", "id": "s1", "cwd": dir.0 });
        let said = json!({ "type": "message", "message": { "role": "user", "content": "hello" } });
        std::fs::write(sessions.join("a.jsonl"), format!("{header}\n{said}\n")).unwrap();
        let cwd = dir.0.to_string_lossy().into_owned();
        let found = provider.importable_sessions(Some(cwd), 5).await.unwrap();
        assert_eq!(found.as_array().unwrap().len(), 1, "{found}");
    }
}

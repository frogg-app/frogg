use super::*;

fn no_terminals(_: &str) -> Option<(String, Option<i64>)> {
    None
}

fn items(events: &[Value]) -> Vec<Value> {
    events
        .iter()
        .filter(|e| e["type"] == "timeline")
        .map(|e| e["item"].clone())
        .collect()
}

/// acp-agent.test.ts: "emits assistant and reasoning chunks as deltas ...".
/// User echo chunks are dropped here: the manager records the prompt itself.
#[test]
fn maps_message_and_thought_chunks() {
    let mut t = Translator::new("acp", false);
    let mut events = Vec::new();
    for update in [
        json!({ "sessionUpdate": "agent_message_chunk", "messageId": "assistant-1", "content": { "type": "text", "text": "Hey!" } }),
        json!({ "sessionUpdate": "agent_message_chunk", "messageId": "assistant-1", "content": { "type": "text", "text": " How are you?" } }),
        json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "thought-1", "content": { "type": "text", "text": "Thinking" } }),
        json!({ "sessionUpdate": "agent_thought_chunk", "messageId": "thought-1", "content": { "type": "text", "text": " more" } }),
        json!({ "sessionUpdate": "user_message_chunk", "messageId": "user-1", "content": { "type": "text", "text": "hel" } }),
        json!({ "sessionUpdate": "agent_message_chunk", "messageId": "assistant-2", "content": { "type": "text", "text": "" } }),
    ] {
        events.extend(t.translate(&update, &no_terminals));
    }
    assert_eq!(
        items(&events),
        vec![
            json!({ "type": "assistant_message", "text": "Hey!", "messageId": "assistant-1" }),
            json!({ "type": "assistant_message", "text": " How are you?", "messageId": "assistant-1" }),
            json!({ "type": "reasoning", "text": "Thinking" }),
            json!({ "type": "reasoning", "text": " more" }),
        ]
    );
}

/// "assigns one fallback ID per contiguous assistant message".
#[test]
fn fallback_message_ids_per_contiguous_message() {
    let mut t = Translator::new("acp", false);
    let chunk = |text: &str| json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } });
    let mut events = Vec::new();
    events.extend(t.translate(&chunk("First"), &no_terminals));
    events.extend(t.translate(&chunk(" message"), &no_terminals));
    events.extend(t.translate(
        &json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "Next" } }),
        &no_terminals,
    ));
    events.extend(t.translate(&chunk("Second message"), &no_terminals));
    let ids: Vec<Value> = items(&events)
        .into_iter()
        .filter(|i| i["type"] == "assistant_message")
        .map(|i| i["messageId"].clone())
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(ids[0].is_string());
    assert_eq!(ids[0], ids[1]);
    assert_ne!(ids[0], ids[2]);
}

#[test]
fn maps_tool_calls_and_merges_updates() {
    let mut t = Translator::new("acp", false);
    let first = t.translate(
        &json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run ls", "kind": "execute",
                 "status": "in_progress", "rawInput": { "command": "ls", "args": ["-la"] } }),
        &no_terminals,
    );
    assert_eq!(
        items(&first)[0],
        json!({
            "type": "tool_call", "callId": "t1", "name": "execute",
            "detail": { "type": "shell", "command": "ls -la" },
            "metadata": { "kind": "execute", "title": "Run ls" },
            "status": "running", "error": null,
        })
    );
    let done = t.translate(
        &json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
                 "rawOutput": { "output": "a b", "exitCode": 0 } }),
        &no_terminals,
    );
    let item = &items(&done)[0];
    assert_eq!(item["status"], "completed");
    assert_eq!(item["detail"]["command"], "ls -la");
    assert_eq!(item["detail"]["output"], "a b");
    assert_eq!(item["detail"]["exitCode"], 0);

    let failed = t.translate(
        &json!({ "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Edit", "kind": "edit",
                 "status": "failed", "rawOutput": { "message": "nope" },
                 "locations": [{ "path": "/a.rs" }],
                 "content": [{ "type": "diff", "path": "/a.rs", "oldText": "x", "newText": "y" }] }),
        &no_terminals,
    );
    let item = &items(&failed)[0];
    assert_eq!(item["status"], "failed");
    assert_eq!(item["error"], json!({ "message": "nope" }));
    assert_eq!(
        item["detail"],
        json!({ "type": "edit", "filePath": "/a.rs", "oldString": "x", "newString": "y" })
    );
}

#[test]
fn terminal_content_feeds_shell_detail() {
    let mut t = Translator::new("acp", false);
    let lookup = |id: &str| (id == "term-1").then(|| ("out\n".to_string(), Some(3)));
    let events = t.translate(
        &json!({ "sessionUpdate": "tool_call", "toolCallId": "t", "title": "cargo test", "kind": "execute",
                 "content": [{ "type": "terminal", "terminalId": "term-1" }] }),
        &lookup,
    );
    let detail = &items(&events)[0]["detail"];
    assert_eq!(detail["output"], "out\n");
    assert_eq!(detail["exitCode"], 3);
    assert_eq!(detail["command"], "cargo test");
}

#[test]
fn maps_plan_to_todo_and_usage() {
    let mut t = Translator::new("acp", false);
    let events = t.translate(
        &json!({ "sessionUpdate": "plan", "entries": [
            { "content": "a", "status": "completed", "priority": "high" },
            { "content": "b", "status": "in_progress", "priority": "low" },
        ]}),
        &no_terminals,
    );
    assert_eq!(
        items(&events)[0],
        json!({ "type": "todo", "items": [
            { "text": "a", "completed": true }, { "text": "b", "completed": false },
        ]})
    );
    // "maps ACP usage fields into Frogg usage".
    assert_eq!(
        map_usage(Some(
            &json!({ "inputTokens": 11, "outputTokens": 7, "totalTokens": 18, "cachedReadTokens": 5 })
        )),
        Some(json!({ "inputTokens": 11, "outputTokens": 7, "cachedInputTokens": 5 }))
    );
    assert_eq!(map_usage(None), None);
}

#[test]
fn mode_updates_and_session_state() {
    let mut t = Translator::new("acp", false);
    t.apply_session_state(&json!({
        "sessionId": "s",
        "modes": { "currentModeId": "ask", "availableModes": [
            { "id": "ask", "name": "Ask", "description": "Ask first" }, { "id": "code", "name": "Code" },
        ]},
    }));
    assert_eq!(t.current_mode.as_deref(), Some("ask"));
    assert_eq!(
        t.available_modes,
        vec![
            json!({ "id": "ask", "label": "Ask", "description": "Ask first" }),
            json!({ "id": "code", "label": "Code" }),
        ]
    );
    let events = t.translate(
        &json!({ "sessionUpdate": "current_mode_update", "currentModeId": "code" }),
        &no_terminals,
    );
    assert_eq!(events[0]["type"], "mode_changed");
    assert_eq!(events[0]["currentModeId"], "code");

    // "falls back to config options when explicit mode state is absent".
    let mut t = Translator::new("acp", false);
    t.apply_session_state(&json!({ "configOptions": [{
        "id": "mode", "type": "select", "category": "mode", "currentValue": "plan", "name": "Mode",
        "options": [{ "value": "agent", "name": "Agent" }, { "value": "plan", "name": "Plan" }],
    }]}));
    assert_eq!(t.current_mode.as_deref(), Some("plan"));
    assert_eq!(t.available_modes.len(), 2);
    assert!(!t.modes_from_state);
}

#[test]
fn copilot_session_state_adds_allow_all() {
    let mut t = Translator::new("copilot", true);
    t.apply_session_state(&json!({
        "modes": { "currentModeId": COPILOT_AUTOPILOT_MODE_ID, "availableModes": [
            { "id": COPILOT_AGENT_MODE_ID, "name": "Agent" },
            { "id": COPILOT_AUTOPILOT_MODE_ID, "name": "Autopilot" },
        ]},
    }));
    let ids: Vec<&str> = t
        .available_modes
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert_eq!(ids, vec![COPILOT_AGENT_MODE_ID, COPILOT_ALLOW_ALL_MODE_ID]);
    assert_eq!(t.current_mode.as_deref(), Some(COPILOT_AGENT_MODE_ID));
}

/// "passes generic ACP permission requests through to the user".
#[test]
fn maps_permission_requests_and_answers() {
    let params = json!({
        "sessionId": "session-1",
        "toolCall": { "toolCallId": "tool-1", "title": "Edit file", "kind": "edit", "status": "pending" },
        "options": [
            { "optionId": "allow-once", "name": "Allow", "kind": "allow_once" },
            { "optionId": "reject-once", "name": "Reject", "kind": "reject_once" },
        ],
    });
    let snapshot = merge_tool_snapshot("tool-1", &params["toolCall"], None);
    let request = permission_request("cursor", "req-1", &params, &snapshot);
    assert_eq!(request["id"], "req-1");
    assert_eq!(request["kind"], "tool");
    assert_eq!(request["name"], "edit");
    assert_eq!(
        request["actions"],
        json!([
            { "id": "allow-once", "label": "Allow", "behavior": "allow" },
            { "id": "reject-once", "label": "Reject", "behavior": "deny" },
        ])
    );
    let options = params["options"].as_array().unwrap();
    assert_eq!(
        permission_outcome(options, &json!({ "behavior": "allow" })),
        json!({ "outcome": { "outcome": "selected", "optionId": "allow-once" } })
    );
    assert_eq!(
        permission_outcome(options, &json!({ "behavior": "deny" })),
        json!({ "outcome": { "outcome": "selected", "optionId": "reject-once" } })
    );
    // A selected action whose behavior does not match is not taken.
    assert_eq!(
        permission_outcome(
            options,
            &json!({ "behavior": "deny", "selectedActionId": "allow-once" })
        ),
        json!({ "outcome": { "outcome": "cancelled" } })
    );
}

/// "preserves ACP chooser actions and returns the selected option".
#[test]
fn chooser_permission_requests() {
    let params = json!({
        "sessionId": "session-1",
        "toolCall": { "toolCallId": "question-1", "title": "AskUserQuestion", "status": "pending",
            "content": [{ "type": "content", "content": { "type": "text", "text": "Which path should Frogg take?" } }] },
        "options": [
            { "optionId": "q0_opt_0", "name": "Narrow fix", "kind": "allow_once" },
            { "optionId": "q0_opt_1", "name": "Protocol fix", "kind": "allow_once" },
            { "optionId": "q0_skip", "name": "Skip", "kind": "reject_once" },
        ],
    });
    let options = params["options"].as_array().unwrap();
    assert!(is_chooser(options));
    let snapshot = merge_tool_snapshot("question-1", &params["toolCall"], None);
    let request = permission_request("kimi", "r", &params, &snapshot);
    assert_eq!(
        request["detail"],
        json!({ "type": "plain_text", "label": "AskUserQuestion",
                "text": "Which path should Frogg take?", "icon": "wrench" })
    );
    assert_eq!(
        permission_outcome(
            options,
            &json!({ "behavior": "allow", "selectedActionId": "q0_opt_1" })
        ),
        json!({ "outcome": { "outcome": "selected", "optionId": "q0_opt_1" } })
    );
}

// ---------------------------------------------------------------------------
// Integration: the provider against the scripted fake agent.

#[cfg(unix)]
mod fake_agent {
    use super::*;

    fn provider() -> AcpProvider {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fake-acp-agent.py"
        );
        AcpProvider::new(AcpConfig::generic(
            "fake-acp",
            vec!["python3".into(), "-I".into(), script.into()],
        ))
    }

    fn input(agent: &str, session: &str, prompt: &str) -> TurnInput {
        TurnInput {
            agent_id: agent.into(),
            cwd: std::env::temp_dir().to_string_lossy().into(),
            prompt: prompt.into(),
            session_id: session.into(),
            model: None,
            mode_id: None,
            thinking_option_id: None,
            provider_options: None,
            provider_account_id: None,
            persistence: None,
            config: serde_json::Value::Null,
            ..Default::default()
        }
    }

    /// Runs a turn; `on_permission` answers prompts (None drops the reply).
    async fn turn(
        provider: &AcpProvider,
        input: TurnInput,
        on_permission: Option<Value>,
        cancel_after_first: bool,
    ) -> Vec<Value> {
        let (tx, mut rx) = mpsc::channel(64);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let task = tokio::spawn(provider.run_turn(input, tx, cancel_rx));
        let mut events = Vec::new();
        let deadline = tokio::time::sleep(Duration::from_secs(20));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                event = rx.recv() => match event {
                    Some(ProviderEvent::Stream(event)) => {
                        let is_tool = event["item"]["type"] == "tool_call";
                        events.push(event);
                        if cancel_after_first && is_tool {
                            let _ = cancel_tx.send(true);
                        }
                    }
                    Some(ProviderEvent::Permission { request, reply }) => {
                        events.push(json!({ "type": "permission", "request": request }));
                        if let Some(answer) = on_permission.clone() {
                            let _ = reply.send(answer);
                        }
                    }
                    None => break,
                },
                _ = &mut deadline => panic!("turn timed out: {events:#?}"),
            }
        }
        task.await.unwrap();
        events
    }

    fn types(events: &[Value]) -> Vec<String> {
        events
            .iter()
            .map(|e| e["type"].as_str().unwrap_or("").to_string())
            .collect()
    }

    #[tokio::test]
    async fn full_turn_then_reuses_session() {
        let provider = provider();
        let events = turn(&provider, input("a1", "frogg-uuid", "hi"), None, false).await;
        let kinds = types(&events);
        assert_eq!(kinds[0], "thread_started");
        assert_eq!(events[0]["sessionId"], "acp-1");
        assert_eq!(kinds[1], "turn_started");
        let timeline = items(&events);
        assert_eq!(
            timeline[0],
            json!({ "type": "reasoning", "text": "thinking" })
        );
        assert_eq!(timeline[1]["text"], "Hello");
        assert_eq!(timeline[2]["text"], " world");
        assert_eq!(timeline[3]["status"], "running");
        assert_eq!(timeline[4]["status"], "completed");
        assert_eq!(timeline[4]["detail"]["filePath"], "/tmp/a.txt");
        assert_eq!(timeline[4]["detail"]["content"], "file body");
        assert_eq!(timeline[5]["type"], "todo");
        let last = events.last().unwrap();
        assert_eq!(last["type"], "turn_completed");
        assert_eq!(
            last["usage"],
            json!({ "inputTokens": 11, "outputTokens": 7, "cachedInputTokens": 5 })
        );
        assert_eq!(
            provider.persistence_metadata("acp-1"),
            Some(json!({ "title": "Fake title" }))
        );

        // Second turn: same process and session, no new thread_started; the
        // configured mode is applied first.
        let mut next = input("a1", "acp-1", "again");
        next.mode_id = Some("plan".into());
        let events = turn(&provider, next, None, false).await;
        let kinds = types(&events);
        assert_eq!(kinds[0], "turn_started");
        assert_eq!(events[1]["type"], "mode_changed");
        assert_eq!(events[1]["currentModeId"], "plan");
        assert_eq!(kinds.last().unwrap(), "turn_completed");
    }

    #[tokio::test]
    async fn permission_round_trip() {
        let provider = provider();
        let events = turn(
            &provider,
            input("a2", "x", "please ask permission"),
            Some(json!({ "behavior": "allow" })),
            false,
        )
        .await;
        let permission = events.iter().find(|e| e["type"] == "permission").unwrap();
        assert_eq!(permission["request"]["title"], "Edit file");
        assert_eq!(permission["request"]["detail"]["filePath"], "/tmp/x.txt");
        let texts: Vec<Value> = items(&events)
            .into_iter()
            .filter(|i| i["type"] == "assistant_message")
            .map(|i| i["text"].clone())
            .collect();
        assert_eq!(texts, vec![json!("chose allow-once")]);
        assert_eq!(events.last().unwrap()["type"], "turn_completed");

        let events = turn(
            &provider,
            input("a2", "acp-1", "permission again"),
            Some(json!({ "behavior": "deny" })),
            false,
        )
        .await;
        assert!(items(&events)
            .iter()
            .any(|i| i["text"] == "chose reject-once"));
    }

    #[tokio::test]
    async fn cancel_ends_turn_canceled() {
        let provider = provider();
        let events = turn(&provider, input("a3", "x", "wait please"), None, true).await;
        let last = events.last().unwrap();
        assert_eq!(last["type"], "turn_canceled");
        // The running tool call is closed out as canceled.
        let canceled = items(&events)
            .into_iter()
            .rfind(|i| i["callId"] == "t-wait")
            .unwrap();
        assert_eq!(canceled["status"], "canceled");
        // The session survives the cancel.
        let events = turn(&provider, input("a3", "acp-1", "hi"), None, false).await;
        assert_eq!(events.last().unwrap()["type"], "turn_completed");
    }

    #[tokio::test]
    async fn serves_terminals() {
        let provider = provider();
        let events = turn(&provider, input("a4", "x", "use a terminal"), None, false).await;
        assert!(
            items(&events).iter().any(|i| i["text"] == "term-ok"),
            "{events:#?}"
        );
    }

    #[tokio::test]
    async fn missing_binary_fails_the_turn() {
        let provider = AcpProvider::new(AcpConfig::generic(
            "nope",
            vec!["/nonexistent/acp-agent".into()],
        ));
        let events = turn(&provider, input("a5", "x", "hi"), None, false).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], "turn_failed");
    }
}

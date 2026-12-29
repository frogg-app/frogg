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

/// Hermes offers `allow_always` twice, for the session and for good: one approval, not a question.
#[test]
fn scopes_of_an_approval_are_not_a_chooser() {
    let option = |id: &str, kind: &str| json!({ "optionId": id, "name": id, "kind": kind });
    let options = [
        option("allow_once", "allow_once"),
        option("allow_session", "allow_always"),
        option("allow_always", "allow_always"),
        option("deny", "reject_once"),
        option("deny_always", "reject_always"),
    ];
    assert!(!is_chooser(&options));
    assert_eq!(
        permission_outcome(&options, &json!({ "behavior": "allow" })),
        json!({ "outcome": { "outcome": "selected", "optionId": "allow_once" } })
    );
    assert!(is_chooser(&options[1..]));
}

/// Hermes runs every session's commands in one process, which would keep the first agent's id.
#[test]
fn a_shared_process_is_not_told_whose_it_is() {
    let env = |id: &str| {
        let spec = super::super::provider::ProviderSpec {
            id: id.into(),
            extends: "acp".into(),
            command: Some(vec![id.into(), "acp".into()]),
            ..Default::default()
        };
        let own = ["FROGG_AGENT_ID", "FROGG_AGENT_CWD", "MINE"].map(|k| (k.into(), "x".into()));
        AcpConfig::from_spec(&spec).session_env(own.to_vec()).len()
    };
    assert_eq!((env("hermes"), env("gemini")), (1, 3));
}

#[test]
fn usage_updates_fill_the_context_window() {
    let mut t = Translator::new("hermes", false);
    let update = |t: &mut Translator, used: u64| {
        let update = json!({ "sessionUpdate": "usage_update", "size": 200000, "used": used });
        t.translate(&update, &no_terminals)
    };
    assert_eq!(
        update(&mut t, 80),
        vec![json!({ "type": "usage_updated", "provider": "hermes",
            "usage": { "contextWindowMaxTokens": 200000, "contextWindowUsedTokens": 80 } })]
    );
    let all = json!({ "inputTokens": 20, "outputTokens": 10,
        "contextWindowMaxTokens": 200000, "contextWindowUsedTokens": 80 });
    let turn = json!({ "inputTokens": 20, "outputTokens": 10 });
    assert_eq!(t.finish_usage(Some(&turn)), Some(all));
    let later = update(&mut t, 108);
    assert_eq!(later[0]["usage"]["contextWindowUsedTokens"], 108);
    assert_eq!(later[0]["usage"]["inputTokens"], 20);
    // Not the last turn's tokens again.
    assert_eq!(t.finish_usage(None), None);
    let unknown = json!({ "sessionUpdate": "usage_update", "size": 0, "used": 1 });
    assert!(t.translate(&unknown, &no_terminals).is_empty());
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

#[test]
fn from_spec_applies_params_and_vendor_quirks() {
    use super::super::provider::ProviderSpec;
    let spec = ProviderSpec {
        id: "gemini".into(),
        extends: "acp".into(),
        command: Some(vec!["gemini".into(), "--acp".into()]),
        params: json!({ "supportsMcpServers": false,
                        "clientCapabilities": { "fs": { "readTextFile": true }, "terminal": false } }),
        ..Default::default()
    };
    let cfg = AcpConfig::from_spec(&spec);
    assert_eq!(cfg.capabilities["supportsMcpServers"], false);
    assert_eq!(
        cfg.client_capabilities,
        json!({ "fs": { "readTextFile": true, "writeTextFile": false }, "terminal": false })
    );
    assert!(cfg.wait_for_commands.is_none() && !cfg.kiro_commands);
    let kiro = AcpConfig::from_spec(&ProviderSpec {
        id: "kiro".into(),
        extends: "acp".into(),
        ..Default::default()
    });
    assert!(kiro.kiro_commands && kiro.wait_for_commands.is_some());
    let cursor = AcpConfig::from_spec(&ProviderSpec {
        id: "cursor".into(),
        extends: "acp".into(),
        ..Default::default()
    });
    assert!(cursor.client_meta.is_some() && cursor.wait_for_commands.is_some());
    // Copilot takes no generic params.
    let copilot = AcpConfig::from_spec(&ProviderSpec {
        id: "copilot".into(),
        extends: "copilot".into(),
        params: json!({ "supportsMcpServers": false }),
        ..Default::default()
    });
    assert_eq!(copilot.capabilities["supportsMcpServers"], true);
}

#[test]
fn normalizes_mcp_servers() {
    let servers = json!({
        "local": { "type": "stdio", "command": "srv", "env": { "A": "1" } },
        "web": { "type": "http", "url": "http://x/mcp", "headers": { "Authorization": "Bearer t" } },
        "events": { "type": "sse", "url": "http://y/sse" },
    });
    let mut out = acp_mcp_servers(Some(&servers));
    out.sort_by_key(|s| s["name"].as_str().unwrap().to_string());
    assert_eq!(
        out,
        vec![
            json!({ "type": "sse", "name": "events", "url": "http://y/sse", "headers": [] }),
            json!({ "name": "local", "command": "srv", "args": [], "env": [{ "name": "A", "value": "1" }] }),
            json!({ "type": "http", "name": "web", "url": "http://x/mcp",
                    "headers": [{ "name": "Authorization", "value": "Bearer t" }] }),
        ]
    );
    assert!(acp_mcp_servers(None).is_empty());
}

#[test]
fn maps_kiro_and_standard_commands() {
    let commands = kiro_commands(&json!({
        "commands": [{ "name": "/agent", "description": "Switch", "meta": { "hint": "<name>" } },
                     { "name": "/agent" }, "junk", { "name": "  " }],
        "prompts": [{ "name": "review", "serverName": "skill:review" }, { "name": "notes", "serverName": "mcp" }],
    }));
    assert_eq!(
        commands,
        vec![
            json!({ "name": "agent", "description": "Switch", "argumentHint": "<name>", "kind": "command" }),
            json!({ "name": "review", "description": "", "argumentHint": "", "kind": "skill" }),
            json!({ "name": "notes", "description": "", "argumentHint": "", "kind": "command" }),
        ]
    );
    let mut t = Translator::new("acp", false);
    t.translate(
        &json!({ "sessionUpdate": "available_commands_update",
                 "availableCommands": [{ "name": "compact", "description": "Compact" }] }),
        &no_terminals,
    );
    assert!(t.commands_ready);
    assert_eq!(
        t.commands,
        vec![
            json!({ "name": "compact", "description": "Compact", "argumentHint": "", "kind": "command" })
        ]
    );
}

#[test]
fn derives_models_from_config_options() {
    let options = vec![json!({
        "id": "model", "type": "select", "category": "model", "currentValue": "b",
        "options": [{ "value": "a", "name": "A" },
                    { "group": "pro", "name": "Pro", "options": [{ "value": "b", "name": "B" }] }],
    })];
    assert_eq!(
        derive_models("cursor", None, &options),
        json!([
            { "provider": "cursor", "id": "a", "label": "A", "isDefault": false },
            { "provider": "cursor", "id": "b", "label": "B", "isDefault": true, "metadata": { "group": "pro" } },
        ])
    );
}

/// As `agy acp` 1.6.5 answers `session/new`.
#[test]
fn antigravity_models_are_not_listed_once_per_level() {
    let models = json!({ "currentModelId": "gemini-x-high", "availableModels": [
        { "modelId": "gemini-x-high", "name": "Gemini X (High)" },
        { "modelId": "gemini-x-low", "name": "Gemini X (Low)" },
    ]});
    let options = vec![
        json!({ "id": "model", "type": "select", "category": "model", "currentValue": "gemini-x",
                "options": [{ "value": "gemini-x", "name": "Gemini X" }] }),
        json!({ "id": "thought_level", "type": "select", "category": "thought_level",
                "currentValue": "high", "options": [{ "value": "low", "name": "Low" },
                                                    { "value": "high", "name": "High" }] }),
    ];
    let listed = derive_models("antigravity", Some(&models), &options);
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], "gemini-x");
    assert_eq!(listed[0]["defaultThinkingOptionId"], "high");
    assert_eq!(listed[0]["thinkingOptions"].as_array().unwrap().len(), 2);
    // Without the options its list is all there is, and other agents keep theirs.
    let ids = |v: Value| v.as_array().unwrap().len();
    assert_eq!(ids(derive_models("antigravity", Some(&models), &[])), 2);
    assert_eq!(ids(derive_models("other", Some(&models), &options)), 2);
}

#[test]
fn prompt_blocks_carry_images() {
    let input = TurnInput {
        prompt: "look".into(),
        images: vec![super::super::provider::ImageInput {
            data: "AAAA".into(),
            mime_type: "image/png".into(),
            path: None,
        }],
        ..Default::default()
    };
    assert_eq!(
        prompt_blocks(&input),
        vec![
            json!({ "type": "text", "text": "look" }),
            json!({ "type": "image", "data": "AAAA", "mimeType": "image/png" }),
        ]
    );
}

// ---------------------------------------------------------------------------
// Integration: the provider against the scripted fake agent.

#[cfg(unix)]
mod fake_agent {
    use super::*;

    fn script_command() -> Vec<String> {
        let script = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/fake-acp-agent.py"
        );
        vec!["python3".into(), "-I".into(), script.into()]
    }

    fn fake_config() -> AcpConfig {
        AcpConfig {
            wait_for_commands: Some(Duration::from_secs(5)),
            ..AcpConfig::generic("fake-acp", script_command())
        }
    }

    fn provider() -> AcpProvider {
        AcpProvider::new(fake_config())
    }

    fn cwd() -> String {
        std::env::temp_dir().to_string_lossy().into()
    }

    fn texts(events: &[Value]) -> Vec<Value> {
        items(events)
            .into_iter()
            .filter(|i| i["type"] == "assistant_message")
            .map(|i| i["text"].clone())
            .collect()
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
                    Some(ProviderEvent::DeferredPermission { .. }) => {}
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
        let events = turn(&provider, input("a1", "", "hi"), None, false).await;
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
    async fn what_the_agent_does_between_turns_reaches_the_chat() {
        let provider = provider();
        let (sink, mut idle) = mpsc::unbounded_channel();
        provider.watch_background(sink);
        turn(&provider, input("a", "", "later"), None, false).await;
        // Listing commands does not swallow anything.
        let commands = provider.list_commands(Some("a"), &cwd(), json!({}));
        assert_eq!(commands.await.unwrap()[0]["name"], "compact");
        let mut said = Vec::new();
        while !said.contains(&json!("chose allow-once")) {
            let next = tokio::time::timeout(Duration::from_secs(20), idle.recv());
            match next.await.expect("nothing came").unwrap() {
                Background::Event { agent_id, event } => {
                    assert_eq!(agent_id, "a");
                    said.push(event["item"]["text"].clone());
                }
                Background::Turn { mut events, .. } => {
                    let Some(ProviderEvent::Permission { reply, .. }) = events.recv().await else {
                        panic!("no question");
                    };
                    reply.send(json!({ "behavior": "allow" })).unwrap();
                    let Some(ProviderEvent::Stream(end)) = events.recv().await else {
                        panic!("no end");
                    };
                    assert_eq!(end["type"], "turn_completed");
                }
            }
        }
        assert_eq!(said, [json!("still here"), json!("chose allow-once")]);
        // The next turn starts with its own reply, and still reads the session.
        let events = turn(&provider, input("a", "acp-1", "whoami"), None, false).await;
        assert_eq!(texts(&events).len(), 1, "{events:?}");

        // One that dies is started again by the next message.
        turn(&provider, input("a", "acp-1", "die"), None, false).await;
        for _ in 0..200 {
            if provider.inner.sessions.lock().unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the dead session is kept");
    }

    #[tokio::test]
    async fn a_session_that_cannot_be_reopened_fails_the_turn() {
        let failure = |events: Vec<Value>| {
            assert_eq!(types(&events), ["turn_failed"], "{events:?}");
            events[0]["error"].as_str().unwrap().to_owned()
        };
        // A new process does not know the session of the one before.
        let known = provider();
        let events = turn(&known, input("a", "acp-9", "hi"), None, false).await;
        assert_eq!(
            failure(events),
            "Failed to resume fake-acp session: Resource not found"
        );
        assert!(known.inner.sessions.lock().unwrap().is_empty());
        // Reported ids can look like the ones the manager makes up.
        let id = uuid::Uuid::new_v4().to_string();
        let mut reported = input("a", &id, "hi");
        reported.persistence = Some(json!({ "sessionId": id, "nativeHandle": id }));
        failure(turn(&known, reported, None, false).await);
        let events = turn(&known, input("a", &id, "hi"), None, false).await;
        assert_eq!(events[0]["sessionId"], "acp-1");
        assert!(known.can_reopen("a"));

        let mut config = fake_config();
        config.env.push(("FAKE_ACP_NO_LOAD".into(), "1".into()));
        let forgetful = AcpProvider::new(config);
        let events = turn(&forgetful, input("a", "acp-1", "hi"), None, false).await;
        assert_eq!(
            failure(events),
            "fake-acp does not support ACP session resume"
        );
        // A new one works, and is not closed for being idle.
        turn(&forgetful, input("a", "", "hi"), None, false).await;
        assert!(!forgetful.can_reopen("a"));
    }

    #[tokio::test]
    async fn a_refused_mode_fails_the_turn_before_the_prompt() {
        let mut config = fake_config();
        config
            .env
            .push(("FAKE_ACP_REFUSE_MODE".into(), "plan".into()));
        let provider = AcpProvider::new(config);
        for mode in ["plan", "no-such-mode"] {
            let mut next = input("m1", "", "hi");
            next.mode_id = Some(mode.into());
            let events = turn(&provider, next, None, false).await;
            let last = events.last().unwrap();
            assert_eq!(last["type"], "turn_failed", "{events:?}");
            assert!(last["error"].as_str().unwrap().contains(mode), "{last}");
            assert!(items(&events).is_empty(), "{events:?}");
        }
        // The session is still there for a mode it accepts.
        let mut next = input("m1", "acp-1", "hi");
        next.mode_id = Some("default".into());
        let events = turn(&provider, next, None, false).await;
        assert_eq!(types(&events).last().unwrap(), "turn_completed");
    }

    #[tokio::test]
    async fn applies_the_thinking_level_and_features() {
        let mut config = fake_config();
        config.feature = Some(&CURSOR_FAST);
        config.env.push(("FAKE_ACP_FAST".into(), "1".into()));
        let provider = AcpProvider::new(config);
        for (level, fast, reported) in [
            (Some("high"), json!("on"), "effort=high/1 fast=on/1"),
            // Already set: not sent again.
            (Some("high"), json!("on"), "effort=high/1 fast=on/1"),
            (Some("low"), json!(true), "effort=low/2 fast=on/1"),
            (None, Value::Null, "effort=low/2 fast=on/1"),
            // One the agent refuses leaves the turn running on the old one.
            (Some("huge"), json!("off"), "effort=low/2 fast=off/2"),
        ] {
            let mut next = input("t1", "", "options");
            next.thinking_option_id = level.map(str::to_owned);
            next.config = json!({ "featureValues": { "fast": fast } });
            let events = turn(&provider, next, None, false).await;
            assert_eq!(texts(&events), [json!(reported)]);
        }
        // An agent without the option.
        let mut config = fake_config();
        config.feature = Some(&CURSOR_FAST);
        let mut next = input("t2", "", "options");
        next.config = json!({ "featureValues": { "fast": "on" } });
        let events = turn(&AcpProvider::new(config), next, None, false).await;
        assert_eq!(texts(&events), [json!("effort=low/0")]);
    }

    #[tokio::test]
    async fn offers_auto_accept_and_the_agents_own_option() {
        let plain = provider();
        let off = json!({});
        let listed = plain.features("f0", &off).unwrap();
        assert_eq!(listed.as_array().unwrap().len(), 1);
        assert_eq!(listed[0]["id"], "auto_accept");
        assert_eq!(listed[0]["value"], false);
        assert!(plain.check_feature(&off, "fast", &json!("on")).is_err());
        let on = json!({ "featureValues": { "auto_accept": true } });
        let draft = plain.draft_features(&cwd(), &on).unwrap().await.unwrap();
        assert_eq!(draft[0]["value"], true);

        let mut config = fake_config();
        config.feature = Some(&CURSOR_FAST);
        config.env.push(("FAKE_ACP_FAST".into(), "1".into()));
        let cursor = AcpProvider::new(config);
        let draft = cursor.draft_features(&cwd(), &off).unwrap().await.unwrap();
        assert_eq!(draft[1]["id"], "fast");
        assert_eq!(draft[1]["value"], "off");
        assert_eq!(draft[1]["options"][1]["label"], "On");
        // The live session's; a stored value shows before the next prompt sends it.
        turn(&cursor, input("f1", "", "hi"), None, false).await;
        let fast = json!({ "featureValues": { "fast": "on" } });
        assert!(cursor.check_feature(&off, "fast", &json!("on")).is_ok());
        assert_eq!(cursor.features("f1", &fast).unwrap()[1]["value"], "on");
        assert!(cursor.configure("f1", fast).await.is_ok());
        let unknown = json!({ "featureValues": { "fast": "warp" } });
        assert_eq!(cursor.features("f1", &unknown).unwrap()[1]["value"], "off");
        assert!(cursor.configure("f1", unknown).await.is_err());
        cursor.close("f1").await.unwrap();
    }

    #[tokio::test]
    async fn lists_and_reads_past_sessions() {
        // An agent that does not list sessions has none to offer.
        let none = provider().importable_sessions(Some(cwd()), 20).await;
        assert_eq!(none.unwrap(), json!([]));
        let mut config = fake_config();
        config.env.push(("FAKE_ACP_HISTORY".into(), "1".into()));
        let provider = AcpProvider::new(config);
        let listed = provider.importable_sessions(Some(cwd()), 20).await.unwrap();
        assert_eq!(listed[0]["providerHandleId"], "old-1");
        assert_eq!(listed[1]["providerHandleId"], "old-2");
        assert_eq!(listed[0]["cwd"], cwd());
        assert_eq!(listed[0]["title"], "Past chat");
        assert_eq!(listed[0]["lastActivityMs"], 1_767_312_000_000_i64);

        let handle =
            |id: &str| json!({ "sessionId": id, "nativeHandle": id, "metadata": { "cwd": cwd() } });
        let items = provider.load_history(handle("old-1")).await.unwrap();
        let told: Vec<_> = items.iter().map(|i| (&i["type"], &i["text"])).collect();
        assert_eq!(
            told[..3],
            [
                (&json!("user_message"), &json!("What is this?")),
                (&json!("reasoning"), &json!("hm")),
                (&json!("assistant_message"), &json!("A test.")),
            ]
        );
        assert_eq!(items.len(), 4, "{items:?}");
        assert_eq!(items[3]["status"], "completed");
        assert!(provider.load_history(handle("gone")).await.is_err());
        // A chat that never ran has no session to ask for.
        let unused = json!({ "sessionId": uuid::Uuid::new_v4().to_string() });
        assert!(provider.load_history(unused).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_chat_runs_on_the_account_chosen_for_it() {
        let home = std::env::temp_dir().join(format!("frogg-acp-acc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let config = json!({ "providerAccounts": { "copilot": { "enabled": true, "accounts": [
            { "id": "work", "name": "Work", "provider": "copilot", "configDir": "/acc/work" },
        ] } } });
        std::fs::write(home.join("config.json"), config.to_string()).unwrap();
        let provider = AcpProvider::new(AcpConfig {
            id: "copilot".into(),
            frogg_home: Some(home.clone()),
            ..fake_config()
        });
        let on = |agent: &str, account: &str| TurnInput {
            provider_account_id: Some(Some(account.into())),
            ..input(agent, "", "account")
        };
        let events = turn(&provider, on("a", "work"), None, false).await;
        assert_eq!(texts(&events), [json!("/acc/work")]);
        let events = turn(&provider, on("b", "deleted"), None, false).await;
        let failed = events.last().unwrap();
        assert_eq!(failed["type"], "turn_failed");
        let error = failed["error"].as_str().unwrap();
        assert!(error.contains("no longer exists"), "{error}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn the_agent_knows_which_one_it_is() {
        let provider = provider();
        let events = turn(&provider, input("who-1", "", "whoami"), None, false).await;
        assert_eq!(texts(&events), [json!(format!("who-1 in {}", cwd()))]);
    }

    #[tokio::test]
    async fn permission_round_trip() {
        let provider = provider();
        let events = turn(
            &provider,
            input("a2", "", "please ask permission"),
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
        let events = turn(&provider, input("a3", "", "wait please"), None, true).await;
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
        let events = turn(&provider, input("a4", "", "use a terminal"), None, false).await;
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
        let events = turn(&provider, input("a5", "", "hi"), None, false).await;
        assert_eq!(events.len(), 1);
        assert_eq!(events[0]["type"], "turn_failed");
    }

    #[tokio::test]
    async fn sends_images_and_mcp_servers() {
        let provider = provider();
        let mut turn_input = input("m1", "", "echo");
        turn_input.images = vec![super::super::super::provider::ImageInput {
            data: "AAAA".into(),
            mime_type: "image/png".into(),
            path: None,
        }];
        turn_input.mcp_servers = Some(json!({
            "frogg": { "type": "http", "url": "http://127.0.0.1:1/mcp", "headers": { "Authorization": "Bearer t" } },
        }));
        let events = turn(&provider, turn_input.clone(), None, false).await;
        assert_eq!(texts(&events), vec![json!("blocks text,image mcp frogg")]);

        // `params.supportsMcpServers: false` sends none.
        let mut cfg = fake_config();
        cfg.apply_params(&json!({ "supportsMcpServers": false }));
        let provider = AcpProvider::new(cfg);
        let events = turn(&provider, turn_input, None, false).await;
        assert_eq!(texts(&events), vec![json!("blocks text,image mcp ")]);
    }

    #[tokio::test]
    async fn lists_commands_for_agents_and_drafts() {
        let provider = provider();
        let compact = json!([{ "name": "compact", "description": "Compact the conversation",
                               "argumentHint": "", "kind": "command" }]);
        // A draft without a model lists nothing; with one, a probe session.
        let none = provider
            .list_commands(None, &cwd(), json!({}))
            .await
            .unwrap();
        assert_eq!(none, json!([]));
        let draft = provider
            .list_commands(None, &cwd(), json!({ "model": "fast" }))
            .await
            .unwrap();
        assert_eq!(draft, compact);
        // A live agent session.
        turn(&provider, input("c1", "", "hi"), None, false).await;
        let live = provider
            .list_commands(Some("c1"), &cwd(), json!({}))
            .await
            .unwrap();
        assert_eq!(live, compact);
    }

    #[tokio::test]
    async fn kimi_lists_the_effort_levels_of_each_model_and_trae_waits_for_its_commands() {
        let of = |id: &str| {
            let spec = super::super::super::provider::ProviderSpec {
                id: id.into(),
                extends: "acp".into(),
                command: Some(script_command()),
                env: [("FAKE_ACP_LEVELS".to_string(), "1".to_string())].into(),
                ..Default::default()
            };
            AcpProvider::new(AcpConfig::from_spec(&spec))
        };
        let levels = |models: Value| -> Vec<(String, usize)> {
            let models = models.as_array().unwrap().iter();
            let count = |m: &Value| m["thinkingOptions"].as_array().map_or(0, Vec::len);
            models
                .map(|m| (m["id"].as_str().unwrap().to_string(), count(m)))
                .collect()
        };
        let expect = |smart: usize, plain: usize| {
            [("fast", 2), ("smart", smart), ("plain", plain), ("gone", 2)]
                .map(|(id, n)| (id.to_string(), n))
        };
        let kimi = of("kimi").models(&cwd()).await.unwrap();
        assert_eq!(levels(kimi.clone()), expect(3, 0));
        assert_eq!(kimi[1]["defaultThinkingOptionId"], "low");
        assert_eq!(kimi[2].get("defaultThinkingOptionId"), None);
        let other = of("other").models(&cwd()).await.unwrap();
        assert_eq!(
            levels(other),
            expect(2, 2),
            "only Kimi and Antigravity are asked model by model"
        );

        let trae = of("traecli").inner.cfg.clone();
        assert_eq!(trae.wait_for_commands, Some(INITIAL_COMMANDS_WAIT));
    }

    #[tokio::test]
    async fn lists_kiro_extension_commands() {
        let spec = super::super::super::provider::ProviderSpec {
            id: "kiro".into(),
            extends: "acp".into(),
            command: Some(script_command()),
            env: [("FAKE_ACP_KIRO".to_string(), "1".to_string())].into(),
            ..Default::default()
        };
        let provider = AcpProvider::new(AcpConfig::from_spec(&spec));
        let commands = provider
            .list_commands(None, &cwd(), json!({ "model": "m" }))
            .await
            .unwrap();
        assert_eq!(
            commands,
            json!([
                { "name": "agent", "description": "Switch agent", "argumentHint": "<name>", "kind": "command" },
                { "name": "review", "description": "Review code", "argumentHint": "", "kind": "skill" },
            ])
        );
    }

    #[tokio::test]
    async fn lists_models_from_a_probe_session() {
        let provider = provider();
        let models = provider.models(&cwd()).await.unwrap();
        let thinking = json!([
            { "id": "low", "label": "Low", "isDefault": true },
            { "id": "high", "label": "High", "isDefault": false },
        ]);
        assert_eq!(
            models,
            json!([
                { "provider": "fake-acp", "id": "fast", "label": "Fast", "isDefault": true,
                  "thinkingOptions": thinking, "defaultThinkingOptionId": "low" },
                { "provider": "fake-acp", "id": "smart", "label": "Smart", "description": "Slower",
                  "isDefault": false, "thinkingOptions": thinking, "defaultThinkingOptionId": "low" },
            ])
        );
    }

    #[tokio::test]
    async fn offers_the_modes_the_agent_reports() {
        let ids = |modes: Value| -> Vec<String> {
            let modes = modes.as_array().unwrap().iter();
            modes
                .map(|m| m["id"].as_str().unwrap().to_string())
                .collect()
        };
        let provider = provider();
        assert!(ids(provider.modes()).is_empty(), "nothing asked yet");
        provider.models(&cwd()).await.unwrap();
        let reported = ids(provider.modes());
        assert!(reported.contains(&"default".to_string()), "{reported:?}");

        assert_eq!(provider.session_modes("m1"), None);
        turn(&provider, input("m1", "", "hi"), None, false).await;
        assert_eq!(ids(provider.session_modes("m1").unwrap()), reported);
        provider.close("m1").await.unwrap();
    }

    #[tokio::test]
    async fn a_missing_folder_is_not_a_missing_command() {
        let error = provider().models("/no/such/folder").await.unwrap_err();
        assert!(
            error.contains("'/no/such/folder' does not exist"),
            "{error}"
        );
        let config = AcpConfig::generic("nope", vec!["/nonexistent/acp-agent".into()]);
        let error = AcpProvider::new(config).models(&cwd()).await.unwrap_err();
        assert!(error.contains("not found"), "{error}");
    }

    #[tokio::test]
    async fn close_kills_the_agent_process() {
        let provider = provider();
        turn(&provider, input("k1", "", "hi"), None, false).await;
        let session = provider
            .inner
            .sessions
            .lock()
            .unwrap()
            .get("k1")
            .cloned()
            .unwrap();
        provider.close("k1").await.unwrap();
        assert!(provider.inner.sessions.lock().unwrap().is_empty());
        let exited = tokio::time::timeout(Duration::from_secs(5), async {
            let mut incoming = session.incoming.lock().await;
            while let Some(message) = incoming.recv().await {
                if matches!(message, Incoming::Exit { .. }) {
                    return;
                }
            }
        })
        .await;
        assert!(exited.is_ok(), "agent process still running");
        // Idempotent.
        provider.close("k1").await.unwrap();
    }

    #[tokio::test]
    async fn auto_accept_answers_permissions() {
        let provider = provider();
        let mut turn_input = input("p1", "", "permission please");
        turn_input.config = json!({ "featureValues": { "auto_accept": true } });
        let events = turn(&provider, turn_input, None, false).await;
        assert!(!events.iter().any(|e| e["type"] == "permission"));
        assert_eq!(texts(&events), vec![json!("chose allow-once")]);
        // Switched off, the live session asks again.
        let off = json!({ "featureValues": { "auto_accept": false } });
        provider.configure("p1", off).await.unwrap();
        let session = provider.inner.sessions.lock().unwrap()["p1"].clone();
        assert!(!session.auto_accept.load(Ordering::Relaxed));
    }
}

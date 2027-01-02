use super::*;

pub(super) fn temp_home() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("frogg-agents-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub(super) fn conn() -> ConnRef {
    Arc::new(Mutex::new(Conn::default()))
}

pub(super) async fn call(hub: &Arc<Hub>, conn: &ConnRef, message: Value) -> Value {
    let mut frames = hub.handle(&message, conn).await;
    assert_eq!(frames.len(), 1, "one reply for {message}");
    frames.remove(0)["message"].clone()
}

pub(super) async fn create(hub: &Arc<Hub>, cwd: &str) -> String {
    let reply = call(
        hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c1",
                "config": { "provider": "mock", "cwd": cwd, "title": "T" } }),
    )
    .await;
    assert_eq!(reply["payload"]["status"], "agent_created", "{reply}");
    reply["payload"]["agentId"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn create_run_wait_and_timeline() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let mut events = hub.subscribe();
    let id = create(&hub, home.to_str().unwrap()).await;

    let sent = call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s1",
        "agentId": id, "text": "Say 'hello world' and nothing else" }),
    )
    .await;
    assert_eq!(sent["payload"]["accepted"], true);

    let done = call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w1",
        "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "idle", "{done}");
    assert_eq!(done["payload"]["lastMessage"], "hello world");
    assert_eq!(done["payload"]["final"]["requiresAttention"], true);

    let tl = call(
        &hub,
        &c,
        json!({ "type": "fetch_agent_timeline_request", "requestId": "t1",
        "agentId": id }),
    )
    .await;
    let entries = tl["payload"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2, "{tl}");
    assert_eq!(entries[1]["item"]["text"], "hello world");

    let mut kinds = Vec::new();
    while let Ok(event) = events.try_recv() {
        let frame: Value = serde_json::from_str(&event.frame).unwrap();
        if frame["message"]["type"] == "agent_stream" {
            kinds.push(
                frame["message"]["payload"]["event"]["type"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
    }
    assert!(kinds.contains(&"turn_started".to_string()), "{kinds:?}");
    assert!(kinds.contains(&"turn_completed".to_string()), "{kinds:?}");

    // Persisted, and restored as closed by a fresh manager.
    let again = Hub::load(&home);
    let fetched = call(
        &again,
        &c,
        json!({ "type": "fetch_agent_request", "requestId": "f",
        "agentId": id }),
    )
    .await;
    assert_eq!(fetched["payload"]["agent"]["status"], "closed");
    assert_eq!(fetched["payload"]["agent"]["title"], "T");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn bad_cwd_fails_with_the_path() {
    let hub = Hub::load(&temp_home());
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
        "config": { "provider": "mock", "cwd": "/nope/12345" } }),
    )
    .await;
    assert_eq!(reply["payload"]["status"], "agent_create_failed");
    assert!(reply["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("/nope/12345"));
}

#[tokio::test]
async fn interrupt_and_continuation() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s1",
        "agentId": id, "text": "wait for interrupt" }),
    )
    .await;
    // A second message interrupts the first and runs next.
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s2",
        "agentId": id, "text": "Respond with exactly: SECOND" }),
    )
    .await;
    let done = call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w",
        "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "idle", "{done}");
    assert_eq!(done["payload"]["lastMessage"], "SECOND");

    // Cancel ends a running turn.
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s3",
        "agentId": id, "text": "wait for interrupt" }),
    )
    .await;
    call(
        &hub,
        &c,
        json!({ "type": "cancel_agent_request", "requestId": "x", "agentId": id }),
    )
    .await;
    let done = call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w2",
        "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "idle");
    std::fs::remove_dir_all(home).ok();
}

/// #252: a turn whose provider refuses the interrupt rejects Stop and a
/// replacement prompt, as Node's `AgentRunCancellationError`.
#[tokio::test]
async fn unacknowledged_cancel_rejects() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s1",
        "agentId": id, "text": "Keep working until stopped." }),
    )
    .await;
    // Let the turn start so the provider holds it.
    for _ in 0..100 {
        if hub.state.lock().unwrap().agents[&id].cancel_rx.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;

    let stop = call(
        &hub,
        &c,
        json!({ "type": "cancel_agent_request", "requestId": "x", "agentId": id }),
    )
    .await;
    assert_eq!(
        stop["payload"]["error"],
        format!("Cannot stop agent {id} because its active run cancellation was not acknowledged"),
        "{stop}"
    );

    let replace = call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s2",
        "agentId": id, "text": "Replace it with this prompt." }),
    )
    .await;
    assert!(
        replace.to_string().contains(&format!(
            "Cannot replace agent {id} because its active run cancellation was not acknowledged"
        )),
        "{replace}"
    );
    assert_eq!(hub.state.lock().unwrap().agents[&id].status, "running");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn permission_round_trip() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s",
        "agentId": id, "text": "request permission please" }),
    )
    .await;
    let waited = call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w",
        "agentId": id, "timeoutMs": 200 }),
    )
    .await;
    // Either already waiting on the permission, or it arrives within the wait.
    let pending = loop {
        let f = call(
            &hub,
            &c,
            json!({ "type": "fetch_agent_request", "requestId": "f", "agentId": id }),
        )
        .await;
        if let Some(p) = f["payload"]["agent"]["pendingPermissions"]
            .as_array()
            .and_then(|a| a.first())
        {
            break p.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert!(matches!(
        waited["payload"]["status"].as_str(),
        Some("permission" | "timeout")
    ));
    let frames = hub
        .handle(
            &json!({ "type": "agent_permission_response", "agentId": id,
            "requestId": pending["id"], "response": { "behavior": "allow" } }),
            &c,
        )
        .await;
    assert!(frames.is_empty());
    let done = call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w2",
        "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "idle", "{done}");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn delete_removes_record() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = create(&hub, home.to_str().unwrap()).await;
    let c = conn();
    let reply = call(
        &hub,
        &c,
        json!({ "type": "delete_agent_request", "requestId": "d", "agentId": id }),
    )
    .await;
    assert_eq!(reply["type"], "agent_deleted");
    assert!(Hub::load(&home).state.lock().unwrap().agents.is_empty());
    std::fs::remove_dir_all(home).ok();
}

#[test]
fn selective_delivery_follows_hello() {
    let mut conn = Conn::default();
    conn.observe_hello(r#"{"type":"hello","capabilities":{"selective_agent_timeline":true}}"#);
    let event = Event {
        agent_id: "a".into(),
        kind: EventKind::Stream,
        frame: String::new(),
        exclude: None,
    };
    assert!(!conn.accepts(&event));
    conn.viewed.insert("a".into());
    assert!(conn.accepts(&event));
}

#[test]
fn rewind_replacement_skips_initiator_and_unviewed() {
    let mut conn = Conn {
        front: "me".into(),
        ..Conn::default()
    };
    conn.observe_hello(
        r#"{"type":"hello","capabilities":{"selective_agent_timeline":true,"timeline_replacement_invalidation":true}}"#,
    );
    let event = |kind, exclude: Option<&str>| Event {
        agent_id: "a".into(),
        kind,
        frame: String::new(),
        exclude: exclude.map(Into::into),
    };
    assert!(!conn.accepts(&event(EventKind::Replacement, None)));
    conn.viewed.insert("a".into());
    assert!(conn.accepts(&event(EventKind::Replacement, None)));
    assert!(!conn.accepts(&event(EventKind::Replacement, Some("me"))));
    assert!(!conn.accepts(&event(EventKind::ReplacementRows, None)));
    assert!(Conn::default().accepts(&event(EventKind::ReplacementRows, None)));
    assert!(!Conn::default().accepts(&event(EventKind::Replacement, None)));
}

#[tokio::test]
async fn clean_cut_summarises_and_primes_next_prompt() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s",
        "agentId": id, "text": "Respond with exactly: ONE" }),
    )
    .await;
    call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w",
        "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    let before = {
        let mut state = hub.state.lock().unwrap();
        let record = &mut state.agents.get_mut(&id).unwrap().record;
        record.insert(
            "lastUsage".into(),
            json!({ "contextWindowUsedTokens": 217586 }),
        );
        record.insert("lastUsageAt".into(), json!("2020-01-01T00:00:00.000Z"));
        record["persistence"]["sessionId"].clone()
    };
    let cut = call(
        &hub,
        &c,
        json!({ "type": "agent.clean_cut.request", "requestId": "k",
        "agentId": id }),
    )
    .await;
    assert_eq!(cut["payload"]["accepted"], true, "{cut}");
    let state = hub.state.lock().unwrap();
    let agent = &state.agents[&id];
    // The context is empty now: no stale "Cache expired" warning, no full context meter.
    assert_eq!(
        agent.record["lastUsage"],
        json!({ "contextWindowUsedTokens": 0 })
    );
    assert_ne!(agent.record["lastUsageAt"], "2020-01-01T00:00:00.000Z");
    let marker = &agent.timeline.rows.last().unwrap().item["cleanCut"];
    assert_eq!(marker["previousContextTokens"], 217586);
    assert_ne!(agent.record["persistence"]["sessionId"], before);
    let last = agent.timeline.rows.last().unwrap();
    assert_eq!(last.item["type"], "compaction");
    assert!(last.item["cleanCut"]["summary"].as_str().is_some());
    let usage = &last.item["cleanCut"]["summaryUsage"];
    assert!(usage["inputTokens"].is_number(), "{}", last.item);
    assert!(pending_clean_cut_summary(&agent.timeline.rows).is_some());
    drop(state);
    // A second cut with nothing new and no move is refused.
    let again = call(
        &hub,
        &c,
        json!({ "type": "agent.clean_cut.request", "requestId": "k2",
        "agentId": id }),
    )
    .await;
    assert_eq!(again["payload"]["accepted"], false);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn clear_empties_the_context_figure() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(Keeper::default())]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
            "config": { "provider": "keeper", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    let used = |set: Option<u64>| {
        let mut state = hub.state.lock().unwrap();
        let record = &mut state.agents.get_mut(&id).unwrap().record;
        if let Some(n) = set {
            record.insert("lastUsage".into(), json!({ "contextWindowUsedTokens": n }));
        }
        record["lastUsage"]["contextWindowUsedTokens"].clone()
    };
    used(Some(5000));
    run(&hub, &id, json!({ "text": "hello" })).await;
    assert_eq!(used(None), 5000);
    run(&hub, &id, json!({ "text": "/clear" })).await;
    assert_eq!(used(None), 0);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn usage_limit_queues_auto_resume_and_cancel_clears_it() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s",
        "agentId": id, "text": "emit a usage limit" }),
    )
    .await;
    let done = call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w",
        "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "error");
    assert!(
        done["payload"]["final"]["autoResume"]["resumeAt"].is_string(),
        "{done}"
    );
    let cancel = call(
        &hub,
        &c,
        json!({ "type": "agent.cancel_auto_resume.request",
        "requestId": "x", "agentId": id }),
    )
    .await;
    assert_eq!(cancel["payload"]["accepted"], true);
    assert!(hub.state.lock().unwrap().agents[&id].auto_resume.is_none());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn an_automatic_resume_cuts_a_cold_chat_first() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let hour = 60 * 60 * 1000;
    let settings = |auto: bool| {
        let clean_cut = json!({ "auto": { "usageLimit": auto },
            "providers": { "mock": { "idleThresholdMinutes": 30 } } });
        let config = json!({ "daemon": { "cleanCut": clean_cut } });
        std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    };
    for (idle, auto, cuts) in [(0, true, 0), (hour, false, 0), (hour, true, 1)] {
        settings(auto);
        let id = create(&hub, home.to_str().unwrap()).await;
        let send = json!({ "type": "send_agent_message_request", "requestId": "s",
            "agentId": id, "text": "Respond with exactly: ONE" });
        call(&hub, &c, send).await;
        finished(&hub, &id).await;
        let at = usage_limit::now_ms() - idle;
        hub.state
            .lock()
            .unwrap()
            .agents
            .get_mut(&id)
            .unwrap()
            .auto_resume = Some(AutoResume {
            resume_at: at,
            resets_at: None,
            detected_at: at,
            timer: tokio::spawn(async {}),
        });
        hub.fire_auto_resume(&id).await;
        finished(&hub, &id).await;
        let state = hub.state.lock().unwrap();
        let rows = &state.agents[&id].timeline.rows;
        let markers: Vec<&Value> = rows.iter().filter_map(|r| r.item.get("cleanCut")).collect();
        assert_eq!(markers.len(), cuts, "{idle} {auto}");
        assert!(markers.iter().all(|m| m["reason"] == "cold-cache"));
        // Resumed either way.
        assert_ne!(rows.last().unwrap().item["type"], "compaction");
    }
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn account_transfer_and_unsupported_rewind() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    let moved = call(
        &hub,
        &c,
        json!({ "type": "agent.provider_account.transfer.request",
        "requestId": "a", "agentId": id, "providerAccountId": "work" }),
    )
    .await;
    // No accounts capability for the mock provider: refused, nothing written.
    assert_eq!(moved["payload"]["accepted"], false, "{moved}");
    let rewound = call(
        &hub,
        &c,
        json!({ "type": "agent.rewind.request", "requestId": "r",
        "agentId": id, "messageId": "m", "mode": "conversation" }),
    )
    .await;
    assert_eq!(rewound["payload"]["ok"], false);
    std::fs::remove_dir_all(home).ok();
}

/// A provider that records what the manager hands it.
#[derive(Default)]
struct Probe {
    inputs: Mutex<Vec<TurnInput>>,
    closed: Mutex<Vec<String>>,
    chats: bool,
    forks: bool,
    forgot: Mutex<Vec<Value>>,
    /// Its id when not "probe".
    named: Option<&'static str>,
}

impl Provider for Probe {
    fn id(&self) -> &str {
        self.named.unwrap_or("probe")
    }
    fn knows_modes(&self) -> bool {
        false
    }
    fn capabilities(&self) -> Value {
        json!({ "supportsChatProfile": self.chats })
    }
    fn fork(&self, agent: &TurnInput) -> provider::BoxValue {
        let forked = format!("fork-of-{}", agent.resume_id());
        let forks = self.forks;
        Box::pin(async move {
            forks
                .then(|| json!({ "sessionId": forked, "nativeHandle": forked }))
                .ok_or("no fork".into())
        })
    }
    fn forget(&self, persistence: Value) -> provider::BoxResult {
        self.forgot.lock().unwrap().push(persistence);
        Box::pin(async { Ok(()) })
    }
    fn close(&self, agent_id: &str) -> provider::BoxResult {
        self.closed.lock().unwrap().push(agent_id.to_string());
        Box::pin(async { Ok(()) })
    }
    fn list_commands(
        &self,
        agent_id: Option<&str>,
        cwd: &str,
        _config: Value,
    ) -> provider::BoxValue {
        let reply = json!([{ "name": "review", "description": format!("{agent_id:?} {cwd}"), "argumentHint": "" }]);
        Box::pin(async move { Ok(reply) })
    }
    fn models(&self, _cwd: &str) -> provider::BoxValue {
        Box::pin(async {
            Ok(json!([
                { "id": "big", "label": "Big" },
                { "id": "probe-haiku-1", "label": "Haiku",
                  "thinkingOptions": [{ "id": "low" }], "defaultThinkingOptionId": "low" },
            ]))
        })
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        let switch = input.prompt.contains("switch mode");
        self.inputs.lock().unwrap().push(input);
        Box::pin(async move {
            if switch {
                let _ = out
                    .send(ProviderEvent::Stream(
                        json!({ "type": "mode_changed", "currentModeId": "acceptEdits" }),
                    ))
                    .await;
                let _ = out
                    .send(ProviderEvent::Stream(json!({ "type": "usage_updated",
                        "usage": { "contextWindowUsedTokens": 7.0 } })))
                    .await;
            }
            let item = json!({ "type": "assistant_message", "text": "{\"summary\":\"S\"}" });
            let _ = out
                .send(ProviderEvent::Stream(
                    json!({ "type": "timeline", "item": item }),
                ))
                .await;
            let _ = out
                .send(ProviderEvent::Stream(json!({ "type": "turn_completed" })))
                .await;
        })
    }
}

async fn probe_agent(hub: &Arc<Hub>, cwd: &str, extra: Value) -> String {
    let mut request = json!({ "type": "create_agent_request", "requestId": "c",
        "config": { "provider": "probe", "cwd": cwd, "model": "big" } });
    if let Value::Object(extra) = extra {
        for (k, v) in extra {
            request[k] = v;
        }
    }
    let reply = call(hub, &conn(), request).await;
    assert_eq!(reply["payload"]["status"], "agent_created", "{reply}");
    reply["payload"]["agentId"].as_str().unwrap().to_string()
}

async fn run(hub: &Arc<Hub>, id: &str, message: Value) {
    let mut send = json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id });
    for (k, v) in message.as_object().unwrap() {
        send[k] = v.clone();
    }
    let sent = call(hub, &conn(), send).await;
    assert_eq!(sent["payload"]["accepted"], true, "{sent}");
    let done = call(
        hub,
        &conn(),
        json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "idle", "{done}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_worktree_setup_that_starts_or_ends_does_not_reopen_a_live_session() {
    use crate::workspaces::{setup, setup_status};
    let home = temp_home();
    let worktree = home.join("worktree");
    std::fs::create_dir_all(worktree.join(".git/frogg")).unwrap();
    std::fs::write(
        worktree.join("frogg.json"),
        r#"{"worktree":{"setup":["npm ci"]}}"#,
    )
    .unwrap();
    let cwd = worktree.to_str().unwrap();
    let job = setup::Job {
        workspace_id: "wks_note".into(),
        repo_root: cwd.into(),
        worktree_path: cwd.into(),
        branch_name: "note".into(),
        workspace_cwd: cwd.into(),
        should_bootstrap: true,
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/fake-claude-stream-json.py")
        .display()
        .to_string();
    // Reopens the session when the system prompt changes, as the default Claude path does.
    let claude = Arc::new(claude_native::ClaudeNativeProvider::from_spec(
        &provider::ProviderSpec {
            id: "fake-claude".into(),
            extends: "claude".into(),
            command: Some(vec!["python3".into(), script]),
            ..Default::default()
        },
    ));
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone(), claude.clone()]);
    let on_claude = json!({ "config": { "provider": "fake-claude", "cwd": cwd } });
    let told = || {
        let input = probe.inputs.lock().unwrap().pop().unwrap();
        let prompt = input.config["daemonAppendSystemPrompt"].as_str();
        prompt.is_some_and(|p| p.contains("- `npm ci`"))
    };
    let hi = || json!({ "text": "say hi" });

    let before = probe_agent(&hub, cwd, json!({})).await;
    let claude_before = probe_agent(&hub, cwd, on_claude.clone()).await;
    run(&hub, &before, hi()).await;
    assert!(!told());
    run(&hub, &claude_before, hi()).await;
    let pid_before = claude.process_id(&claude_before);
    assert!(pid_before.is_some());

    setup_status::begin(&job);
    run(&hub, &before, hi()).await;
    assert!(!told());
    run(&hub, &claude_before, hi()).await;
    assert_eq!(claude.process_id(&claude_before), pid_before);
    let during = probe_agent(&hub, cwd, json!({})).await;
    let claude_during = probe_agent(&hub, cwd, on_claude).await;
    run(&hub, &during, hi()).await;
    assert!(told());
    run(&hub, &claude_during, hi()).await;
    let pid_during = claude.process_id(&claude_during);
    assert!(pid_during.is_some());

    setup_status::finish(cwd, "completed");
    run(&hub, &during, hi()).await;
    assert!(told());
    run(&hub, &claude_during, hi()).await;
    assert_eq!(claude.process_id(&claude_during), pid_during);

    // A new session is told how things are now.
    if let Some(agent) = hub.state.lock().unwrap().agents.get_mut(&during) {
        agent.process_closed();
    }
    run(&hub, &during, hi()).await;
    assert!(!told());
    for id in [&claude_before, &claude_during] {
        claude.close(id).await.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_shell_command_runs_beside_the_agent_and_its_output_goes_along_next() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let id = probe_agent(&hub, home.to_str().unwrap(), json!({})).await;
    let send = |text: &str| {
        json!({ "type": "send_agent_message_request", "requestId": "s",
        "agentId": id, "text": text, "_shell": true })
    };
    // Not from a device that may use terminals, whatever it claims: plain text.
    call(&hub, &conn(), send("!echo no")).await;
    finished(&hub, &id).await;
    assert_eq!(
        probe.inputs.lock().unwrap().pop().unwrap().prompt,
        "!echo no"
    );

    let c = conn();
    c.lock().unwrap().shell = true;
    let sent = call(&hub, &c, send("!pwd; echo oops >&2; exit 2")).await;
    assert_eq!(sent["payload"]["accepted"], true, "{sent}");
    let last = || {
        let state = hub.state.lock().unwrap();
        let agent = &state.agents[&id];
        assert_eq!(agent.status, "idle");
        agent.timeline.rows.last().unwrap().item.clone()
    };
    while last()["status"] != "failed" {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let shown = last();
    assert_eq!(shown["detail"]["type"], "shell");
    assert_eq!(shown["detail"]["exitCode"], 2);
    assert!(probe.inputs.lock().unwrap().is_empty());

    run(&hub, &id, json!({ "text": "/compact" })).await;
    assert_eq!(
        probe.inputs.lock().unwrap().pop().unwrap().prompt,
        "/compact"
    );
    run(&hub, &id, json!({ "text": "why?" })).await;
    let prompt = probe.inputs.lock().unwrap().pop().unwrap().prompt;
    assert!(prompt.starts_with("<bash-input>pwd; echo oops"), "{prompt}");
    assert!(
        prompt.contains("<bash-stderr>oops\n</bash-stderr>\n\nwhy?"),
        "{prompt}"
    );
    run(&hub, &id, json!({ "text": "again" })).await;
    assert_eq!(probe.inputs.lock().unwrap().pop().unwrap().prompt, "again");
}

#[tokio::test]
async fn a_message_to_a_person_waits_for_the_next_prompt() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let id = probe_agent(&hub, home.to_str().unwrap(), json!({})).await;
    // A 1x1 stand-in; only its bytes travel.
    let note = |text: &str| {
        json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
            "text": text, "toPeople": true, "images": [{ "data": "AAAA", "mimeType": "image/png" }] })
    };
    for text in ["@Ada look", "@Ada and this"] {
        let sent = call(&hub, &conn(), note(text)).await;
        assert_eq!(sent["payload"]["accepted"], true, "{sent}");
    }
    {
        let state = hub.state.lock().unwrap();
        let agent = &state.agents[&id];
        assert_eq!(agent.status, "idle");
        let row = &agent.timeline.rows.last().unwrap().item;
        assert_eq!(row["text"], "@Ada and this");
        assert_eq!(row["toPeople"], true);
        assert!(!hub.snapshot(agent).to_string().contains("and this"));
    }
    assert!(probe.inputs.lock().unwrap().is_empty());

    // Commands stay first in their prompt, however many follow; the notes keep waiting.
    for command in ["/compact", "/review the diff", "/plugin:do it"] {
        run(&hub, &id, json!({ "text": command })).await;
        let input = probe.inputs.lock().unwrap().pop().unwrap();
        assert_eq!(input.prompt, command);
        assert!(input.images.is_empty());
    }
    run(&hub, &id, json!({ "text": "fix it" })).await;
    let input = probe.inputs.lock().unwrap().pop().unwrap();
    let (first, second) = (
        input.prompt.find("@Ada look").unwrap(),
        input.prompt.find("@Ada and this").unwrap(),
    );
    assert!(
        first < second
            && input
                .prompt
                .ends_with("</messages_between_people>\n\nfix it")
    );
    assert_eq!(input.images.len(), 2);
    assert_eq!(input.images[0].data, "AAAA");
    run(&hub, &id, json!({ "text": "again" })).await;
    assert_eq!(probe.inputs.lock().unwrap().pop().unwrap().prompt, "again");
}

#[tokio::test]
async fn what_a_terminal_adds_to_a_chat_is_shown() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = create(&hub, home.to_str().unwrap()).await;
    let mut events = hub.subscribe();
    for (kind, text) in [
        ("user_message", "from a terminal"),
        ("assistant_message", "ok"),
    ] {
        let item = json!({ "type": kind, "text": text });
        hub.apply_stream(&id, "", json!({ "type": "timeline", "item": item }));
        let frame = events.recv().await.unwrap().frame.to_string();
        assert!(frame.contains(text) && !frame.contains("turnId"), "{frame}");
    }
    let state = hub.state.lock().unwrap();
    assert_eq!(state.agents[&id].timeline.rows.len(), 2);
    assert_eq!(state.agents[&id].turn_text, "");
}

#[tokio::test]
async fn variables_given_at_creation_reach_the_provider_and_are_not_stored() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let env = json!({ "PROBE_X": "secret-1", "FROGG_AGENT_ID": "someone-else" });
    let id = probe_agent(&hub, home.to_str().unwrap(), json!({ "env": env })).await;
    for _ in 0..2 {
        run(&hub, &id, json!({ "text": "hi" })).await;
        let input = probe.inputs.lock().unwrap().pop().unwrap();
        let env = input.agent_env();
        assert!(env.contains(&("PROBE_X".into(), "secret-1".into())));
        let ids: Vec<_> = env.iter().filter(|(k, _)| k == "FROGG_AGENT_ID").collect();
        assert_eq!(ids, [&("FROGG_AGENT_ID".to_string(), id.clone())]);
    }
    let state = hub.state.lock().unwrap();
    let agent = &state.agents[&id];
    assert!(!json!(agent.record).to_string().contains("secret-1"));
    assert!(!hub.snapshot(agent).to_string().contains("secret-1"));
}

#[tokio::test]
async fn an_agent_in_a_chat_folder_gets_the_chat_profile() {
    let home = temp_home();
    let cwd = home.join("chats").join("one");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_str().unwrap();
    let probe = Arc::new(Probe {
        chats: true,
        ..Probe::default()
    });
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    hub.set_mcp("http://127.0.0.1:1/mcp/agents", "secret");
    let config = json!({ "provider": "probe", "cwd": cwd, "modeId": "auto",
        "providerOptions": { "allowedTools": ["Bash"] },
        "mcpServers": { "x": { "type": "http", "url": "http://x" } } });
    let id = probe_agent(&hub, cwd, json!({ "config": config })).await;
    run(&hub, &id, json!({ "text": "switch mode" })).await;
    {
        let state = hub.state.lock().unwrap();
        let stored = &state.agents[&id].record["config"];
        for key in ["modeId", "providerOptions", "mcpServers", "chat"] {
            assert!(stored.get(key).is_none(), "{key}: {stored}");
        }
        let snapshot = hub.snapshot(&state.agents[&id]);
        assert_eq!(snapshot["currentModeId"], "default");
        assert_eq!(snapshot["availableModes"], json!([]));
        assert_eq!(snapshot["features"][0]["id"], "web_access");
        assert_eq!(snapshot["features"][0]["value"], true);
    }
    let input = probe.inputs.lock().unwrap()[0].clone();
    assert_eq!(input.config["chat"], true);
    assert_eq!(input.mcp_servers, None);
    assert_eq!(input.provider_options, None);
    assert_eq!(input.mode_id.as_deref(), Some("default"));
    let append = input.config["daemonAppendSystemPrompt"].as_str().unwrap();
    assert!(append.contains("standalone chat"), "{append}");

    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "set_agent_mode_request", "requestId": "m", "agentId": id,
                "modeId": "bypassPermissions" }),
    )
    .await;
    assert_eq!(reply["payload"]["accepted"], false, "{reply}");
    // A provider that cannot enforce the profile is refused.
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "mock", "cwd": cwd } }),
    )
    .await;
    assert_eq!(reply["payload"]["status"], "agent_create_failed", "{reply}");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn images_and_mcp_servers_reach_the_provider() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    hub.set_mcp("http://127.0.0.1:1/mcp/agents", "secret");
    let stale = json!({ "type": "http", "url": "http://old:2/mcp/agents" });
    let id = probe_agent(
        &hub,
        home.to_str().unwrap(),
        json!({ "config": { "provider": "probe", "cwd": home.to_str().unwrap(),
            "mcpServers": { "frogg": stale, "mine": { "type": "stdio", "command": "x" } } } }),
    )
    .await;
    // A 1x1 PNG.
    let png = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg==";
    run(
        &hub,
        &id,
        json!({ "text": "look", "images": [{ "data": png, "mimeType": "image/png" }] }),
    )
    .await;
    let input = probe.inputs.lock().unwrap()[0].clone();
    assert_eq!(input.images.len(), 1);
    let path = input.images[0].path.clone().unwrap();
    assert!(path.starts_with(home.join("prompt-images").to_str().unwrap()));
    assert!(std::path::Path::new(&path).is_file());
    let servers = input.mcp_servers.unwrap();
    assert_eq!(servers["mine"]["command"], "x");
    assert_eq!(servers["frogg"]["url"], "http://127.0.0.1:1/mcp/agents");
    let bearer = servers["frogg"]["headers"]["Authorization"]
        .as_str()
        .unwrap();
    assert_eq!(
        bearer,
        format!("Bearer {}", crate::mcp::derive_agent_token("secret", &id))
    );
    let rows = &hub.state.lock().unwrap().agents[&id].timeline.rows;
    assert_eq!(rows[0].item["images"][0]["path"], json!(path));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn provider_mode_and_usage_changes_become_agent_state() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let cwd = home.to_str().unwrap();
    let id = probe_agent(
        &hub,
        cwd,
        json!({ "config": { "provider": "probe", "cwd": cwd,
        "modeId": "plan" } }),
    )
    .await;
    run(&hub, &id, json!({ "text": "switch mode" })).await;
    run(&hub, &id, json!({ "text": "again" })).await;
    // The next turn runs in the mode the provider moved to, not the one it left.
    let inputs = probe.inputs.lock().unwrap();
    assert_eq!(inputs[0].mode_id.as_deref(), Some("plan"));
    assert_eq!(inputs[1].mode_id.as_deref(), Some("acceptEdits"));
    drop(inputs);
    let snapshot = {
        let state = hub.state.lock().unwrap();
        hub.snapshot(&state.agents[&id])
    };
    assert_eq!(snapshot["currentModeId"], "acceptEdits");
    // Both are agent state on the snapshot, never timeline rows.
    assert_eq!(snapshot["lastUsage"]["contextWindowUsedTokens"], 7.0);
    let rows = &hub.state.lock().unwrap().agents[&id].timeline.rows;
    assert!(rows.iter().all(|r| r.item["type"] != "mode_changed"));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_running_cost_is_booked_once_per_owner() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = create(&hub, home.to_str().unwrap()).await;
    let store = crate::identity::IdentityStore::shared(&home).unwrap();
    let turn = |owner: Option<&str>, cost: f64| {
        if let Some(owner) = owner {
            let mut state = hub.state.lock().unwrap();
            let record = &mut state.agents.get_mut(&id).unwrap().record;
            record.insert("usageOwner".into(), json!(owner));
        }
        hub.apply_stream(
            &id,
            "t",
            json!({ "type": "turn_completed", "usage": { "totalCostUsd": cost } }),
        );
    };
    let now = crate::identity::store::now_ms();
    // Spend from before the chat had an owner is nobody's.
    turn(None, 4.0);
    turn(Some("ada"), 5.0);
    turn(Some("ada"), 5.5);
    turn(Some("bob"), 6.0);
    assert_eq!(store.month_spend("ada", now), 1.5);
    assert_eq!(store.month_spend("bob", now), 0.5);
    let snapshot = {
        let state = hub.state.lock().unwrap();
        hub.snapshot(&state.agents[&id])
    };
    assert_eq!(snapshot["sessionUsage"]["totalCostUsd"], 6.0);
    assert_eq!(snapshot["sessionUsage"]["turns"], 4);
    assert!(snapshot["sessionUsage"]
        .get("lastReportedCostUsd")
        .is_none());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn commands_list_and_delete_closes_the_provider_session() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let cwd = home.to_str().unwrap();
    let id = probe_agent(&hub, cwd, json!({})).await;
    let listed = call(
        &hub,
        &conn(),
        json!({ "type": "list_commands_request", "requestId": "l", "agentId": id }),
    )
    .await;
    assert_eq!(listed["type"], "list_commands_response");
    assert_eq!(listed["payload"]["commands"][0]["name"], "review");
    let draft = call(
        &hub,
        &conn(),
        json!({ "type": "list_commands_request", "requestId": "l2", "agentId": "draft",
                "draftConfig": { "provider": "probe", "cwd": cwd } }),
    )
    .await;
    assert_eq!(draft["payload"]["error"], Value::Null, "{draft}");
    assert_eq!(
        draft["payload"]["commands"][0]["description"],
        format!("None {cwd}")
    );
    call(
        &hub,
        &conn(),
        json!({ "type": "delete_agent_request", "requestId": "d", "agentId": id }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(*probe.closed.lock().unwrap(), vec![id]);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn clean_cut_uses_the_cheapest_model_and_cuts_children() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let cwd = home.to_str().unwrap();
    let parent = probe_agent(&hub, cwd, json!({})).await;
    let child = probe_agent(
        &hub,
        cwd,
        json!({ "labels": { "frogg.parent-agent-id": parent } }),
    )
    .await;
    let idle_child = probe_agent(
        &hub,
        cwd,
        json!({ "labels": { "frogg.parent-agent-id": parent } }),
    )
    .await;
    run(&hub, &parent, json!({ "text": "one" })).await;
    run(&hub, &child, json!({ "text": "two" })).await;
    let cut = call(
        &hub,
        &conn(),
        json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": parent }),
    )
    .await;
    assert_eq!(cut["payload"]["accepted"], true, "{cut}");
    let subagents = cut["payload"]["subagents"].as_array().unwrap();
    assert_eq!(subagents.len(), 2, "{cut}");
    // Children created in the same instant have no stable order; match by id.
    let status_of = |id: &str| {
        subagents
            .iter()
            .find(|s| s["agentId"] == json!(id))
            .unwrap_or_else(|| panic!("{id} missing: {cut}"))["status"]
            .clone()
    };
    assert_eq!(status_of(&child), "cut");
    assert_eq!(status_of(&idle_child), "skipped");
    let idle = subagents
        .iter()
        .find(|s| s["agentId"] == json!(idle_child))
        .unwrap();
    assert_eq!(idle["reason"], "nothing to summarise");
    // The summary turns ran on the cheap model with its thinking option.
    let inputs = probe.inputs.lock().unwrap();
    let summaries: Vec<&TurnInput> = inputs
        .iter()
        .filter(|i| i.agent_id.starts_with("internal-"))
        .collect();
    assert_eq!(summaries.len(), 2);
    assert!(summaries
        .iter()
        .all(|i| i.model.as_deref() == Some("probe-haiku-1")));
    assert!(summaries
        .iter()
        .all(|i| i.thinking_option_id.as_deref() == Some("low")));
    drop(inputs);
    let state = hub.state.lock().unwrap();
    let marker = &state.agents[&parent].timeline.rows.last().unwrap().item["cleanCut"];
    assert_eq!(marker["summary"], "S");
    assert_eq!(marker["summaryModel"], "probe-haiku-1");
    drop(state);
    // Internal summary sessions are released, and the cut chats' old sessions closed.
    let mut closed = probe.closed.lock().unwrap().clone();
    closed.retain(|a| !a.starts_with("internal-"));
    assert_eq!(probe.closed.lock().unwrap().len(), 4);
    assert_eq!(closed, vec![parent, child]);
    std::fs::remove_dir_all(home).ok();
}

/// Keeps one conversation per open session, like Claude; summaries wait for `gate`.
#[derive(Default)]
struct Keeper {
    open: Arc<Mutex<HashMap<String, String>>>,
    slow: std::sync::atomic::AtomicBool,
    gate: Arc<tokio::sync::Notify>,
}

impl Provider for Keeper {
    fn id(&self) -> &str {
        "keeper"
    }
    fn assigns_session_id(&self) -> bool {
        true
    }
    fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
        let session = self.open.lock().unwrap().get(agent_id).cloned()?;
        Some(json!({ "provider": "keeper", "sessionId": session, "metadata": {} }))
    }
    fn close(&self, agent_id: &str) -> provider::BoxResult {
        let (open, agent) = (self.open.clone(), agent_id.to_string());
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            open.lock().unwrap().remove(&agent);
            Ok(())
        })
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        let resumed = input
            .persistence
            .as_ref()
            .and_then(|p| p["sessionId"].as_str().map(str::to_owned));
        self.open
            .lock()
            .unwrap()
            .entry(input.agent_id.clone())
            .or_insert_with(|| resumed.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()));
        let wait = input.agent_id.starts_with("internal-")
            && self.slow.load(std::sync::atomic::Ordering::SeqCst);
        let gate = self.gate.clone();
        Box::pin(async move {
            if wait {
                gate.notified().await;
            }
            for event in [
                json!({ "type": "timeline", "item": { "type": "assistant_message", "text": "ok" } }),
                json!({ "type": "turn_completed" }),
            ] {
                let _ = out.send(ProviderEvent::Stream(event)).await;
            }
        })
    }
}

#[tokio::test]
async fn a_clean_cut_leaves_the_old_conversation_behind() {
    let home = temp_home();
    let keeper = Arc::new(Keeper::default());
    let hub = Hub::load_with(&home, vec![keeper.clone()]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
            "config": { "provider": "keeper", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    let session = || {
        hub.state.lock().unwrap().agents[&id].record["persistence"]["sessionId"]
            .as_str()
            .map(str::to_owned)
    };
    let cut = json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": id });
    run(&hub, &id, json!({ "text": "one" })).await;
    let first = session().unwrap();
    let reply = call(&hub, &conn(), cut.clone()).await;
    assert_eq!(reply["payload"]["accepted"], true, "{reply}");
    assert_eq!(session(), None);
    run(&hub, &id, json!({ "text": "two" })).await;
    let second = session().unwrap();
    assert_ne!(second, first);

    // A turn that starts anyway while the summary is written wins: the cut is refused.
    keeper.slow.store(true, std::sync::atomic::Ordering::SeqCst);
    let cutting = tokio::spawn({
        let hub = hub.clone();
        async move { call(&hub, &conn(), cut).await }
    });
    while !keeper
        .open
        .lock()
        .unwrap()
        .keys()
        .any(|a| a.starts_with("internal-"))
    {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    hub.state
        .lock()
        .unwrap()
        .agents
        .get_mut(&id)
        .unwrap()
        .status = "running";
    keeper.gate.notify_one();
    let reply = cutting.await.unwrap();
    assert_eq!(reply["payload"]["accepted"], false, "{reply}");
    assert_eq!(session(), Some(second));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn messages_sent_during_a_clean_cut_wait_for_the_new_conversation() {
    let home = temp_home();
    let keeper = Arc::new(Keeper::default());
    let hub = Hub::load_with(&home, vec![keeper.clone()]);
    let id = idle_agent(&hub, "keeper", home.to_str().unwrap()).await;
    run(&hub, &id, json!({ "text": "one" })).await;
    let snapshot = || {
        let state = hub.state.lock().unwrap();
        hub.snapshot(&state.agents[&id])
    };
    let texts = || {
        let state = hub.state.lock().unwrap();
        let rows = state.agents[&id].timeline.rows.iter();
        rows.filter_map(|r| match r.item["type"].as_str()? {
            "user_message" => r.item["text"].as_str().map(str::to_owned),
            "compaction" => Some("CUT".into()),
            _ => None,
        })
        .collect::<Vec<_>>()
    };
    let cut = || {
        keeper.slow.store(true, std::sync::atomic::Ordering::SeqCst);
        let hub = hub.clone();
        let cut = json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": id });
        tokio::spawn(async move { call(&hub, &conn(), cut).await })
    };
    let summarising = || async {
        let writes = || {
            let open = keeper.open.lock().unwrap();
            open.keys().any(|a| a.starts_with("internal-"))
        };
        while !writes() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let wait = || {
        let hub = hub.clone();
        let wait = json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id });
        tokio::spawn(async move { call(&hub, &conn(), wait).await })
    };

    let cutting = cut();
    summarising().await;
    assert!(snapshot()["cleanCutRunning"]["startedAt"].is_string());
    for text in ["two", "three"] {
        let message = json!({ "text": text, "activeTurnBehavior": "interrupt" });
        hub.send(&id, &message).unwrap();
    }
    let waiting = wait();
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(texts(), ["one"]);
    assert_eq!(snapshot()["status"], "idle");
    assert!(!waiting.is_finished());
    keeper.gate.notify_one();
    let reply = cutting.await.unwrap();
    assert_eq!(reply["payload"]["accepted"], true, "{reply}");
    assert_eq!(waiting.await.unwrap()["payload"]["status"], "idle");
    assert_eq!(texts(), ["one", "CUT", "two", "three"]);
    assert!(snapshot().get("cleanCutRunning").is_none());

    // Stopping the agent drops them, and frees whoever waits.
    keeper.open.lock().unwrap().retain(|a, _| a == &id);
    let cutting = cut();
    summarising().await;
    hub.send(&id, &json!({ "text": "four" })).unwrap();
    let waiting = wait();
    tokio::time::sleep(Duration::from_millis(30)).await;
    hub.cancel(&id).unwrap();
    assert_eq!(waiting.await.unwrap()["payload"]["status"], "idle");
    keeper.gate.notify_one();
    cutting.await.unwrap();
    assert_eq!(texts(), ["one", "CUT", "two", "three", "CUT"]);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_turn_that_ends_past_the_context_limit_is_followed_by_a_cut() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(Keeper::default())]);
    let markers = |id: &str| {
        let state = hub.state.lock().unwrap();
        let rows = state.agents[id].timeline.rows.iter();
        rows.filter_map(|r| r.item.get("cleanCut").cloned())
            .collect::<Vec<_>>()
    };
    let clean_cut = |own: Value| {
        let config = json!({ "daemon": { "cleanCut": { "providers": { "keeper": own } } } });
        std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    };
    let on = json!({ "contextLimitTokens": 60_000 });
    let off = json!({ "contextLimit": false, "contextLimitTokens": 60_000 });
    for (used, own, cuts) in [(60_000, &on, 0), (60_001, &off, 0), (60_001, &on, 1)] {
        clean_cut(own.clone());
        let id = idle_agent(&hub, "keeper", home.to_str().unwrap()).await;
        let usage = json!({ "contextWindowUsedTokens": used, "contextWindowMaxTokens": 200_000 });
        hub.state
            .lock()
            .unwrap()
            .agents
            .get_mut(&id)
            .unwrap()
            .record
            .insert("lastUsage".into(), usage);
        run(&hub, &id, json!({ "text": "one" })).await;
        for _ in 0..100 {
            if markers(&id).len() == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let made = markers(&id);
        assert_eq!(made.len(), cuts, "{used} {own}");
        assert!(made.iter().all(|m| m["reason"] == "context-limit"));
    }
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn reloading_a_chat_closes_its_session_and_goes_on_with_it() {
    let home = temp_home();
    let keeper = Arc::new(Keeper::default());
    let hub = Hub::load_with(&home, vec![keeper.clone()]);
    let create = json!({ "type": "create_agent_request", "requestId": "c",
        "config": { "provider": "keeper", "cwd": home.to_str().unwrap() } });
    let reply = call(&hub, &conn(), create).await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    let session = || keeper.open.lock().unwrap().get(&id).cloned();
    run(&hub, &id, json!({ "text": "one" })).await;
    let first = session();
    assert!(first.is_some());
    let reload = json!({ "type": "refresh_agent_request", "requestId": "r", "agentId": id });
    let reply = call(&hub, &conn(), reload).await;
    assert_eq!(reply["payload"]["status"], "agent_refreshed", "{reply}");
    assert_eq!(session(), None);
    assert!(!hub.state.lock().unwrap().agents[&id].process_live);
    run(&hub, &id, json!({ "text": "two" })).await;
    assert_eq!(session(), first);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn an_archived_chat_can_be_read_after_its_folder_is_removed() {
    let home = temp_home();
    let folder = home.join("removed-worktree");
    std::fs::create_dir_all(&folder).unwrap();
    let hub = Hub::load_with(&home, vec![Arc::new(Keeper::default())]);
    let create = json!({ "type": "create_agent_request", "requestId": "c",
        "config": { "provider": "keeper", "cwd": folder.to_str().unwrap() } });
    let reply = call(&hub, &conn(), create).await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    run(&hub, &id, json!({ "text": "one" })).await;
    hub.mutate(&id, |agent| {
        agent.record.insert("archivedAt".into(), json!(now()));
        Ok(())
    })
    .unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    let fetch = json!({ "type": "fetch_agent_timeline_request", "requestId": "t", "agentId": id });
    let reply = call(&hub, &conn(), fetch).await;
    assert_eq!(reply["payload"]["error"], Value::Null, "{reply}");
    let entries = reply["payload"]["entries"].as_array().unwrap();
    assert!(!entries.is_empty(), "{reply}");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_wait_without_a_time_limit_lasts_as_long_as_the_turn() {
    let home = temp_home();
    let keeper = Arc::new(Keeper::default());
    let hub = Hub::load_with(&home, vec![keeper]);
    let id = idle_agent(&hub, "keeper", home.to_str().unwrap()).await;
    hub.state
        .lock()
        .unwrap()
        .agents
        .get_mut(&id)
        .unwrap()
        .status = "running";
    let wait = |timeout: Value| {
        let mut wait =
            json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id });
        if !timeout.is_null() {
            wait["timeoutMs"] = timeout;
        }
        let hub = hub.clone();
        tokio::spawn(async move { call(&hub, &conn(), wait).await })
    };
    let short = wait(json!(20)).await.unwrap();
    assert_eq!(short["payload"]["status"], "timeout");
    let open = [wait(json!(0)), wait(Value::Null)];
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(open.iter().all(|w| !w.is_finished()));
    {
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        agent.status = "idle";
        for waiter in agent.waiters.drain(..) {
            let _ = waiter.send(());
        }
    }
    for wait in open {
        assert_eq!(wait.await.unwrap()["payload"]["status"], "idle");
    }
    std::fs::remove_dir_all(home).ok();
}

/// An agent of `provider` without a prompt.
async fn idle_agent(hub: &Arc<Hub>, provider: &str, cwd: &str) -> String {
    let create = json!({ "type": "create_agent_request", "requestId": "c",
        "config": { "provider": provider, "cwd": cwd } });
    let reply = call(hub, &conn(), create).await;
    reply["payload"]["agentId"].as_str().unwrap().to_string()
}

#[test]
fn a_daemon_in_use_has_no_mock_provider() {
    assert!(mock_ids(false, false).is_empty());
    assert_eq!(mock_ids(true, false), ["mock"]);
    assert!(mock_ids(false, true).contains(&"claude"));
}

#[tokio::test]
async fn archiving_an_agent_archives_the_agents_it_started() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let cwd = home.to_str().unwrap();
    let mut ids: Vec<String> = Vec::new();
    for (parent, workspace, tab) in [
        (None, "w1", false),
        (Some(0), "w1", false),
        (Some(1), "w1", false),
        (Some(0), "w2", false),
        (Some(0), "w1", true),
        (None, "w1", false),
    ] {
        let id = create(&hub, cwd).await;
        let parent = parent.map(|p: usize| ids[p].clone());
        let labels = |agent: &mut Agent| {
            let mut labels = json!({ "kept": "yes" });
            if let Some(parent) = parent {
                labels[PARENT_AGENT_ID_LABEL] = json!(parent);
            }
            if tab {
                labels["frogg.open-agent-tab.c1"] = json!("true");
            }
            agent.record.insert("labels".into(), labels);
            agent.record.insert("workspaceId".into(), json!(workspace));
            Ok(())
        };
        hub.mutate(&id, labels).unwrap();
        ids.push(id);
    }
    let archive = json!({ "type": "archive_agent_request", "requestId": "a", "agentId": ids[0] });
    call(&hub, &conn(), archive).await;
    let state = hub.state.lock().unwrap();
    let archived: Vec<bool> = ids
        .iter()
        .map(|id| state.agents[id].str("archivedAt").is_some())
        .collect();
    assert_eq!(archived, [true, true, true, false, false, false]);
    for id in &ids[3..5] {
        assert_eq!(state.agents[id].record["labels"], json!({ "kept": "yes" }));
    }
    drop(state);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn auto_archive_after_the_first_turn() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let id = probe_agent(&hub, home.to_str().unwrap(), json!({ "autoArchive": true })).await;
    run(&hub, &id, json!({ "text": "go" })).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    // Held for a grace period so a client can still read what the create made.
    assert!(hub.state.lock().unwrap().agents[&id]
        .record
        .get("archivedAt")
        .is_none_or(Value::is_null));
    tokio::time::sleep(super::AUTO_ARCHIVE_GRACE).await;
    let state = hub.state.lock().unwrap();
    assert!(state.agents[&id].record["archivedAt"].is_string());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn provider_subagents_are_stored_listed_and_streamed() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = create(&hub, home.to_str().unwrap()).await;
    let mut events = hub.subscribe();
    hub.apply_stream(
        &id,
        "t",
        json!({ "type": "provider_subagent", "provider": "mock",
                "event": { "type": "upsert", "id": "c1", "title": "Child", "toolCallId": "tc" } }),
    );
    hub.apply_stream(
        &id,
        "t",
        json!({ "type": "provider_subagent", "provider": "mock",
                "event": { "type": "timeline", "id": "c1",
                           "item": { "type": "assistant_message", "text": "hi" } } }),
    );
    // A partial upsert keeps the fields it omits.
    hub.apply_stream(
        &id,
        "t",
        json!({ "type": "provider_subagent", "provider": "mock",
                "event": { "type": "upsert", "id": "c1", "status": "completed" } }),
    );
    let listed = call(
        &hub,
        &conn(),
        json!({ "type": "agent.provider_subagents.list.request", "requestId": "l", "parentAgentId": id }),
    )
    .await;
    let sub = &listed["payload"]["subagents"][0];
    assert_eq!(sub["title"], "Child");
    assert_eq!(sub["toolCallId"], "tc");
    assert_eq!(sub["status"], "completed");
    let tl = call(
        &hub,
        &conn(),
        json!({ "type": "agent.provider_subagents.timeline.get.request", "requestId": "t",
                "parentAgentId": id, "subagentId": "c1" }),
    )
    .await;
    assert_eq!(tl["payload"]["rows"][0]["item"]["text"], "hi", "{tl}");
    assert_eq!(tl["payload"]["error"], Value::Null);
    let mut kinds = Vec::new();
    while let Ok(event) = events.try_recv() {
        assert_eq!(event.kind, EventKind::Subagents);
        let frame: Value = serde_json::from_str(&event.frame).unwrap();
        kinds.push(
            frame["message"]["payload"]["kind"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    assert_eq!(kinds, ["upsert", "timeline", "upsert"]);
    let mut c = Conn::default();
    let event = Event {
        agent_id: id.clone(),
        kind: EventKind::Subagents,
        frame: String::new(),
        exclude: None,
    };
    assert!(!c.accepts(&event));
    c.observe_hello(r#"{"type":"hello","capabilities":{"provider_subagents":true}}"#);
    assert!(c.accepts(&event));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn idle_sweep_archives_only_old_idle_agents() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let old = create(&hub, home.to_str().unwrap()).await;
    let fresh = create(&hub, home.to_str().unwrap()).await;
    {
        let mut st = hub.state.lock().unwrap();
        let a = st.agents.get_mut(&old).unwrap();
        a.record["lastActivityAt"] = json!("2026-01-01T00:00:00.000Z");
        a.status = "idle".into();
    }
    // 2026-12-16: `old` is far past 7 days; `fresh` was just created.
    let now = 1_797_416_430_456;
    assert!(hub.idle_agents(0.0, now).is_empty(), "0 days is off");
    let ids = hub.idle_agents(7.0, now);
    assert!(ids.contains(&old));
    assert!(!ids.contains(&fresh));
    let archived = hub.sweep_idle(7.0, now);
    assert!(archived.contains(&old));
    assert!(
        !hub.idle_agents(7.0, now).contains(&old),
        "archived agents are skipped"
    );
}

/// Holds its turn open until a prompt is steered in, then answers with it.
#[derive(Default)]
struct Steerable {
    steered: Arc<tokio::sync::Mutex<Option<oneshot::Sender<String>>>>,
    turns: Mutex<u32>,
}

impl Provider for Steerable {
    fn id(&self) -> &str {
        "steerable"
    }
    fn supports_steer(&self) -> bool {
        true
    }
    fn out_of_band(&self, _agent: &str, prompt: &str) -> Option<provider::BoxHistory> {
        let said = prompt.strip_prefix("/goal ")?.to_string();
        let item = json!({ "type": "assistant_message", "text": format!("Goal set: {said}") });
        Some(Box::pin(async move {
            Ok(vec![json!({ "type": "timeline", "item": item })])
        }))
    }
    fn steer(
        &self,
        _agent: &str,
        prompt: String,
        _images: Vec<provider::ImageInput>,
        _message_id: Option<String>,
        _clear_permissions: bool,
    ) -> provider::BoxSteer {
        let slot = self.steered.clone();
        Box::pin(async move {
            match slot.lock().await.take() {
                Some(tx) => Ok(tx.send(prompt).is_ok()),
                None => Ok(false),
            }
        })
    }
    fn run_turn(
        &self,
        _input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        *self.turns.lock().unwrap() += 1;
        let (tx, rx) = oneshot::channel();
        let slot = self.steered.clone();
        Box::pin(async move {
            *slot.lock().await = Some(tx);
            tokio::select! {
                Ok(text) = rx => {
                    let item = json!({ "type": "assistant_message", "text": text });
                    let _ = out.send(ProviderEvent::Stream(json!({ "type": "timeline", "item": item }))).await;
                    let _ = out.send(ProviderEvent::Stream(json!({ "type": "turn_completed" }))).await;
                }
                _ = async { cancel.wait_for(|c| *c).await.map(|_| ()) } => {
                    let _ = out.send(ProviderEvent::Stream(json!({ "type": "turn_canceled", "reason": "interrupted" }))).await;
                }
            }
        })
    }
}

#[tokio::test]
async fn a_message_mid_turn_steers_instead_of_interrupting() {
    let home = temp_home();
    let provider = Arc::new(Steerable::default());
    let hub = Hub::load_with(&home, vec![provider.clone()]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "steerable", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    let send = |text: &str| {
        json!({ "type": "send_agent_message_request", "requestId": "s",
                                    "agentId": id, "text": text })
    };
    call(&hub, &conn(), send("first")).await;
    for _ in 0..50 {
        if provider.steered.lock().await.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // A command the provider runs beside its turn leaves the turn alone.
    call(&hub, &conn(), send("/goal ship")).await;
    call(&hub, &conn(), send("also this")).await;
    let done = call(
        &hub,
        &conn(),
        json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "idle", "{done}");
    assert_eq!(done["payload"]["lastMessage"], "also this");
    assert_eq!(
        *provider.turns.lock().unwrap(),
        1,
        "one turn, not interrupted"
    );
    let rows = &hub.state.lock().unwrap().agents[&id].timeline.rows;
    let users: Vec<&str> = rows
        .iter()
        .filter(|r| r.item["type"] == "user_message")
        .map(|r| r.item["text"].as_str().unwrap())
        .collect();
    assert_eq!(users, ["first", "/goal ship", "also this"]);
    assert!(rows.iter().any(|r| r.item["text"] == "Goal set: ship"));
    std::fs::remove_dir_all(home).ok();
}

/// Refuses a steered message once the turn is stopped, as a provider that notices in time does.
struct Late(Arc<tokio::sync::Notify>, Arc<Mutex<Vec<String>>>);

impl Provider for Late {
    fn id(&self) -> &str {
        "late"
    }
    fn supports_steer(&self) -> bool {
        true
    }
    fn steer(
        &self,
        _agent: &str,
        _prompt: String,
        _images: Vec<provider::ImageInput>,
        _message_id: Option<String>,
        _clear_permissions: bool,
    ) -> provider::BoxSteer {
        let stopped = self.0.clone();
        Box::pin(async move {
            stopped.notified().await;
            Ok(false)
        })
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        self.1.lock().unwrap().push(input.prompt);
        let stopped = self.0.clone();
        Box::pin(async move {
            let _ = cancel.wait_for(|c| *c).await;
            let ended = json!({ "type": "turn_canceled", "reason": "interrupted" });
            let _ = out.send(ProviderEvent::Stream(ended)).await;
            stopped.notify_one();
        })
    }
}

#[tokio::test]
async fn a_message_overtaken_by_stop_does_not_run() {
    let home = temp_home();
    let prompts = Arc::<Mutex<Vec<String>>>::default();
    let hub = Hub::load_with(&home, vec![Arc::new(Late(Arc::default(), prompts.clone()))]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "late", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    let send = |text: &str| {
        json!({ "type": "send_agent_message_request", "requestId": "s",
                "agentId": id, "text": text })
    };
    call(&hub, &conn(), send("first")).await;
    for _ in 0..200 {
        if !prompts.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    call(&hub, &conn(), send("second")).await;
    hub.cancel(&id).unwrap();
    let shown = || {
        let state = hub.state.lock().unwrap();
        let rows = &state.agents[&id].timeline.rows;
        rows.iter().any(|r| r.item["message"] == NOT_DELIVERED)
    };
    for _ in 0..200 {
        if shown() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(shown());
    assert_eq!(*prompts.lock().unwrap(), ["first"]);
    assert_eq!(hub.state.lock().unwrap().agents[&id].status, "idle");
    std::fs::remove_dir_all(home).ok();
}

/// Asks for permission, then runs until canceled. Takes a steered prompt only when `steers`.
struct Asker {
    steers: bool,
    steered: Mutex<Vec<(String, bool)>>,
    prompts: Mutex<Vec<String>>,
    answers: Arc<Mutex<Vec<Option<Value>>>>,
}

impl Provider for Asker {
    fn id(&self) -> &str {
        "asker"
    }
    fn supports_steer(&self) -> bool {
        true
    }
    fn steer(
        &self,
        _agent: &str,
        prompt: String,
        _images: Vec<provider::ImageInput>,
        _message_id: Option<String>,
        clear_permissions: bool,
    ) -> provider::BoxSteer {
        self.steered
            .lock()
            .unwrap()
            .push((prompt, clear_permissions));
        let accepted = self.steers;
        Box::pin(async move { Ok(accepted) })
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        self.prompts.lock().unwrap().push(input.prompt);
        let answers = self.answers.clone();
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            let request = json!({ "id": "p1", "kind": "tool", "name": "Bash" });
            let _ = out.send(ProviderEvent::Permission { request, reply }).await;
            tokio::spawn(async move {
                let answer = answer.await.ok();
                answers.lock().unwrap().push(answer);
            });
            // A replaced cancel channel never cancels.
            if cancel.wait_for(|c| *c).await.is_err() {
                std::future::pending::<()>().await;
            }
            let canceled = json!({ "type": "turn_canceled", "reason": "interrupted" });
            let _ = out.send(ProviderEvent::Stream(canceled)).await;
        })
    }
}

#[tokio::test]
async fn a_system_notice_leaves_the_running_turn_stoppable_and_its_question_open() {
    for steers in [true, false] {
        let home = temp_home();
        let provider = Arc::new(Asker {
            steers,
            steered: Mutex::default(),
            prompts: Mutex::default(),
            answers: Arc::default(),
        });
        let hub = Hub::load_with(&home, vec![provider.clone()]);
        let reply = call(
            &hub,
            &conn(),
            json!({ "type": "create_agent_request", "requestId": "c", "initialPrompt": "go",
                    "config": { "provider": "asker", "cwd": home.to_str().unwrap() } }),
        )
        .await;
        let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
        let until = |ready: Box<dyn Fn(&Agent) -> bool>| {
            let (hub, id) = (hub.clone(), id.clone());
            async move {
                for _ in 0..200 {
                    if ready(&hub.state.lock().unwrap().agents[&id]) {
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                panic!("timed out");
            }
        };
        until(Box::new(|a| !a.permissions.is_empty())).await;
        let turn = hub.state.lock().unwrap().agents[&id].active_turn.clone();

        hub.send_system(&id, "child finished", false).unwrap();
        until(Box::new(move |a| steers || a.queue.len() == 1)).await;
        for _ in 0..200 {
            if !provider.steered.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            *provider.steered.lock().unwrap(),
            [("child finished".to_string(), false)]
        );
        {
            let state = hub.state.lock().unwrap();
            let agent = &state.agents[&id];
            assert_eq!(agent.active_turn, turn, "the same turn goes on");
            assert_eq!(agent.permissions.len(), 1);
            assert_eq!(agent.status, "running");
        }
        assert!(provider.answers.lock().unwrap().is_empty());

        call(
            &hub,
            &conn(),
            json!({ "type": "cancel_agent_request", "requestId": "x", "agentId": id }),
        )
        .await;
        until(Box::new(|a| a.status == "idle")).await;
        assert_eq!(*provider.prompts.lock().unwrap(), ["go"]);
        // Nothing is left to answer, live or after a restart.
        let restarted = Hub::load_with(&home, vec![provider.clone()]);
        for hub in [&hub, &restarted] {
            let state = hub.state.lock().unwrap();
            let agent = &state.agents[&id];
            assert!(agent.permissions.is_empty());
            assert_eq!(agent.record["requiresAttention"], false);
            assert_eq!(agent.record["attentionReason"], Value::Null);
        }
        std::fs::remove_dir_all(home).ok();
    }
}

/// Hands the manager turns its session starts by itself.
#[derive(Default)]
struct Waker {
    sink: Mutex<Option<mpsc::UnboundedSender<provider::Background>>>,
}

impl Waker {
    fn wake(&self, agent: &str) -> (mpsc::Sender<ProviderEvent>, watch::Receiver<bool>) {
        let (tx, events) = mpsc::channel(8);
        let (cancel, cancel_rx) = watch::channel(false);
        let turn = provider::Background::Turn {
            agent_id: agent.into(),
            events,
            cancel,
        };
        let sink = self.sink.lock().unwrap().clone().unwrap();
        assert!(sink.send(turn).is_ok());
        (tx, cancel_rx)
    }
}

impl Provider for Waker {
    fn id(&self) -> &str {
        "waker"
    }
    fn watch_background(&self, sink: mpsc::UnboundedSender<provider::Background>) {
        *self.sink.lock().unwrap() = Some(sink);
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        Box::pin(async move {
            let _ = out.send(said(&format!("re: {}", input.prompt))).await;
            let _ = out
                .send(ProviderEvent::Stream(json!({ "type": "turn_completed" })))
                .await;
        })
    }
}

fn said(text: &str) -> ProviderEvent {
    ProviderEvent::Stream(json!({ "type": "timeline",
        "item": { "type": "assistant_message", "text": text } }))
}

async fn until_status(hub: &Arc<Hub>, id: &str, status: &str) {
    for _ in 0..500 {
        if hub.state.lock().unwrap().agents[id].status == status {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("agent never became {status}");
}

#[tokio::test]
async fn a_turn_the_session_starts_itself_runs_and_hands_over_to_a_queued_prompt() {
    let home = temp_home();
    let provider = Arc::new(Waker::default());
    let hub = Hub::load_with(&home, vec![provider.clone()]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "waker", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    let replies = || -> Vec<String> {
        let state = hub.state.lock().unwrap();
        let rows = &state.agents[&id].timeline.rows;
        rows.iter()
            .filter(|r| r.item["type"] == "assistant_message")
            .map(|r| r.item["text"].as_str().unwrap().to_string())
            .collect()
    };

    let (tx, _cancel) = provider.wake(&id);
    until_status(&hub, &id, "running").await;
    tx.send(said("sub-agent finished")).await.ok().unwrap();
    let completed = json!({ "type": "turn_completed" });
    tx.send(ProviderEvent::Stream(completed))
        .await
        .ok()
        .unwrap();
    drop(tx);
    until_status(&hub, &id, "idle").await;
    assert_eq!(replies(), ["sub-agent finished"]);

    // This provider cannot steer: a prompt interrupts the session's turn and runs next.
    let (tx, mut cancel) = provider.wake(&id);
    until_status(&hub, &id, "running").await;
    call(
        &hub,
        &conn(),
        json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id, "text": "hello" }),
    )
    .await;
    tokio::time::timeout(Duration::from_secs(5), cancel.wait_for(|c| *c))
        .await
        .expect("interrupted")
        .unwrap();
    let canceled = json!({ "type": "turn_canceled", "reason": "interrupted" });
    tx.send(ProviderEvent::Stream(canceled)).await.ok().unwrap();
    drop(tx);
    until_status(&hub, &id, "idle").await;
    assert_eq!(replies(), ["sub-agent finished", "re: hello"]);
    std::fs::remove_dir_all(home).ok();
}

/// A session that starts a turn by itself at the moment the prompt's own turn ends, as Claude
/// does when it reads a message sent into that turn.
#[derive(Default)]
struct Overlapper {
    waker: Waker,
    /// Kept: the session's turns never end.
    own: Mutex<Vec<mpsc::Sender<ProviderEvent>>>,
}

impl Provider for Overlapper {
    fn id(&self) -> &str {
        "overlapper"
    }
    fn watch_background(&self, sink: mpsc::UnboundedSender<provider::Background>) {
        self.waker.watch_background(sink);
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        let (own, _cancel) = self.waker.wake(&input.agent_id);
        self.own.lock().unwrap().push(own);
        Box::pin(async move {
            // Past the wait between two looks at whether the turn before is over.
            tokio::time::sleep(Duration::from_millis(9)).await;
            let completed = json!({ "type": "turn_completed" });
            let _ = out.send(ProviderEvent::Stream(completed)).await;
        })
    }
}

/// Otherwise the agent looks idle while its session works: a clean cut closed the session under
/// the turn, which lost the message it was answering.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_turn_the_session_starts_as_another_ends_is_left_running() {
    let home = temp_home();
    let provider = Arc::new(Overlapper::default());
    let hub = Hub::load_with(&home, vec![provider.clone()]);
    let mut agents = Vec::new();
    for _ in 0..200 {
        agents.push(idle_agent(&hub, "overlapper", home.to_str().unwrap()).await);
    }
    // At once: the more they wait for each other, the more often the two turns meet.
    let turn_of = |id: &String| {
        let agent = &hub.state.lock().unwrap().agents[id];
        agent.active_turn.as_ref().map(|t| t.0.clone())
    };
    let mut prompted = Vec::new();
    for id in &agents {
        hub.send_with(id, &json!({ "text": "go" }), false, true)
            .unwrap();
        prompted.push(turn_of(id));
    }
    // The sessions' turns never end: each agent has to get to its own and stay there.
    let missing = || {
        let left = agents.iter().zip(&prompted).filter(|(id, prompted)| {
            let turn = turn_of(id);
            turn.is_none() || turn == **prompted
        });
        left.count()
    };
    for _ in 0..100 {
        if missing() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(missing(), 0, "of {} turns", agents.len());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_turn_that_ends_late_does_not_end_the_one_that_took_over() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(Waker::default())]);
    let id = idle_agent(&hub, "waker", home.to_str().unwrap()).await;
    let turn = {
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        Hub::begin_turn(agent);
        agent.active_turn.clone().unwrap().0
    };
    let status = || hub.state.lock().unwrap().agents[&id].status;
    let completed = || Some(json!({ "type": "turn_completed" }));
    assert!(!hub.finish(&id, "turn-before", completed()));
    assert_eq!(status(), "running");
    assert!(!hub.finish(&id, &turn, completed()));
    assert_eq!(status(), "idle");
    std::fs::remove_dir_all(home).ok();
}

/// Ends a "plan" turn with a deferred approval card; records every other turn.
#[derive(Default)]
struct Planner {
    inputs: Mutex<Vec<TurnInput>>,
}

impl Provider for Planner {
    fn id(&self) -> &str {
        "planner"
    }
    fn features(&self, _agent_id: &str, config: &Value) -> Option<Value> {
        let on = config.pointer("/featureValues/plan_mode") == Some(&json!(true));
        Some(json!([{ "type": "toggle", "id": "plan_mode", "value": on }]))
    }
    fn check_feature(&self, _config: &Value, id: &str, _value: &Value) -> Result<(), String> {
        (id == "plan_mode")
            .then_some(())
            .ok_or_else(|| format!("Unknown feature: {id}"))
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        let plan = input.prompt == "plan";
        self.inputs.lock().unwrap().push(input);
        Box::pin(async move {
            if plan {
                let mut feature_values = Map::new();
                feature_values.insert("plan_mode".into(), json!(false));
                let _ = out
                    .send(ProviderEvent::DeferredPermission {
                        request: json!({ "id": "card", "kind": "plan", "name": "Plan" }),
                        follow_up: provider::FollowUp {
                            prompt: "IMPLEMENT".into(),
                            feature_values,
                        },
                        on_deny: Some(json!({ "type": "tool_call", "callId": "card",
                                              "name": "plan_approval", "metadata": { "approved": false } })),
                    })
                    .await;
            }
            let _ = out
                .send(ProviderEvent::Stream(json!({ "type": "turn_completed" })))
                .await;
        })
    }
}

#[tokio::test]
async fn a_deferred_permission_outlives_its_turn_and_runs_its_follow_up() {
    let home = temp_home();
    let provider = Arc::new(Planner::default());
    let hub = Hub::load_with(&home, vec![provider.clone()]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "planner", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    let c = conn();

    // Features are stored through set_agent_feature_request and validated.
    let set = call(
        &hub,
        &c,
        json!({ "type": "set_agent_feature_request", "requestId": "f", "agentId": id,
                "featureId": "plan_mode", "value": true }),
    )
    .await;
    assert_eq!(set["type"], "set_agent_feature_response");
    assert_eq!(set["payload"]["accepted"], true, "{set}");
    let bad = call(
        &hub,
        &c,
        json!({ "type": "set_agent_feature_request", "requestId": "f2", "agentId": id,
                "featureId": "nope", "value": true }),
    )
    .await;
    assert_eq!(bad["payload"]["accepted"], false);
    assert_eq!(bad["payload"]["error"], "Unknown feature: nope");

    let idle_with_card = |hub: &Arc<Hub>| {
        let state = hub.state.lock().unwrap();
        let agent = &state.agents[&id];
        agent.status == "idle" && agent.permissions.len() == 1
    };
    let send = |text: &str| json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id, "text": text });
    call(&hub, &c, send("plan")).await;
    for _ in 0..200 {
        if idle_with_card(&hub) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(idle_with_card(&hub), "the card stays open on an idle agent");
    let fetched = call(
        &hub,
        &c,
        json!({ "type": "fetch_agent_request", "requestId": "g", "agentId": id }),
    )
    .await;
    let agent = &fetched["payload"]["agent"];
    assert_eq!(agent["status"], "idle", "{fetched}");
    assert_eq!(agent["pendingPermissions"][0]["id"], "card");
    assert_eq!(agent["attentionReason"], "permission");
    assert_eq!(
        agent["features"],
        json!([{ "type": "toggle", "id": "plan_mode", "value": true }])
    );

    // Approving patches the features and runs the follow-up as a new turn.
    hub.handle(
        &json!({ "type": "agent_permission_response", "agentId": id, "requestId": "card",
                 "response": { "behavior": "allow" } }),
        &c,
    )
    .await;
    let done = call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    assert_eq!(done["payload"]["status"], "idle", "{done}");
    {
        let inputs = provider.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[1].prompt, "IMPLEMENT");
        assert_eq!(inputs[1].config["featureValues"]["plan_mode"], false);
        let state = hub.state.lock().unwrap();
        let agent = &state.agents[&id];
        assert!(agent.permissions.is_empty());
        assert!(agent
            .timeline
            .rows
            .iter()
            .any(|r| r.item["type"] == "user_message" && r.item["text"] == "IMPLEMENT"));
    }

    // A new prompt denies an open card and records the denial.
    call(&hub, &c, send("plan")).await;
    for _ in 0..200 {
        if idle_with_card(&hub) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    run(&hub, &id, json!({ "text": "other" })).await;
    let inputs: Vec<String> = provider
        .inputs
        .lock()
        .unwrap()
        .iter()
        .map(|i| i.prompt.clone())
        .collect();
    assert_eq!(inputs, ["plan", "IMPLEMENT", "plan", "other"]);
    let state = hub.state.lock().unwrap();
    let agent = &state.agents[&id];
    assert!(agent.permissions.is_empty());
    assert!(agent
        .timeline
        .rows
        .iter()
        .any(|r| r.item["name"] == "plan_approval" && r.item["metadata"]["approved"] == false));
    drop(state);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn focused_agent_writes_commit_text_when_nothing_else_is_configured() {
    use crate::workspaces::testutil::{temp_dir, temp_repo};
    let repo = temp_repo();
    let cwd = repo.to_str().unwrap();
    std::fs::write(
        repo.join("c.txt"),
        "respond with exactly: {\"message\":\"Add c\"}\n",
    )
    .unwrap();
    let hub = Hub::load(&temp_home());
    let id = create(&hub, cwd).await;

    let sel = hub.focused_selection(&id, cwd).unwrap();
    assert_eq!(sel["provider"], "mock");
    assert!(hub.focused_selection(&id, "/elsewhere").is_none());
    assert!(hub.focused_selection("nope", cwd).is_none());
    let with = hub.structured_candidates(cwd, Some(&id)).await;
    assert_eq!(with.last().unwrap().provider, "mock", "{with:?}");

    let msg = json!({"type":"checkout_commit_request","cwd":cwd,"requestId":"r"});
    let ctx = crate::workspaces::git::Ctx::for_home(temp_dir());
    let unfocused = crate::workspaces::git_metadata::fill(&msg, &ctx, &hub, None)
        .await
        .unwrap();
    assert_eq!(unfocused["message"], "Update files");
    let focused = crate::workspaces::git_metadata::fill(&msg, &ctx, &hub, Some(&id))
        .await
        .unwrap();
    assert_eq!(focused["message"], "Add c");
}

#[tokio::test]
async fn focused_agent_names_a_workspace_when_nothing_else_is_configured() {
    use crate::workspaces::testutil::temp_repo;
    let repo = temp_repo();
    let cwd = repo.to_str().unwrap();
    let hub = Hub::load(&temp_home());
    let id = create(&hub, cwd).await;
    let context = json!({
        "prompt": "respond with exactly: {\"title\":\"Fix login\",\"branch\":\"fix-login\"}",
        "attachments": [],
    });

    let unfocused = crate::workspaces::auto_name::generate(&hub, cwd, &context, None).await;
    assert!(
        unfocused.is_none() || unfocused.as_ref().unwrap().0.as_deref() != Some("Fix login"),
        "{unfocused:?}"
    );
    let focused = crate::workspaces::auto_name::generate(&hub, cwd, &context, Some(&id))
        .await
        .unwrap();
    assert_eq!(focused.0.as_deref(), Some("Fix login"));
    assert_eq!(focused.1.as_deref(), Some("fix-login"));
}

/// A provider whose stored history carries sub-agents (OMP's replay).
struct SubagentHistory;

impl Provider for SubagentHistory {
    fn id(&self) -> &str {
        "subhist"
    }
    fn async_history(&self) -> bool {
        true
    }
    fn load_history(&self, _persistence: Value) -> provider::BoxHistory {
        Box::pin(async {
            Ok(vec![
                json!({ "type": "user_message", "text": "go" }),
                json!({ "type": "provider_subagent", "provider": "subhist",
                    "event": { "type": "upsert", "id": "s1", "title": "Child",
                               "status": "running", "toolCallId": "tc" } }),
                json!({ "type": "provider_subagent", "provider": "subhist",
                    "event": { "type": "timeline", "id": "s1",
                               "item": { "type": "assistant_message", "text": "child" } } }),
                json!({ "type": "provider_subagent", "provider": "subhist",
                    "event": { "type": "upsert", "id": "s1", "status": "completed" } }),
                json!({ "type": "assistant_message", "text": "done" }),
            ])
        })
    }
    fn run_turn(
        &self,
        _input: TurnInput,
        _out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        Box::pin(async {})
    }
}

#[tokio::test]
async fn stored_history_restores_provider_subagents() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(SubagentHistory)]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
                "config": { "provider": "subhist", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    {
        // As a stored agent after a restart: not hydrated, with a handle.
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        agent.hydrated = false;
        agent.timeline.rows.clear();
        agent.record.insert(
            "persistence".into(),
            json!({ "provider": "subhist", "sessionId": "x" }),
        );
    }
    let mut events = hub.subscribe();
    let tl = call(
        &hub,
        &conn(),
        json!({ "type": "fetch_agent_timeline_request", "requestId": "t", "agentId": id }),
    )
    .await;
    let texts: Vec<_> = tl["payload"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["item"]["text"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(texts, ["go", "done"], "{tl}");
    let listed = call(
        &hub,
        &conn(),
        json!({ "type": "agent.provider_subagents.list.request", "requestId": "l", "parentAgentId": id }),
    )
    .await;
    let subs = listed["payload"]["subagents"].as_array().unwrap();
    assert_eq!(subs.len(), 1, "{listed}");
    assert_eq!(subs[0]["title"], "Child");
    assert_eq!(subs[0]["status"], "completed");
    assert_eq!(subs[0]["provider"], "subhist");
    let rows = call(
        &hub,
        &conn(),
        json!({ "type": "agent.provider_subagents.timeline.get.request", "requestId": "r",
                "parentAgentId": id, "subagentId": "s1" }),
    )
    .await;
    assert_eq!(
        rows["payload"]["rows"][0]["item"]["text"], "child",
        "{rows}"
    );
    // Restored quietly: no subagent broadcast.
    while let Ok(event) = events.try_recv() {
        assert_ne!(event.kind, EventKind::Subagents);
    }
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn provider_catalog_and_import_answer_natively() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(mock::MockProvider::new("claude"))]);
    let cwd = home.to_str().unwrap();
    let models = call(
        &hub,
        &conn(),
        json!({ "type": "list_provider_models_request", "requestId": "m", "provider": "claude" }),
    )
    .await;
    assert_eq!(models["type"], "list_provider_models_response");
    assert_eq!(models["payload"]["error"], Value::Null, "{models}");
    assert_eq!(models["payload"]["models"][0]["provider"], "claude");
    let unknown = call(
        &hub,
        &conn(),
        json!({ "type": "list_provider_models_request", "requestId": "u", "provider": "nope" }),
    )
    .await;
    assert_eq!(unknown["payload"]["error"], "Unknown provider: nope");
    let modes = call(
        &hub,
        &conn(),
        json!({ "type": "list_provider_modes_request", "requestId": "md", "provider": "claude" }),
    )
    .await;
    assert_eq!(modes["type"], "list_provider_modes_response");
    assert_eq!(modes["payload"]["error"], Value::Null, "{modes}");
    assert!(modes["payload"]["modes"].is_array(), "{modes}");
    let features = call(
        &hub,
        &conn(),
        json!({ "type": "list_provider_features_request", "requestId": "f",
            "draftConfig": { "provider": "claude", "cwd": cwd,
                "featureValues": { "test_feature": true } } }),
    )
    .await;
    assert_eq!(features["type"], "list_provider_features_response");
    assert_eq!(
        features["payload"]["features"][0]["id"], "test_feature",
        "{features}"
    );
    assert_eq!(features["payload"]["features"][0]["value"], true);
    let available = call(
        &hub,
        &conn(),
        json!({ "type": "list_available_providers_request", "requestId": "a" }),
    )
    .await;
    assert_eq!(available["type"], "list_available_providers_response");
    let list = available["payload"]["providers"].as_array().unwrap();
    assert!(
        list.iter()
            .any(|p| p["provider"] == "claude" && p["available"] == true),
        "{available}"
    );
    // The first read of a folder starts the checks; one that waits sees them done.
    let read = json!({ "type": "get_providers_snapshot_request", "requestId": "s", "cwd": cwd });
    let first = call(&hub, &conn(), read.clone()).await;
    let entries = first["payload"]["entries"].as_array().unwrap();
    let claude = entries.iter().find(|e| e["provider"] == "claude").unwrap();
    assert_eq!(claude["status"], "loading", "{claude}");
    hub.provider_snapshot(cwd, None).await;
    let snapshot = call(&hub, &conn(), read).await;
    assert_eq!(snapshot["type"], "get_providers_snapshot_response");
    let entries = snapshot["payload"]["entries"].as_array().unwrap();
    let claude = entries.iter().find(|e| e["provider"] == "claude").unwrap();
    assert_eq!(claude["status"], "ready", "{claude}");
    assert!(entries.iter().any(|e| e["provider"] == "codex"));

    let mut events = hub.subscribe();
    let frames = hub
        .handle(
            &json!({ "type": "refresh_providers_snapshot_request", "requestId": "r", "cwd": cwd }),
            &conn(),
        )
        .await;
    assert_eq!(frames.len(), 1);
    let kind = EventKind::Providers {
        custom_icons: true,
        compact: false,
    };
    // Everyone is told that it is being asked again, then what it said.
    let mut statuses = Vec::new();
    while let Ok(event) = events.try_recv() {
        if event.kind != kind {
            continue;
        }
        let update: Value = serde_json::from_str(&event.frame).unwrap();
        let payload = &update["message"]["payload"];
        assert_eq!(payload["cwd"], cwd);
        let entries = payload["entries"].as_array().unwrap();
        let claude = entries.iter().find(|e| e["provider"] == "claude").unwrap();
        statuses.push(claude["status"].as_str().unwrap().to_string());
    }
    statuses.dedup();
    assert_eq!(statuses, ["loading", "ready"]);
    let ack = &frames[0]["message"];
    assert_eq!(ack["type"], "refresh_providers_snapshot_response");
    assert_eq!(ack["payload"]["acknowledged"], true);
    assert_eq!(ack["payload"]["requestId"], "r");

    let recent = json!({ "type": "fetch_recent_provider_sessions_request", "requestId": "rp",
                         "cwd": cwd, "providers": ["claude"] });
    let listed = call(&hub, &conn(), recent.clone()).await;
    assert_eq!(
        listed["type"], "fetch_recent_provider_sessions_response",
        "{listed}"
    );
    let ids: Vec<_> = listed["payload"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["providerHandleId"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(ids, ["sess-1", "sess-2"]);
    assert_eq!(listed["payload"]["entries"][0]["providerId"], "claude");
    assert_eq!(
        listed["payload"]["entries"][0]["lastActivityAt"],
        "1970-01-01T00:00:02.000Z"
    );
    assert!(listed["payload"]
        .get("filteredAlreadyImportedCount")
        .is_none());
    let bad = call(
        &hub,
        &conn(),
        json!({ "type": "fetch_recent_provider_sessions_request",
                                           "requestId": "b", "since": "nope" }),
    )
    .await;
    assert_eq!(bad["payload"]["code"], "invalid_since");

    // What a project import offers and brings in.
    let mut offered = hub.importable_in(cwd).await;
    offered.retain(|s| s["providerId"] == "claude");
    assert_eq!(offered.len(), 2, "{offered:?}");
    let second = &offered[1];
    assert_eq!(hub.holder_of("claude", "sess-2"), None);
    let agent = hub.import_native(second).await.unwrap();
    assert_eq!(hub.holder_of("claude", "sess-2"), Some(agent.clone()));
    assert!(hub.import_native(second).await.is_err());
    hub.archive(&agent).unwrap();
    assert_eq!(hub.holder_of("claude", "sess-2"), None);

    let import = json!({ "type": "import_agent_request", "requestId": "i",
                         "provider": "claude", "sessionId": "sess-1", "cwd": cwd });
    let imported = call(&hub, &conn(), import.clone()).await;
    assert_eq!(imported["payload"]["status"], "agent_resumed", "{imported}");
    // With what the session last ran with.
    let agent = &imported["payload"]["agent"];
    assert_eq!(agent["title"], "Imported sess-1", "{agent}");
    assert_eq!(agent["currentModeId"], "always-ask", "{agent}");
    let id = imported["payload"]["agentId"].as_str().unwrap().to_string();
    let again = call(&hub, &conn(), import.clone()).await;
    assert_eq!(again["payload"]["status"], "agent_create_failed");
    assert!(again["payload"]["error"]
        .as_str()
        .unwrap()
        .contains("already imported"));
    let listed = call(&hub, &conn(), recent).await;
    assert_eq!(
        listed["payload"]["entries"].as_array().unwrap().len(),
        1,
        "{listed}"
    );
    assert_eq!(listed["payload"]["filteredAlreadyImportedCount"], 1);
    // Archived: importing the same session brings the same agent back.
    hub.archive(&id).unwrap();
    let back = call(&hub, &conn(), import).await;
    assert_eq!(back["payload"]["status"], "agent_resumed", "{back}");
    assert_eq!(back["payload"]["agentId"], id.as_str());
    // Refresh reloads the stored history under a new epoch.
    let refreshed = call(
        &hub,
        &conn(),
        json!({ "type": "refresh_agent_request", "requestId": "r", "agentId": id }),
    )
    .await;
    assert_eq!(
        refreshed["payload"]["status"], "agent_refreshed",
        "{refreshed}"
    );
    // Compact snapshot for capable clients; not modified on a matching hash.
    let compact = conn();
    compact.lock().unwrap().compact_snapshots = true;
    let first = call(
        &hub,
        &compact,
        json!({ "type": "get_providers_snapshot_request", "requestId": "s2" }),
    )
    .await;
    let hash = first["payload"]["snapshotHash"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(first["payload"]["compactSnapshot"]["entries"].is_array());
    assert_eq!(first["payload"]["entries"], json!([]));
    let again = call(
        &hub,
        &compact,
        json!({ "type": "get_providers_snapshot_request", "requestId": "s3", "ifNoneMatch": hash }),
    )
    .await;
    assert_eq!(again["payload"]["notModified"], true);
    assert!(again["payload"].get("compactSnapshot").is_none());
    let missing = call(
        &hub,
        &conn(),
        json!({ "type": "import_agent_request", "requestId": "x", "provider": "claude" }),
    )
    .await;
    assert_eq!(
        missing["payload"]["error"],
        "Import requires providerId and providerHandleId"
    );
}

#[test]
fn compact_snapshot_shares_thinking_sets_and_downgrades_icons() {
    let opts = json!([{ "id": "low", "label": "Low" }]);
    let entries = vec![json!({ "provider": "codex", "status": "ready", "models": [
        { "provider": "codex", "id": "a", "label": "A", "thinkingOptions": opts, "defaultThinkingOptionId": "low" },
        { "provider": "codex", "id": "b", "label": "B", "thinkingOptions": opts, "defaultThinkingOptionId": "low" },
        { "provider": "codex", "id": "c", "label": "C" },
    ]})];
    let (snapshot, hash) = encode_snapshot(&entries);
    assert_eq!(
        snapshot["thinkingSets"],
        json!([{ "options": opts, "defaultOptionId": "low" }])
    );
    let models = &snapshot["entries"][0]["models"];
    assert_eq!(
        models[0],
        json!({ "id": "a", "label": "A", "thinkingSet": 0 })
    );
    assert_eq!(models[1]["thinkingSet"], 0);
    assert_eq!(models[2], json!({ "id": "c", "label": "C" }));
    assert_eq!(hash, encode_snapshot(&entries).1);

    let home = temp_home();
    let hub = Hub::load_with(&home, vec![]);
    let modes = json!([{ "id": "a", "icon": "Rocket" }, { "id": "b", "icon": "ShieldOff" }]);
    let old = hub.client_entries(vec![json!({ "provider": "x", "modes": modes })], false);
    assert_eq!(old[0]["modes"][0]["icon"], "ShieldCheck");
    assert_eq!(old[0]["modes"][1]["icon"], "ShieldOff");
    let new = hub.client_entries(vec![json!({ "provider": "x", "modes": modes })], true);
    assert_eq!(new[0]["modes"][0]["icon"], "Rocket");
}

#[test]
fn canonical_json_matches_node() {
    // Same fixture as packages/server/src/server/session/provider/snapshot-hash.test.ts.
    let snapshot = json!({
        "thinkingSets": [{ "options": [{ "id": "low", "label": "Low" }], "defaultOptionId": "low" }],
        "entries": [{ "provider": "codex", "status": "ready", "models": [{ "id": "a", "thinkingSet": 0 }] }],
    });
    assert_eq!(
        canonical_json(&snapshot),
        r#"{"entries":[{"models":[{"id":"a","thinkingSet":0}],"provider":"codex","status":"ready"}],"thinkingSets":[{"defaultOptionId":"low","options":[{"id":"low","label":"Low"}]}]}"#
    );
    assert_eq!(
        canonical_json(&json!({ "b": 1, "f": 1.5, "g": "é\n", "h": 2.0 })),
        r#"{"b":1,"f":1.5,"g":"é\n","h":2}"#
    );
}

#[tokio::test]
async fn fork_context_curates_the_chat_up_to_a_boundary() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    for (n, text) in [
        "Say 'hello world' and nothing else",
        "Say 'second' and nothing else",
    ]
    .iter()
    .enumerate()
    {
        call(
            &hub,
            &c,
            json!({ "type": "send_agent_message_request", "requestId": format!("s{n}"),
            "agentId": id, "text": text }),
        )
        .await;
        call(
            &hub,
            &c,
            json!({ "type": "wait_for_finish_request", "requestId": format!("w{n}"),
            "agentId": id, "timeoutMs": 5000 }),
        )
        .await;
    }
    let all = call(
        &hub,
        &c,
        json!({ "type": "agent.fork_context.request", "requestId": "f1", "agentId": id }),
    )
    .await;
    let p = &all["payload"];
    assert_eq!(all["type"], "agent.fork_context.response");
    assert_eq!(p["error"], Value::Null, "{all}");
    assert_eq!(p["itemCount"], 4);
    assert_eq!(p["attachment"]["contextKind"], "chat_history");
    let text = p["attachment"]["text"].as_str().unwrap();
    assert!(
        text.starts_with("<chat-history-summary>\nChat history from a previous "),
        "{text}"
    );
    assert!(text.contains("Source agent: T\n"), "{text}");
    assert!(
        text.contains("[User] Say 'hello world' and nothing else\n[Assistant] hello world"),
        "{text}"
    );
    assert!(
        text.ends_with("[Assistant] Hello world\n</chat-history-summary>"),
        "{text}"
    );

    // Up to the first assistant row, by cursor.
    let tl = call(
        &hub,
        &c,
        json!({ "type": "fetch_agent_timeline_request", "requestId": "t", "agentId": id,
        "projection": "canonical" }),
    )
    .await;
    let entries = tl["payload"]["entries"].as_array().unwrap();
    let first_reply = entries
        .iter()
        .find(|e| e["item"]["type"] == "assistant_message")
        .unwrap();
    let cursor = json!({ "epoch": tl["payload"]["epoch"], "seq": first_reply["seqStart"] });
    let cut = call(
        &hub,
        &c,
        json!({ "type": "agent.fork_context.request", "requestId": "f2", "agentId": id,
        "boundaryCursor": cursor }),
    )
    .await;
    assert_eq!(cut["payload"]["itemCount"], 2, "{cut}");
    assert_eq!(cut["payload"]["boundaryCursor"], cursor);
    assert!(!cut["payload"]["attachment"]["text"]
        .as_str()
        .unwrap()
        .contains("[Assistant] Hello world"));

    let stale = call(
        &hub,
        &c,
        json!({ "type": "agent.fork_context.request", "requestId": "f3", "agentId": id,
        "boundaryCursor": { "epoch": "old", "seq": 1 } }),
    )
    .await;
    assert_eq!(stale["payload"]["attachment"], Value::Null);
    assert_eq!(
        stale["payload"]["error"],
        "Selected timeline position is no longer available."
    );
    let missing = call(
        &hub,
        &c,
        json!({ "type": "agent.fork_context.request", "requestId": "f4", "agentId": id,
        "boundaryMessageId": "nope" }),
    )
    .await;
    assert_eq!(
        missing["payload"]["error"],
        "Selected assistant message is no longer available."
    );
    assert_eq!(missing["payload"]["boundaryMessageId"], "nope");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn config_apply_sets_the_bundle_in_order() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    hub.mutate(&id, |agent| {
        agent
            .record
            .insert("config".into(), json!({ "thinkingOptionId": "high" }));
        Ok(())
    })
    .unwrap();
    let applied = call(
        &hub,
        &c,
        json!({ "type": "agent.config.apply.request", "requestId": "a1", "agentId": id,
        "config": { "modelId": "m2", "modeId": "plan", "thinkingOptionId": null,
                    "featureValues": { "fast": true } } }),
    )
    .await;
    assert_eq!(applied["type"], "agent.config.apply.response");
    assert_eq!(
        applied["payload"],
        json!({ "requestId": "a1", "agentId": id, "accepted": true, "error": null, "notice": null })
    );
    let config = hub.state.lock().unwrap().agents[&id].record["config"].clone();
    assert_eq!(config["model"], "m2");
    assert_eq!(config["modeId"], "plan");
    assert!(config.get("thinkingOptionId").is_none(), "{config}");
    assert_eq!(config["featureValues"]["fast"], true);

    // An omitted field is left alone.
    call(
        &hub,
        &c,
        json!({ "type": "agent.config.apply.request", "requestId": "a2", "agentId": id,
        "config": { "modeId": "default" } }),
    )
    .await;
    let config = hub.state.lock().unwrap().agents[&id].record["config"].clone();
    assert_eq!(config["model"], "m2");
    assert_eq!(config["modeId"], "default");

    let unknown = call(
        &hub,
        &c,
        json!({ "type": "agent.config.apply.request", "requestId": "a3", "agentId": "nope",
        "config": {} }),
    )
    .await;
    assert_eq!(unknown["payload"]["accepted"], false);
    assert_eq!(unknown["payload"]["agentId"], "nope");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn detach_and_prompt_index() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let cwd = home.to_str().unwrap();
    let parent = probe_agent(&hub, cwd, json!({})).await;
    let labels =
        json!({ "frogg.parent-agent-id": parent, "frogg.open-agent-tab.c1": "1", "keep": "x" });
    let child = probe_agent(&hub, cwd, json!({ "labels": labels })).await;
    let r = call(
        &hub,
        &conn(),
        json!({ "type": "agent.detach.request", "requestId": "d1", "agentId": child }),
    )
    .await;
    assert_eq!(r["type"], "agent.detach.response");
    assert_eq!(r["payload"]["accepted"], true, "{r}");
    let fetched = call(
        &hub,
        &conn(),
        json!({ "type": "fetch_agent_request", "requestId": "f", "agentId": child }),
    )
    .await;
    assert_eq!(
        fetched["payload"]["agent"]["labels"],
        json!({ "keep": "x" }),
        "{fetched}"
    );

    let long = format!("  hello\n\n{}", "x".repeat(200));
    run(&hub, &child, json!({ "text": long })).await;
    let r = call(
        &hub,
        &conn(),
        json!({ "type": "agent.timeline.list_prompts.request", "requestId": "p1", "agentId": child }),
    )
    .await;
    let p = &r["payload"];
    assert_eq!(p["error"], Value::Null, "{r}");
    let preview = p["prompts"][0]["preview"].as_str().unwrap();
    assert!(preview.starts_with("hello x"), "{preview}");
    assert_eq!(preview.encode_utf16().count(), 120);
    assert!(preview.ends_with('…'));
    assert!(!p["epoch"].as_str().unwrap().is_empty());
    std::fs::remove_dir_all(home).ok();
}

/// A relayed Discord post reaches its row with the author and the structured items,
/// on create and on send, and a client cannot forge the stamp.
#[tokio::test]
async fn relayed_prompts_carry_their_sender() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    {
        let mut conn = c.lock().unwrap();
        conn.identity.owner = true;
        conn.identity.bridge = true;
        conn.observe_hello(r#"{"type":"hello","clientId":"bridge","clientType":"cli"}"#);
    }
    let relay = json!({ "source": "discord", "externalId": "7", "displayName": "st3v3",
                        "items": [{ "kind": "post", "text": "test" }] });
    let created = call(
        &hub,
        &c,
        json!({ "type": "create_agent_request", "requestId": "c", "onBehalfOf": relay,
                "initialPrompt": "Respond with exactly: ONE",
                "config": { "provider": "mock", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = created["payload"]["agentId"].as_str().unwrap().to_string();
    for (forged, conn) in [(Value::Null, &c), (json!({ "principalId": "x" }), &conn())] {
        call(
            &hub,
            conn,
            json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
                    "text": "Respond with exactly: TWO", "onBehalfOf": relay, "_sender": forged }),
        )
        .await;
    }
    let state = hub.state.lock().unwrap();
    let users: Vec<&Value> = state.agents[&id]
        .timeline
        .rows
        .iter()
        .map(|r| &r.item)
        .filter(|i| i["type"] == "user_message")
        .collect();
    assert_eq!(users.len(), 3, "{users:?}");
    for item in &users[..2] {
        assert_eq!(item["sender"]["principalId"], "discord:7");
        assert_eq!(item["sender"]["relayItems"][0]["text"], "test");
    }
    assert!(users[2].get("sender").is_none(), "{}", users[2]);
    drop(state);
    std::fs::remove_dir_all(home).ok();
}

/// After a restart the timeline comes from the provider, which does not know who sent what.
#[tokio::test]
async fn prompts_keep_their_sender_across_a_restart() {
    let home = temp_home();
    let c = conn();
    {
        let mut conn = c.lock().unwrap();
        conn.identity.owner = true;
        conn.identity.device_name = Some("Pixel 8 Pro".into());
        conn.observe_hello(r#"{"type":"hello","clientId":"phone","clientType":"browser"}"#);
    }
    let hub = Hub::load_with(&home, vec![Arc::new(SubagentHistory)]);
    let created = call(
        &hub,
        &c,
        json!({ "type": "create_agent_request", "requestId": "c", "initialPrompt": "go",
                "clientMessageId": "m1",
                "config": { "provider": "subhist", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = created["payload"]["agentId"].as_str().unwrap().to_string();
    {
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        agent.record.insert(
            "persistence".into(),
            json!({ "provider": "subhist", "sessionId": "x" }),
        );
        hub.persist(agent);
    }
    drop(hub);
    let hub = Hub::load_with(&home, vec![Arc::new(SubagentHistory)]);
    let tl = call(
        &hub,
        &conn(),
        json!({ "type": "fetch_agent_timeline_request", "requestId": "t", "agentId": id }),
    )
    .await;
    let first = &tl["payload"]["entries"][0]["item"];
    assert_eq!(first["text"], "go", "{tl}");
    assert_eq!(first["sender"]["principalId"], "owner", "{tl}");
    assert_eq!(first["sender"]["deviceName"], "Pixel 8 Pro", "{tl}");
    std::fs::remove_dir_all(home).ok();
}

/// #251: a background initial prompt reports `running` in the create reply, and a turn
/// that cannot start fails the create instead of resolving.
#[tokio::test]
async fn create_with_initial_prompt_reports_running_and_fails_when_turn_cannot_start() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let cwd = home.to_str().unwrap();
    let created = call(
        &hub,
        &c,
        json!({ "type": "create_agent_request", "requestId": "c",
                "initialPrompt": "wait for interrupt",
                "config": { "provider": "mock", "cwd": cwd } }),
    )
    .await;
    assert_eq!(created["payload"]["status"], "agent_created", "{created}");
    assert_eq!(
        created["payload"]["agent"]["status"], "running",
        "{created}"
    );

    let failed = call(
        &hub,
        &c,
        json!({ "type": "create_agent_request", "requestId": "f",
                "initialPrompt": "Respond with exactly: ONE",
                "config": { "provider": "mock", "cwd": cwd, "title": "Start failure agent" } }),
    )
    .await;
    assert_eq!(
        failed["payload"]["status"], "agent_create_failed",
        "{failed}"
    );
    assert_eq!(failed["payload"]["error"], "Initial turn failed to start");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn history_search_covers_names_and_messages() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, home.to_str().unwrap()).await;
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s1",
                "agentId": id, "text": "Respond with exactly: purple walrus" }),
    )
    .await;
    call(
        &hub,
        &c,
        json!({ "type": "wait_for_finish_request", "requestId": "w1",
                "agentId": id, "timeoutMs": 5000 }),
    )
    .await;
    let search = |q: &str, text: bool| {
        json!({ "type": "fetch_agent_history_request", "requestId": "h1",
                "search": q, "searchText": text })
    };
    // The write lands just after the turn.
    let mut found = Value::Null;
    for _ in 0..100 {
        found = call(&hub, &c, search("WALRUS", true)).await["payload"]["entries"].clone();
        if found.as_array().is_some_and(|e| !e.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(found[0]["agent"]["id"], json!(id), "{found}");
    let lines = found[0]["textMatches"].as_array().unwrap();
    assert_eq!(lines[0]["role"], "assistant", "{lines:?}");
    assert_eq!(lines[0]["snippet"], "purple walrus");
    assert_eq!(lines[0]["ranges"], json!([{ "start": 7, "length": 6 }]));
    assert_eq!(lines[1]["role"], "user");
    assert!(found[0].get("searchMatches").is_none());

    let names_only = call(&hub, &c, search("walrus", false)).await;
    assert_eq!(names_only["payload"]["entries"], json!([]));
    let title = call(&hub, &c, search("t", true)).await;
    assert_eq!(
        title["payload"]["entries"][0]["searchMatches"],
        json!([{ "field": "title", "ranges": [{ "start": 0, "length": 1 }] }])
    );
    let project = home.file_name().unwrap().to_str().unwrap();
    let by_project = call(&hub, &c, search(project, false)).await;
    assert_eq!(
        by_project["payload"]["entries"][0]["agent"]["id"],
        json!(id)
    );

    hub.delete(&id).unwrap();
    assert!(hub.text.search("walrus").is_empty());
}

#[tokio::test]
async fn provider_diagnostic_answers_natively() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(mock::MockProvider::new("claude"))]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "provider_diagnostic_request", "requestId": "d", "provider": "claude" }),
    )
    .await;
    assert_eq!(reply["type"], "provider_diagnostic_response");
    assert_eq!(reply["payload"]["requestId"], "d");
    let text = reply["payload"]["diagnostic"].as_str().unwrap();
    assert!(text.contains("  Binary: claude\n"), "{text}");
    assert!(text.contains("  Modes: "), "{text}");
    assert!(text.contains("  Models: "), "{text}");
    assert!(text.contains("  Status: "), "{text}");
    let unknown = call(
        &hub,
        &conn(),
        json!({ "type": "provider_diagnostic_request", "requestId": "u", "provider": "nope" }),
    )
    .await;
    assert_eq!(
        unknown["payload"]["diagnostic"],
        "nope\n  Error: Provider nope is not configured"
    );
}

#[tokio::test]
async fn workspace_clear_attention_clears_owned_agents_only() {
    let home = temp_home();
    std::fs::create_dir_all(home.join("projects")).unwrap();
    std::fs::write(
        home.join("projects").join("workspaces.json"),
        json!([{ "workspaceId": "w1", "projectId": "p1", "cwd": home.to_str().unwrap(),
                 "kind": "directory", "displayName": "w", "createdAt": "c", "updatedAt": "u",
                 "archivedAt": null }])
        .to_string(),
    )
    .unwrap();
    let hub = Hub::load(&home);
    let a = create(&hub, home.to_str().unwrap()).await;
    let b = create(&hub, home.to_str().unwrap()).await;
    let c = create(&hub, home.to_str().unwrap()).await;
    {
        let mut state = hub.state.lock().unwrap();
        for (id, ws, reason) in [
            (&a, "w1", "finished"),
            (&b, "w1", "permission"),
            (&c, "w2", "finished"),
        ] {
            let r = &mut state.agents.get_mut(id).unwrap().record;
            r.insert("workspaceId".into(), json!(ws));
            r.insert("requiresAttention".into(), json!(true));
            r.insert("attentionReason".into(), json!(reason));
        }
    }
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "workspace.clear_attention.request", "requestId": "r1",
                "workspaceId": ["w1", "missing"] }),
    )
    .await;
    assert_eq!(reply["type"], "workspace.clear_attention.response");
    let p = &reply["payload"];
    assert_eq!(p["clearedAgentIds"], json!([a]), "{reply}");
    assert_eq!(p["success"], false);
    assert_eq!(p["results"][0]["success"], true);
    assert_eq!(p["error"], "Workspace not found: missing");
    let state = hub.state.lock().unwrap();
    assert_eq!(state.agents[&a].record["requiresAttention"], false);
    assert_eq!(state.agents[&b].record["requiresAttention"], true);
    assert_eq!(state.agents[&c].record["requiresAttention"], true);
}

#[tokio::test]
async fn daemon_diagnostics_answers_natively() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(mock::MockProvider::new("claude"))]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "diagnostics.request", "requestId": "x" }),
    )
    .await;
    assert_eq!(reply["type"], "diagnostics.response");
    assert_eq!(reply["payload"]["requestId"], "x");
    let text = reply["payload"]["diagnostic"].as_str().unwrap();
    for heading in [
        "Frogg diagnostics",
        "Daemon process",
        "System",
        "Agents",
        "Memory",
        "Workspaces",
        "Providers",
        "Tools",
        "Daemon log tail",
    ] {
        assert!(text.contains(heading), "{heading} missing: {text}");
    }
}

#[test]
fn every_claimed_type_passes_the_raw_prefilter() {
    for kind in CLAIMED {
        let raw = json!({ "type": "session", "message": { "type": kind, "requestId": "r" } });
        assert!(may_claim(&raw.to_string()), "{kind} never reaches the hub");
    }
}

#[tokio::test]
async fn agent_message_is_framed_as_the_sender() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let c = conn();
    let sender = create(&hub, home.to_str().unwrap()).await;
    let receiver = create(&hub, home.to_str().unwrap()).await;
    let sent = call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s1",
        "agentId": receiver, "text": "hi", "senderAgentId": sender }),
    )
    .await;
    assert_eq!(sent["payload"]["accepted"], true, "{sent}");
    let tl = call(
        &hub,
        &c,
        json!({ "type": "fetch_agent_timeline_request", "requestId": "t1",
        "agentId": receiver }),
    )
    .await;
    let text = tl["payload"]["entries"][0]["item"]["text"]
        .as_str()
        .unwrap();
    assert!(
        text.starts_with(&format!("<cross-session-message from=\"agent:{sender}\"")),
        "{text}"
    );
    assert!(text.contains("from-name=\"T\""), "{text}");
    assert!(text.ends_with("\n\nhi\n</cross-session-message>"), "{text}");

    let empty = call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s2",
        "agentId": receiver, "text": "x", "senderAgentId": "  " }),
    )
    .await;
    assert_eq!(empty["payload"]["accepted"], false);
}

#[tokio::test]
async fn a_prompt_from_an_agent_tool_names_its_sender_and_reopens_an_archived_agent() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let sender = create(&hub, home.to_str().unwrap()).await;
    let receiver = create(&hub, home.to_str().unwrap()).await;
    let archive = || hub.archive(&receiver).unwrap();
    let archived = || !hub.agent_snapshot(&receiver).unwrap()["archivedAt"].is_null();
    let last_text = || {
        let state = hub.state.lock().unwrap();
        let rows = &state.agents[&receiver].timeline.rows;
        let prompt = rows.iter().rev().find(|r| r.item["type"] == "user_message");
        prompt.unwrap().item["text"].as_str().unwrap().to_string()
    };
    // The daemon's own notices leave an archived agent alone.
    archive();
    assert!(hub.send_system(&receiver, "child finished", false).is_err());
    assert!(archived());

    hub.prompt_for_mcp(&receiver, "hi", Some(&sender))
        .await
        .unwrap();
    assert!(!archived());
    let text = last_text();
    let from = format!("<cross-session-message from=\"agent:{sender}\"");
    assert!(text.starts_with(&from), "{text}");
    until_status(&hub, &receiver, "idle").await;

    // Without a calling agent the prompt is sent as it is.
    archive();
    hub.prompt_for_mcp(&receiver, "plain", None).await.unwrap();
    assert_eq!(last_text(), "plain");
    until_status(&hub, &receiver, "idle").await;

    // A client's message reopens it too.
    archive();
    run(&hub, &receiver, json!({ "text": "again" })).await;
    assert!(!archived());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn account_transfer_relocates_the_claude_transcript() {
    let home = temp_home();
    let cwd = home.join("proj");
    std::fs::create_dir_all(&cwd).unwrap();
    let cwd = cwd.to_str().unwrap().to_string();
    let (dir_a, dir_b) = (home.join("acct-a"), home.join("acct-b"));
    std::fs::write(
        home.join("config.json"),
        json!({ "providerAccounts": { "claude": { "enabled": true, "accounts": [
            { "id": "a", "provider": "claude", "name": "A", "configDir": dir_a },
            { "id": "b", "provider": "claude", "name": "B", "configDir": dir_b },
        ]}}})
        .to_string(),
    )
    .unwrap();
    let source = claude_history::project_dir(&dir_a, &cwd).join("sess-1.jsonl");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, "{}\n").unwrap();

    let hub = Hub::load(&home);
    let c = conn();
    let id = create(&hub, &cwd).await;
    hub.mutate_with(&id, false, |agent| {
        agent.record.insert("provider".into(), json!("claude"));
        agent.record.insert(
            "persistence".into(),
            json!({ "provider": "claude", "sessionId": "sess-1" }),
        );
        agent.record["config"]["providerAccountId"] = json!("a");
        Ok(())
    })
    .unwrap();

    let send = |account: Value| {
        json!({ "type": "agent.provider_account.transfer.request",
            "requestId": "t", "agentId": id, "providerAccountId": account })
    };
    let unknown = call(&hub, &c, send(json!("nope"))).await;
    assert_eq!(unknown["payload"]["accepted"], false, "{unknown}");

    let moved = call(&hub, &c, send(json!("b"))).await;
    assert_eq!(moved["payload"]["accepted"], true, "{moved}");
    let dest = claude_history::project_dir(&dir_b, &cwd).join("sess-1.jsonl");
    assert_eq!(std::fs::read_to_string(dest).unwrap(), "{}\n");
    let f = call(
        &hub,
        &c,
        json!({ "type": "fetch_agent_request", "requestId": "f", "agentId": id }),
    )
    .await;
    assert_eq!(f["payload"]["agent"]["providerAccountId"], "b");

    // Back to "a" again after its transcript is gone: refused, account unchanged.
    std::fs::remove_dir_all(&dir_b).unwrap();
    let back = call(&hub, &c, send(json!("a"))).await;
    assert_eq!(back["payload"]["accepted"], false, "{back}");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn an_unknown_agent_is_reported_the_way_clients_expect() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let ask = |kind: &str| json!({ "type": kind, "requestId": "r", "agentId": "gone" });
    let archived = call(&hub, &conn(), ask("archive_agent_request")).await;
    assert_eq!(archived["type"], "rpc_error", "{archived}");
    assert_eq!(archived["payload"]["error"], "Agent not found: gone");
    let deleted = call(&hub, &conn(), ask("delete_agent_request")).await;
    assert_eq!(deleted["type"], "agent_deleted", "{deleted}");
    assert_eq!(deleted["payload"]["agentId"], "gone");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn records_in_the_old_layout_move_and_stay_deleted() {
    let home = temp_home();
    let agents = home.join("agents");
    std::fs::create_dir_all(agents.join("zz-older")).unwrap();
    let record = |title: &str, at: &str| {
        json!({ "id": "a1", "provider": "mock", "cwd": home, "title": title,
            "createdAt": "2026-01-01T00:00:00.000Z", "updatedAt": at })
        .to_string()
    };
    let flat = agents.join("a1.json");
    let older = agents.join("zz-older/a1.json");
    std::fs::write(&flat, record("new", "2026-01-03T00:00:00.000Z")).unwrap();
    std::fs::write(&older, record("old", "2026-01-02T00:00:00.000Z")).unwrap();
    let title = |hub: &Hub| {
        let state = hub.state.lock().unwrap();
        state
            .agents
            .get("a1")
            .map(|a| a.str("title").map(str::to_owned))
    };
    let hub = Hub::load(&home);
    assert_eq!(title(&hub), Some(Some("new".into())));
    let rename = json!({ "type": "update_agent_request", "requestId": "r",
        "agentId": "a1", "name": "renamed" });
    call(&hub, &conn(), rename).await;
    assert!(!flat.exists());
    let hub = Hub::load(&home);
    assert_eq!(title(&hub), Some(Some("renamed".into())));
    hub.delete("a1").unwrap();
    assert!(!older.exists());
    assert_eq!(title(&Hub::load(&home)), None);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn an_account_runs_only_the_models_it_allows() {
    let home = temp_home();
    let cwd = home.to_str().unwrap().to_string();
    let write = |a: Value| {
        std::fs::write(
            home.join("config.json"),
            json!({ "providerAccounts": { "claude": { "enabled": true, "activeAccountId": "a",
            "accounts": [
                { "id": "a", "provider": "claude", "name": "A", "configDir": home.join("a"),
                  "allowedModels": a },
                { "id": "b", "provider": "claude", "name": "B", "configDir": home.join("b"),
                  "allowedModels": [] },
                { "id": "c", "provider": "claude", "name": "C", "configDir": home.join("c") },
            ]}}})
            .to_string(),
        )
        .unwrap();
    };
    write(json!(["opus"]));
    let probe = Arc::new(Probe {
        named: Some("claude"),
        ..Probe::default()
    });
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let c = conn();
    let open = |config: Value| {
        let mut full = json!({ "provider": "claude", "cwd": cwd });
        for (k, v) in config.as_object().unwrap() {
            full[k] = v.clone();
        }
        json!({ "type": "create_agent_request", "requestId": "c", "config": full })
    };
    let error = |reply: &Value| reply["payload"]["error"].as_str().unwrap_or("").to_string();
    let refused = call(&hub, &c, open(json!({ "model": "haiku" }))).await;
    assert!(
        error(&refused).contains("'haiku' is not permitted"),
        "{refused}"
    );
    let refused = call(&hub, &c, open(json!({ "providerAccountId": "b" }))).await;
    assert!(error(&refused).contains("permits no models"), "{refused}");
    let free = open(json!({ "model": "haiku", "providerAccountId": "c" }));
    let free = call(&hub, &c, free).await;
    assert_eq!(free["payload"]["status"], "agent_created", "{free}");

    let made = call(&hub, &c, open(json!({ "model": "opus" }))).await;
    let id = made["payload"]["agentId"].as_str().unwrap().to_string();
    for change in [
        json!({ "type": "set_agent_model_request", "modelId": "haiku" }),
        json!({ "type": "agent.config.apply.request",
            "config": { "modeId": "plan", "modelId": "haiku" } }),
    ] {
        let mut change = change;
        change["requestId"] = json!("m");
        change["agentId"] = json!(id);
        let reply = call(&hub, &c, change).await;
        assert_eq!(reply["payload"]["accepted"], false, "{reply}");
        let state = hub.state.lock().unwrap();
        assert_eq!(state.agents[&id].config_str("model"), Some("opus"));
        assert_ne!(state.agents[&id].config_str("modeId"), Some("plan"));
    }
    // A list that got shorter stops the next turn of a chat that is already there.
    write(json!(["sonnet"]));
    call(
        &hub,
        &c,
        json!({ "type": "send_agent_message_request", "requestId": "s",
            "agentId": id, "text": "hi" }),
    )
    .await;
    until_status(&hub, &id, "error").await;
    assert!(probe.inputs.lock().unwrap().is_empty());
    {
        let state = hub.state.lock().unwrap();
        let error = state.agents[&id].str("lastError").unwrap_or("").to_string();
        assert!(error.contains("'opus' is not permitted"), "{error}");
    }
    // Without a model the provider's default counts ("big").
    hub.mutate_with(&id, false, |agent| {
        agent.record["config"]["model"] = Value::Null;
        Ok(())
    })
    .unwrap();
    for (allowed, status, turns) in [("sonnet", "error", 0), ("big", "idle", 1)] {
        write(json!([allowed]));
        call(
            &hub,
            &c,
            json!({ "type": "send_agent_message_request", "requestId": "s",
                "agentId": id, "text": "hi" }),
        )
        .await;
        until_status(&hub, &id, status).await;
        assert_eq!(probe.inputs.lock().unwrap().len(), turns);
    }
    std::fs::remove_dir_all(home).ok();
}

/// Reads its history from a process that can hang or fail; each turn adds to it.
#[derive(Default)]
pub(crate) struct SlowHistory {
    pub(crate) stored: Arc<Mutex<Vec<Value>>>,
    pub(crate) failing: std::sync::atomic::AtomicBool,
    gate: Arc<tokio::sync::Mutex<()>>,
}

impl Provider for SlowHistory {
    fn id(&self) -> &str {
        "slow"
    }
    fn async_history(&self) -> bool {
        true
    }
    fn load_history(&self, _persistence: Value) -> provider::BoxHistory {
        let failing = self.failing.load(std::sync::atomic::Ordering::SeqCst);
        let (stored, gate) = (self.stored.clone(), self.gate.clone());
        Box::pin(async move {
            let _open = gate.lock().await;
            if failing {
                return Err("timed out".into());
            }
            let items = stored.lock().unwrap().clone();
            Ok(items)
        })
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        let answer = json!({ "type": "assistant_message", "text": "ok" });
        self.stored.lock().unwrap().extend([
            json!({ "type": "user_message", "text": input.prompt }),
            answer.clone(),
        ]);
        Box::pin(async move {
            let item = json!({ "type": "timeline", "item": answer });
            let _ = out.send(ProviderEvent::Stream(item)).await;
            let done = json!({ "type": "turn_completed" });
            let _ = out.send(ProviderEvent::Stream(done)).await;
        })
    }
}

#[tokio::test]
async fn an_output_schema_binds_the_first_turn_only() {
    let home = std::env::temp_dir().join(format!("frogg-schema-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let schema = json!({ "type": "object" });
    let create = json!({ "type": "create_agent_request", "requestId": "c",
        "initialPrompt": "first", "outputSchema": schema,
        "config": { "provider": "probe", "cwd": home.to_str().unwrap(), "title": "T" } });
    let reply = call(&hub, &conn(), create).await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    finished(&hub, &id).await;
    run(&hub, &id, json!({ "text": "second" })).await;
    let inputs = probe.inputs.lock().unwrap();
    let mut turns = inputs.iter().filter(|i| i.agent_id == id);
    assert_eq!(turns.next().unwrap().output_schema, Some(schema));
    assert_eq!(turns.next().unwrap().output_schema, None);
    drop(inputs);
    std::fs::remove_dir_all(home).ok();
}

/// An agent with one finished turn, its provider, and a hub restarted since.
pub(crate) async fn restarted_slow_agent(
    home: &std::path::Path,
    record: Value,
) -> (Arc<SlowHistory>, Arc<Hub>, String) {
    let provider = Arc::new(SlowHistory::default());
    let hub = Hub::load_with(home, vec![provider.clone()]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c", "initialPrompt": "first",
                "config": { "provider": "slow", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    finished(&hub, &id).await;
    let _ = hub.mutate(&id, |agent| {
        agent
            .record
            .extend(record.as_object().cloned().unwrap_or_default());
        Ok(())
    });
    let hub = Hub::load_with(home, vec![provider.clone()]);
    (provider, hub, id)
}

async fn finished(hub: &Arc<Hub>, id: &str) {
    let wait = json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id,
        "timeoutMs": 5000 });
    let done = call(hub, &conn(), wait).await;
    assert_eq!(done["payload"]["status"], "idle", "{done}");
}

/// The timeline a client gets: its epoch and the user messages in it.
async fn shown_prompts(hub: &Arc<Hub>, id: &str) -> (String, Vec<String>) {
    let reply = call(
        hub,
        &conn(),
        json!({ "type": "agent.timeline.list_prompts.request", "requestId": "p", "agentId": id }),
    )
    .await;
    let prompts = reply["payload"]["prompts"].as_array().unwrap();
    (
        reply["payload"]["epoch"].as_str().unwrap().to_owned(),
        prompts
            .iter()
            .map(|p| p["preview"].as_str().unwrap().to_owned())
            .collect(),
    )
}

#[tokio::test]
async fn a_chat_resumed_after_a_restart_keeps_its_earlier_messages() {
    let home = temp_home();
    let flag = json!({ "interruptedTurn": { "at": now(), "reason": "daemon_restart" } });
    let (provider, hub, id) = restarted_slow_agent(&home, flag).await;
    let open = provider.gate.clone().lock_owned().await;
    let resuming = {
        let hub = hub.clone();
        tokio::spawn(async move { hub.resume_interrupted(lifecycle::now_ms()).await })
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    // While the provider is silent, the rest of the daemon answers.
    let list = json!({ "type": "fetch_agents_request", "requestId": "l" });
    let list = tokio::time::timeout(Duration::from_secs(2), call(&hub, &conn(), list)).await;
    assert_eq!(
        list.unwrap()["payload"]["entries"][0]["agent"]["id"],
        json!(id)
    );
    drop(open);
    assert_eq!(resuming.await.unwrap(), [id.clone()]);
    finished(&hub, &id).await;
    let (_, prompts) = shown_prompts(&hub, &id).await;
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert_eq!(prompts[0], "first");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_restart_cuts_a_cold_chat_before_it_goes_on() {
    let home = temp_home();
    let config = json!({ "daemon": { "cleanCut": {
        "providers": { "slow": { "idleThresholdMinutes": 30 } } } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let hour_ago = lifecycle::iso(lifecycle::now_ms() - 60 * 60 * 1000);
    let flag = json!({ "interruptedTurn": { "at": hour_ago, "reason": "daemon_restart" } });
    let (provider, hub, id) = restarted_slow_agent(&home, flag).await;
    let resumed = hub.resume_interrupted(lifecycle::now_ms()).await;
    assert_eq!(resumed, [id.clone()]);
    finished(&hub, &id).await;
    let sent = provider.stored.lock().unwrap().clone();
    let last = sent.iter().rfind(|i| i["type"] == "user_message").unwrap();
    let last = last["text"].as_str().unwrap();
    assert!(last.starts_with("<clean_cut_summary>"), "{last}");
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn forking_or_listing_prompts_loads_an_unopened_chat() {
    let home = temp_home();
    let (provider, hub, id) = restarted_slow_agent(&home, json!({})).await;
    let fork = json!({ "type": "agent.fork_context.request", "requestId": "f", "agentId": id });
    let fork = call(&hub, &conn(), fork).await;
    assert!(fork["payload"]["itemCount"].as_u64().unwrap() > 0, "{fork}");
    let hub = Hub::load_with(&home, vec![provider]);
    assert_eq!(shown_prompts(&hub, &id).await.1, ["first"]);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_history_that_could_not_be_read_is_read_again() {
    let home = temp_home();
    let (provider, hub, id) = restarted_slow_agent(&home, json!({})).await;
    let failing = |on| {
        provider
            .failing
            .store(on, std::sync::atomic::Ordering::SeqCst)
    };
    failing(true);
    assert!(shown_prompts(&hub, &id).await.1.is_empty());
    // A prompt still goes out, before the older messages are known.
    let send = json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
        "text": "second" });
    call(&hub, &conn(), send).await;
    finished(&hub, &id).await;
    let (epoch, prompts) = shown_prompts(&hub, &id).await;
    assert_eq!(prompts, ["second"]);
    failing(false);
    let (reloaded, prompts) = shown_prompts(&hub, &id).await;
    assert_eq!(prompts, ["first", "second"]);
    assert_ne!(reloaded, epoch);
    // Once read, it stays.
    failing(true);
    assert_eq!(shown_prompts(&hub, &id).await, (reloaded, prompts));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_clean_cut_survives_a_restart() {
    let home = temp_home();
    let (provider, hub, id) = restarted_slow_agent(&home, json!({})).await;
    let cut = json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": id });
    let reply = call(&hub, &conn(), cut).await;
    assert_eq!(reply["payload"]["accepted"], true, "{reply}");
    let sent = json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
        "text": "after restart" });
    // Whether or not the new, empty session can be read.
    for failing in [false, true] {
        provider.stored.lock().unwrap().clear();
        provider
            .failing
            .store(failing, std::sync::atomic::Ordering::SeqCst);
        let hub = Hub::load_with(&home, vec![provider.clone()]);
        // Another save does not lose it either.
        let _ = hub.mutate(&id, |_| Ok(()));
        shown_prompts(&hub, &id).await;
        let shown: Vec<bool> = {
            let state = hub.state.lock().unwrap();
            let rows = state.agents[&id].timeline.rows.iter();
            rows.map(|r| r.item.get("cleanCut").is_some()).collect()
        };
        assert_eq!(shown, vec![true; usize::from(!failing)]);
        let record = hub.state.lock().unwrap().agents[&id].record.clone();
        call(&hub, &conn(), sent.clone()).await;
        finished(&hub, &id).await;
        let prompt = provider.stored.lock().unwrap()[0]["text"].clone();
        let prompt = prompt.as_str().unwrap().to_string();
        assert!(prompt.starts_with("<clean_cut_summary>"), "{prompt}");
        assert!(prompt.ends_with("after restart"), "{prompt}");
        // Only the first prompt carries it, also after another restart.
        let again = Hub::load_with(&home, vec![provider.clone()]);
        call(&again, &conn(), sent.clone()).await;
        finished(&again, &id).await;
        let stored = provider.stored.lock().unwrap().clone();
        assert_eq!(stored[stored.len() - 2]["text"], "after restart");
        // As before the prompt, for the next round.
        again.mutate(&id, |a| Ok(a.record = record)).unwrap();
    }
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_command_after_a_clean_cut_goes_out_as_typed_and_the_summary_waits() {
    let home = temp_home();
    let (provider, hub, id) = restarted_slow_agent(&home, json!({})).await;
    let cut = json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": id });
    let reply = call(&hub, &conn(), cut).await;
    assert_eq!(reply["payload"]["accepted"], true, "{reply}");
    let record = hub.state.lock().unwrap().agents[&id].record.clone();
    for (command, carried) in [("/compact", true), ("/clear", false)] {
        provider.stored.lock().unwrap().clear();
        let hub = Hub::load_with(&home, vec![provider.clone()]);
        hub.mutate(&id, |a| Ok(a.record = record.clone())).unwrap();
        // The new session's history need not show the command after a restart.
        for (text, whole) in [(command, true), ("go on", !carried), ("more", true)] {
            let hub = Hub::load_with(&home, vec![provider.clone()]);
            provider.stored.lock().unwrap().clear();
            let send = json!({ "type": "send_agent_message_request", "requestId": "s",
                "agentId": id, "text": text });
            call(&hub, &conn(), send).await;
            finished(&hub, &id).await;
            let stored = provider.stored.lock().unwrap().clone();
            let sent = stored.iter().find(|i| i["type"] == "user_message").unwrap();
            let sent = sent["text"].as_str().unwrap();
            assert_eq!(sent == text, whole, "{command}: {sent}");
            assert!(sent.ends_with(text), "{command}: {sent}");
        }
    }
    std::fs::remove_dir_all(home).ok();
}

#[test]
fn a_path_is_not_a_slash_command() {
    for text in [
        "/clear",
        " /code-review high",
        "/plugin:skill",
        "/apps/web:deploy x",
    ] {
        assert!(is_slash_command(text), "{text}");
    }
    for text in ["/etc/hosts is wrong", "/", "/ x", "run /clear", ""] {
        assert!(!is_slash_command(text), "{text}");
    }
}

#[tokio::test]
async fn a_chat_starts_in_its_providers_default_mode_and_leaves_it_on_a_move() {
    let home = temp_home();
    let fakes = ["claude", "codex"].map(|id| {
        let fake: Arc<dyn Provider> = Arc::new(mock::MockProvider::new(id));
        fake
    });
    let hub = Hub::load_with(&home, fakes.to_vec());
    let start = |config: Value| {
        let hub = hub.clone();
        async move {
            let create = json!({ "type": "create_agent_request", "requestId": "c",
                "initialPrompt": "Respond with exactly: ONE", "config": config });
            let reply = call(&hub, &conn(), create).await;
            let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
            finished(&hub, &id).await;
            (id, reply["payload"]["agent"]["currentModeId"].clone())
        }
    };
    let cwd = home.to_str().unwrap();
    assert_eq!(
        start(json!({ "provider": "claude", "cwd": cwd })).await.1,
        "auto"
    );
    let (id, mode) = start(
        json!({ "provider": "claude", "cwd": cwd, "modeId": "always-ask",
        "thinkingOptionId": "high", "featureValues": { "fast_mode": true },
        "providerOptions": { "a": 1 } }),
    )
    .await;
    assert_eq!(mode, "always-ask");
    let cut = |extra: Value| {
        let mut cut = json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": id });
        cut.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let (hub, id) = (hub.clone(), id.clone());
        async move {
            let reply = call(&hub, &conn(), cut).await;
            assert_eq!(reply["payload"]["accepted"], true, "{reply}");
            hub.state.lock().unwrap().agents[&id].record["config"].clone()
        }
    };
    // On the same provider the settings stay.
    let config = cut(json!({ "model": "m" })).await;
    assert_eq!(config["modeId"], "always-ask");
    assert_eq!(config["thinkingOptionId"], "high");
    let config = cut(json!({ "provider": "codex" })).await;
    assert_eq!(config["modeId"], "auto-review");
    for key in ["thinkingOptionId", "featureValues", "providerOptions"] {
        assert!(config.get(key).is_none(), "{key}: {config}");
    }
    let config = cut(json!({ "provider": "mock", "thinkingOptionId": "low" })).await;
    assert_eq!(config["thinkingOptionId"], "low");
    assert!(config.get("modeId").is_none());
    std::fs::remove_dir_all(home).ok();
}

/// A provider whose rewinds move the conversation: to a fork, or to nothing at "first".
#[derive(Default)]
struct Rewinder {
    /// Messages after a rewind, 1 when unset.
    rows: usize,
    opened_with: Mutex<Option<TurnInput>>,
    moved: Mutex<Option<String>>,
}

impl Provider for Rewinder {
    fn id(&self) -> &str {
        "probe"
    }
    fn assigns_session_id(&self) -> bool {
        true
    }
    fn async_history(&self) -> bool {
        true
    }
    fn load_history(&self, persistence: Value) -> provider::BoxHistory {
        let text = persistence["sessionId"].clone();
        let rows = self.rows.max(1);
        Box::pin(async move {
            Ok(vec![
                json!({ "type": "assistant_message", "text": text });
                rows
            ])
        })
    }
    fn rewind(
        &self,
        _session_id: &str,
        message_id: &str,
        _mode: &str,
        agent: &TurnInput,
    ) -> provider::BoxResult {
        *self.opened_with.lock().unwrap() = Some(agent.clone());
        let next = if message_id == "first" { "" } else { "fork" };
        *self.moved.lock().unwrap() = Some(next.into());
        Box::pin(async { Ok(()) })
    }
    fn session_after_rewind(&self, _session_id: &str) -> Option<String> {
        self.moved.lock().unwrap().take()
    }
    fn run_turn(
        &self,
        _input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        Box::pin(async move {
            for event in [
                json!({ "type": "thread_started", "provider": "probe", "sessionId": "s1" }),
                json!({ "type": "turn_completed", "provider": "probe" }),
            ] {
                let _ = out.send(ProviderEvent::Stream(event)).await;
            }
        })
    }
}

#[tokio::test]
async fn a_session_keeps_its_account_when_the_active_one_changes() {
    let home = temp_home();
    let active = |id: Value| {
        let account = |id: &str| {
            json!({ "id": id, "name": id, "provider": "codex",
            "configDir": home.join(id), "createdAt": "2026-01-01T00:00:00.000Z" })
        };
        let config = json!({ "providerAccounts": { "codex": { "enabled": true,
            "accounts": [account("work"), account("home")], "activeAccountId": id } } });
        crate::daemon_config::save_config(&home, &config).unwrap();
    };
    active(json!("work"));
    let probe = Arc::new(Probe {
        named: Some("codex"),
        ..Probe::default()
    });
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let cwd = home.to_str().unwrap();
    let new = |account: Option<Value>| {
        let mut config = json!({ "provider": "codex", "cwd": cwd });
        if let Some(account) = account {
            config["providerAccountId"] = account;
        }
        probe_agent(&hub, cwd, json!({ "config": config }))
    };
    let stored = |id: &str| {
        hub.state.lock().unwrap().agents[id].record["config"]
            .get("providerAccountId")
            .cloned()
    };
    let pinned = new(None).await;
    let named = new(Some(json!("home"))).await;
    let primary = new(Some(Value::Null)).await;
    // From before accounts were pinned: keeps the one active at its next turn.
    let older = new(None).await;
    hub.state
        .lock()
        .unwrap()
        .agents
        .get_mut(&older)
        .unwrap()
        .record["config"]
        .as_object_mut()
        .unwrap()
        .remove("providerAccountId");
    active(json!("home"));
    for (id, account) in [
        (&pinned, json!("work")),
        (&named, json!("home")),
        (&primary, Value::Null),
        (&older, json!("home")),
    ] {
        run(&hub, id, json!({ "text": "hello" })).await;
        let launched = probe.inputs.lock().unwrap().last().unwrap().clone();
        assert_eq!(json!(launched.provider_account_id.unwrap()), account);
        assert_eq!(stored(id), Some(account));
    }
    // No active account: the primary folder, for good.
    active(Value::Null);
    assert_eq!(stored(&new(None).await), Some(Value::Null));
    // Unreadable settings do not decide it.
    std::fs::write(home.join("config.json"), "{ broken").unwrap();
    assert_eq!(stored(&new(None).await), None);
    std::fs::remove_dir_all(home).ok();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_question_codex_takes_back_leaves_the_chat() {
    let home = temp_home();
    let (provider, log) = codex::tests::logged("codex", &[]);
    let hub = Hub::load_with(&home, vec![Arc::new(provider)]);
    let cwd = home.to_str().unwrap();
    // Codex says so, or just ends the turn.
    for prompt in ["withdraw", "moves-on"] {
        let config = json!({ "provider": "codex", "cwd": cwd });
        let id = probe_agent(&hub, cwd, json!({ "config": config })).await;
        let mut events = hub.subscribe();
        let state = || {
            let state = hub.state.lock().unwrap();
            let agent = &state.agents[&id];
            (agent.permissions.len(), agent.status)
        };
        let sent = json!({ "type": "send_agent_message_request", "requestId": "s",
            "agentId": id, "text": prompt });
        call(&hub, &conn(), sent).await;
        let reached = |wanted: (usize, &'static str)| {
            let state = &state;
            async move {
                for _ in 0..200 {
                    if state() == wanted {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                panic!("{prompt}: {:?} instead of {wanted:?}", state());
            }
        };
        reached((1, "running")).await;
        if prompt == "withdraw" {
            // The card goes while the turn runs on.
            reached((0, "running")).await;
        }
        reached((0, "idle")).await;
        let mut resolved = false;
        while let Ok(event) = events.try_recv() {
            resolved |= event.frame.contains("\"agent_permission_resolved\"");
        }
        assert!(resolved, "{prompt}");
    }
    std::fs::remove_file(log).ok();
    std::fs::remove_dir_all(home).ok();
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_turn_codex_starts_by_itself_shows_in_the_chat() {
    let home = temp_home();
    let (provider, log) = codex::tests::logged("codex", &[]);
    let hub = Hub::load_with(&home, vec![Arc::new(provider)]);
    let cwd = home.to_str().unwrap();
    let config = json!({ "provider": "codex", "cwd": cwd });
    let id = probe_agent(&hub, cwd, json!({ "config": config })).await;
    let text = || {
        let state = hub.state.lock().unwrap();
        let agent = &state.agents[&id];
        let rows = agent.timeline.rows.iter();
        let texts = rows.filter(|r| r.item["type"] == "assistant_message");
        let text: String = texts.map(|r| r.item["text"].as_str().unwrap()).collect();
        (text, agent.status)
    };
    run(&hub, &id, json!({ "text": "then-auto" })).await;
    for _ in 0..500 {
        if text() == ("Hello!by itself".to_string(), "idle") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(text(), ("Hello!by itself".to_string(), "idle"));
    // Sent while Codex works by itself: both end.
    run(&hub, &id, json!({ "text": "then-hang" })).await;
    for _ in 0..500 {
        if text().1 == "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    run(
        &hub,
        &id,
        json!({ "text": "hello", "activeTurnBehavior": "interrupt" }),
    )
    .await;
    assert!(text().0.ends_with("Hello!"), "{:?}", text());
    std::fs::remove_file(log).ok();
    std::fs::remove_dir_all(home).ok();
}

/// A daemon with one agent whose rewinds leave `rows` messages.
pub(crate) async fn hub_with_long_rewinds(
    home: &std::path::Path,
    rows: usize,
) -> (Arc<Hub>, String) {
    let rewinder = Rewinder {
        rows,
        ..Rewinder::default()
    };
    let hub = Hub::load_with(home, vec![Arc::new(rewinder)]);
    let id = probe_agent(&hub, home.to_str().unwrap(), json!({})).await;
    run(&hub, &id, json!({ "text": "hello" })).await;
    (hub, id)
}

#[tokio::test]
async fn a_rewind_shows_and_stores_the_conversation_it_moved_to() {
    let home = temp_home();
    let rewinder = Arc::new(Rewinder::default());
    let hub = Hub::load_with(&home, vec![rewinder.clone()]);
    let cwd = home.to_str().unwrap();
    let config = json!({ "provider": "probe", "cwd": cwd, "providerOptions": { "x": 1 } });
    let id = probe_agent(&hub, cwd, json!({ "config": config })).await;
    run(&hub, &id, json!({ "text": "hello" })).await;
    let c = conn();
    for (target, session, rows) in [("second", json!("fork"), 1), ("first", Value::Null, 0)] {
        let reply = call(
            &hub,
            &c,
            json!({ "type": "agent.rewind.request", "requestId": "r",
            "agentId": id, "messageId": target, "mode": "conversation" }),
        )
        .await;
        assert_eq!(reply["payload"]["ok"], true, "{reply}");
        let state = hub.state.lock().unwrap();
        let agent = &state.agents[&id];
        assert_eq!(agent.record["persistence"]["sessionId"], session);
        assert_eq!(agent.timeline.rows.len(), rows);
    }
    // The session can be opened from what the rewind is given.
    let input = rewinder.opened_with.lock().unwrap().take().unwrap();
    assert_eq!(input.persistence.unwrap()["sessionId"], "fork");
    assert_eq!(input.provider_options, Some(json!({ "x": 1 })));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_provider_config_change_applies_without_a_restart_and_keeps_live_sessions() {
    let home = std::env::temp_dir().join(format!("frogg-sync-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&home).unwrap();
    let write = |providers: Value| {
        let config = json!({ "agents": { "providers": providers } });
        crate::daemon_config::save_config(&home, &config).unwrap();
    };
    let acp = |command: &str| json!({ "extends": "acp", "label": "Mine", "command": [command] });
    write(json!({}));
    let hub = Hub::load(&home);
    let same = |a: &Arc<dyn Provider>, b: &Arc<dyn Provider>| Arc::ptr_eq(a, b);
    assert!(!hub.sync_providers(), "nothing changed");
    assert!(hub.provider("mine").is_none() && hub.provider("omp").is_none());
    let pi = hub.provider("pi").unwrap();

    write(json!({ "mine": acp("sh"), "omp": { "enabled": true } }));
    let mut events = hub.subscribe();
    hub.apply_provider_config();
    assert!(hub.provider("mine").unwrap().available());
    assert!(hub.provider("omp").is_some());
    assert!(
        same(&pi, &hub.provider("pi").unwrap()),
        "an unchanged one stays"
    );
    let pushed = events.recv().await.unwrap();
    assert!(matches!(pushed.kind, EventKind::Providers { .. }));
    assert!(
        pushed.frame.contains("providers_snapshot_update") && pushed.frame.contains("\"mine\"")
    );

    // One agent has a live session with it, the other has none.
    let first = hub.provider("mine").unwrap();
    for (id, live) in [("live", true), ("idle", false)] {
        let record = json!({ "id": id, "provider": "mine", "cwd": "/tmp" });
        let mut agent = Agent::fresh(record.as_object().unwrap().clone());
        agent.process_live = live;
        hub.state.lock().unwrap().agents.insert(id.into(), agent);
    }
    let serves = |id: &str| hub.provider_of(&hub.state.lock().unwrap().agents[id]);
    write(json!({ "mine": acp("no-such-command-here") }));
    assert!(hub.sync_providers());
    assert!(hub.provider("omp").is_none());
    let second = hub.provider("mine").unwrap();
    assert!(!same(&first, &second) && !second.available());
    assert!(same(&first, &serves("live").unwrap()));
    assert!(same(&second, &serves("idle").unwrap()));

    // Removed altogether: the live session goes on, and a damaged file changes nothing.
    write(json!({}));
    assert!(hub.sync_providers());
    assert!(hub.provider("mine").is_none() && serves("idle").is_none());
    std::fs::write(home.join("config.json"), "{,").unwrap();
    assert!(!hub.sync_providers());
    assert!(same(&first, &serves("live").unwrap()));
    // Once its session is closed it is bound to what is configured.
    hub.unload_idle(Some(&["live".into()]), None, 0);
    assert!(serves("live").is_none());
    std::fs::remove_dir_all(&home).ok();
}

#[cfg(unix)]
#[tokio::test]
async fn an_acp_agent_is_ready_with_its_modes_without_a_project_folder() {
    let home = temp_home();
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/fake-acp-agent.py"
    );
    let config = json!({ "agents": { "providers": { "mine": { "extends": "acp",
        "label": "Mine", "command": ["python3", "-I", script] } } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let hub = Hub::load(&home);
    let entry = hub.provider_snapshot("", Some("mine")).await.remove(0);
    assert_eq!(entry["status"], "ready", "{entry}");
    assert!(!entry["modes"].as_array().unwrap().is_empty(), "{entry}");
    assert_eq!(entry.get("defaultModeId"), Some(&Value::Null));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn archiving_an_agent_releases_its_todo_claims() {
    let home = temp_home();
    let repo = home.join("repo");
    std::fs::create_dir_all(home.join("projects")).unwrap();
    std::fs::create_dir_all(&repo).unwrap();
    let ts = "2026-01-01T00:00:00.000Z";
    std::fs::write(
        home.join("projects/projects.json"),
        json!([{ "projectId": "p1", "rootPath": repo, "kind": "git", "displayName": "repo",
                 "createdAt": ts, "updatedAt": ts, "archivedAt": null }])
        .to_string(),
    )
    .unwrap();
    let hub = Hub::load(&home);
    let agent = create(&hub, repo.to_str().unwrap()).await;
    let store = crate::mcp::tools::todo_store(&hub);
    let ask = |kind: &str, more: Value| {
        let mut request = json!({ "type": format!("project.todo.{kind}.request"),
            "requestId": "r", "projectId": "p1" });
        for (k, v) in more.as_object().unwrap() {
            request[k] = v.clone();
        }
        crate::mcp::todo::session(&store, &request).1
    };
    let todo = ask("create", json!({ "title": "Port it" }))["item"]["id"].clone();
    let caller = crate::mcp::todo::TodoCaller {
        project_id: "p1".into(),
        agent_id: agent.clone(),
        session_id: None,
        workspace_id: "w1".into(),
        branch: None,
    };
    let claim = json!({ "todoId": todo }).as_object().unwrap().clone();
    crate::mcp::todo::call(&store, "todo_claim", &claim, Ok(caller)).await;
    let item = ask("get", json!({ "todoId": todo }))["item"].clone();
    assert_eq!(item["status"], "claimed");
    assert_eq!(item["claims"][0]["stale"], false);

    hub.archive(&agent).unwrap();
    assert!(!hub.agent_running(&agent));
    let mut item = Value::Null;
    for _ in 0..100 {
        item = ask("get", json!({ "todoId": todo }))["item"].clone();
        if item["status"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(item["status"], "ready", "{item}");
    assert_eq!(item["claims"], json!([]));
    assert_eq!(
        item["progress"][0]["note"],
        "Claim released: agent archived"
    );
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn session_lists_page_with_a_cursor() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let mut all = Vec::new();
    for n in 0..5 {
        let id = create(&hub, home.to_str().unwrap()).await;
        let mut state = hub.state.lock().unwrap();
        let record = &mut state.agents.get_mut(&id).unwrap().record;
        record.insert("title".into(), json!(format!("Chat {}", 4 - n)));
        // Two share a time: the id decides.
        let at = format!("2026-01-0{}T00:00:00.000Z", 1 + n / 2);
        record.insert("updatedAt".into(), json!(at));
        all.push(id);
    }
    let ask = |kind: &str, more: Value| {
        let mut request = json!({ "type": kind, "requestId": "l" });
        for (k, v) in more.as_object().unwrap() {
            request[k] = v.clone();
        }
        let hub = hub.clone();
        async move { call(&hub, &conn(), request).await }
    };
    let ids = |reply: &Value| -> Vec<String> {
        let entries = reply["payload"]["entries"].as_array().unwrap().iter();
        entries
            .map(|e| e["agent"]["id"].as_str().unwrap().to_string())
            .collect()
    };
    for kind in ["fetch_agents_request", "fetch_agent_history_request"] {
        let whole = ids(&ask(kind, json!({})).await);
        assert_eq!(whole.len(), 5);
        assert_eq!(whole[0], all[4]);
        let (mut walked, mut cursor) = (Vec::new(), Value::Null);
        for _ in 0..3 {
            let mut page = json!({ "limit": 2 });
            if !cursor.is_null() {
                page["cursor"] = cursor.clone();
            }
            let reply = ask(kind, json!({ "page": page })).await;
            walked.extend(ids(&reply));
            assert_eq!(reply["payload"]["pageInfo"]["prevCursor"], cursor);
            cursor = reply["payload"]["pageInfo"]["nextCursor"].clone();
        }
        assert_eq!(walked, whole);
        assert_eq!(cursor, Value::Null, "the last page names no next one");
    }

    let sort = json!([{ "key": "title", "direction": "asc" }]);
    let kind = "fetch_agents_request";
    let first = ask(kind, json!({ "sort": sort, "page": { "limit": 1 } })).await;
    assert_eq!(ids(&first), [all[4].clone()]);
    let cursor = first["payload"]["pageInfo"]["nextCursor"].clone();
    for (cursor, search) in [
        (json!("!!"), None),
        (cursor.clone(), None),
        (cursor, Some("x")),
    ] {
        let mut more = json!({ "page": { "limit": 1, "cursor": cursor } });
        if let Some(search) = search {
            more["search"] = json!(search);
        }
        let refused = ask("fetch_agent_history_request", more).await;
        assert_eq!(refused["type"], "rpc_error", "{refused}");
        assert_eq!(refused["payload"]["code"], "invalid_cursor");
    }

    let synced = ask(kind, json!({ "sync": {}, "page": { "limit": 2 } })).await;
    assert_eq!(ids(&synced).len(), 5);

    // One in a project of its own, another that thinks harder.
    {
        let mut state = hub.state.lock().unwrap();
        let other = state.agents.get_mut(&all[1]).unwrap();
        other.record.remove("workspaceId");
        other.record.insert("cwd".into(), json!("/elsewhere/tool"));
        other.record.insert("title".into(), json!("Alpha beta 3"));
        let config = &mut state.agents.get_mut(&all[2]).unwrap().record["config"];
        config["thinkingOptionId"] = json!("high");
    }
    let filtered = |filter: Value| json!({ "filter": filter });
    for kind in ["fetch_agents_request", "fetch_agent_history_request"] {
        let only = filtered(json!({ "projectKeys": ["/elsewhere/tool"] }));
        assert_eq!(ids(&ask(kind, only).await), [all[1].clone()]);
        let only = filtered(json!({ "thinkingOptionId": "high" }));
        assert_eq!(ids(&ask(kind, only).await), [all[2].clone()]);
        let rest = filtered(json!({ "thinkingOptionId": null, "statuses": [] }));
        assert_eq!(ids(&ask(kind, rest).await).len(), 4);
    }
    for query in ["3 alpha", "beta tool", "aplha"] {
        let found = ask("fetch_agent_history_request", json!({ "search": query })).await;
        assert_eq!(ids(&found), [all[1].clone()], "{query}");
        assert!(found["payload"]["entries"][0]["searchScore"].is_number());
    }

    // `scope: "active"` leaves out what sits in an archived workspace.
    let layout = store::Layout::new(&home);
    std::fs::create_dir_all(layout.workspaces_file().parent().unwrap()).unwrap();
    let project = json!([{ "projectId": "p", "rootPath": "/r", "kind": "non_git",
        "displayName": "r", "createdAt": "c", "updatedAt": "u", "archivedAt": null }]);
    std::fs::write(layout.projects_file(), project.to_string()).unwrap();
    let workspace = |id: &str, archived: Value| {
        json!({ "workspaceId": id, "projectId": "p", "cwd": "/r", "kind": "directory",
            "displayName": "r", "createdAt": "c", "updatedAt": "u", "archivedAt": archived })
    };
    let workspaces = json!([
        workspace("open", Value::Null),
        workspace("gone", json!("u"))
    ]);
    std::fs::write(layout.workspaces_file(), workspaces.to_string()).unwrap();
    for (n, id) in [(3, "open"), (4, "gone")] {
        let mut state = hub.state.lock().unwrap();
        let record = &mut state.agents.get_mut(&all[n]).unwrap().record;
        record.insert("workspaceId".into(), json!(id));
    }
    assert!(ids(&ask(kind, json!({})).await).contains(&all[4]));
    let active = ids(&ask(kind, json!({ "scope": "active" })).await);
    assert!(active.contains(&all[3]) && !active.contains(&all[4]));

    let found = json!({ "search": "chat", "page": { "limit": 2 } });
    let found = ask("fetch_agent_history_request", found).await;
    assert_eq!(found["payload"]["searchTruncated"], true);
    assert_eq!(found["payload"]["pageInfo"]["hasMore"], false);
    std::fs::remove_dir_all(home).ok();
}

/// Turns that fail, ask twice, or run until they are stopped.
#[derive(Default)]
struct Trouble {
    sink: Mutex<Option<mpsc::UnboundedSender<provider::Background>>>,
}

impl Provider for Trouble {
    fn id(&self) -> &str {
        "trouble"
    }
    fn watch_background(&self, sink: mpsc::UnboundedSender<provider::Background>) {
        *self.sink.lock().unwrap() = Some(sink);
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        mut cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        Box::pin(async move {
            if input.prompt == "ask" {
                let mut replies = Vec::new();
                for id in ["p1", "p2"] {
                    let (reply, answer) = oneshot::channel();
                    let request = json!({ "id": id, "name": "Bash", "kind": "tool" });
                    replies.push(answer);
                    let asked = ProviderEvent::Permission { request, reply };
                    out.send(asked).await.ok().unwrap();
                }
                let _ = cancel.wait_for(|c| *c).await;
                // It ends as if nothing had stopped it.
                let done = json!({ "type": "turn_completed" });
                let _ = out.send(ProviderEvent::Stream(done)).await;
                return;
            }
            let failed = json!({ "type": "turn_failed", "error": "boom", "code": "3" });
            let _ = out.send(ProviderEvent::Stream(failed)).await;
        })
    }
}

fn last_texts(hub: &Arc<Hub>, id: &str) -> Vec<String> {
    let state = hub.state.lock().unwrap();
    let rows = state.agents[id].timeline.rows.iter();
    rows.filter(|r| r.item["type"] == "assistant_message")
        .map(|r| r.item["text"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn a_failure_stays_in_the_chat_and_is_the_answer_to_a_wait() {
    let home = temp_home();
    let provider = Arc::new(Trouble::default());
    let hub = Hub::load_with(&home, vec![provider.clone()]);
    let id = idle_agent(&hub, "trouble", home.to_str().unwrap()).await;
    let send = json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
        "text": "go" });
    let wait = json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id,
        "timeoutMs": 5000 });
    call(&hub, &conn(), send).await;
    let done = call(&hub, &conn(), wait).await;
    assert_eq!(done["payload"]["status"], "error");
    assert_eq!(done["payload"]["error"], "boom");
    assert_eq!(done["payload"]["lastMessage"], Value::Null);
    assert_eq!(last_texts(&hub, &id), ["[System Error] boom\n\ncode: 3"]);

    // A CLI that already answered with the error does not get it twice.
    {
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        let said = json!({ "type": "assistant_message", "text": "No such model.\n" });
        hub.append_row(agent, &id, said, None);
        let failed = json!({ "type": "turn_failed", "error": "No such model.", "code": "404" });
        hub.append_error(agent, &id, "", &failed);
    }
    let texts = last_texts(&hub, &id);
    assert_eq!(texts[1..], ["No such model.\n"]);

    // The session dies between turns.
    hub.state
        .lock()
        .unwrap()
        .agents
        .get_mut(&id)
        .unwrap()
        .status = "idle";
    let event = json!({ "type": "turn_failed", "error": "Claude stopped unexpectedly" });
    let died = |agent_id: &str| provider::Background::Event {
        agent_id: agent_id.into(),
        event: event.clone(),
    };
    let sink = provider.sink.lock().unwrap().clone().unwrap();
    sink.send(died(&id)).ok().unwrap();
    until_status(&hub, &id, "error").await;
    let texts = last_texts(&hub, &id);
    assert_eq!(texts[2], "[System Error] Claude stopped unexpectedly");
    let state = hub.state.lock().unwrap();
    let record = &state.agents[&id].record;
    assert_eq!(record["lastError"], "Claude stopped unexpectedly");
    assert_eq!(record["attentionReason"], "error");
    drop(state);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn an_archived_chat_asks_for_nothing_and_several_questions_notify_once() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(Trouble::default())]);
    let mut attention = hub.attention.subscribe();
    let id = idle_agent(&hub, "trouble", home.to_str().unwrap()).await;
    let send = json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
        "text": "ask" });
    call(&hub, &conn(), send).await;
    for _ in 0..500 {
        if hub.state.lock().unwrap().agents[&id].permissions.len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(attention.try_recv().unwrap().reason, "permission");
    assert!(attention.try_recv().is_err());

    hub.archive(&id).unwrap();
    let marked = || {
        let state = hub.state.lock().unwrap();
        let agent = &state.agents[&id];
        let marked = agent.record["requiresAttention"] == true
            || !agent.record["attentionReason"].is_null()
            || !agent.record["attentionTimestamp"].is_null();
        marked || !agent.permissions.is_empty()
    };
    assert!(!marked());
    until_status(&hub, &id, "idle").await;
    assert!(!marked());
    assert!(attention.try_recv().is_err());
    std::fs::remove_dir_all(home).ok();
}

/// Records what is archived in its own store, and refuses to unarchive while `broken`.
#[derive(Default)]
struct Archivist {
    calls: Arc<Mutex<Vec<String>>>,
    broken: std::sync::atomic::AtomicBool,
}

impl Provider for Archivist {
    fn id(&self) -> &str {
        "keeper"
    }
    fn modes(&self) -> Value {
        json!([{ "id": "ask" }, { "id": "auto" }])
    }
    fn close(&self, _agent_id: &str) -> provider::BoxResult {
        self.calls.lock().unwrap().push("close".into());
        Box::pin(async { Ok(()) })
    }
    fn archive_native(&self, handle: Value, archived: bool) -> Option<provider::BoxResult> {
        let call = format!("{} {archived}", handle["sessionId"].as_str().unwrap());
        self.calls.lock().unwrap().push(call);
        let broken = !archived && self.broken.load(std::sync::atomic::Ordering::SeqCst);
        Some(Box::pin(async move {
            broken.then(|| Err("no store".into())).unwrap_or(Ok(()))
        }))
    }
    fn run_turn(
        &self,
        _input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        self.calls.lock().unwrap().push("turn".into());
        Box::pin(async move {
            let done = json!({ "type": "turn_completed" });
            let _ = out.send(ProviderEvent::Stream(done)).await;
        })
    }
}

#[tokio::test]
async fn an_archive_reaches_the_providers_own_store() {
    let home = temp_home();
    let keeper = Arc::new(Archivist::default());
    let hub = Hub::load_with(&home, vec![keeper.clone()]);
    let cwd = home.to_str().unwrap();
    let handle = json!({ "provider": "keeper", "sessionId": "s1", "nativeHandle": "s1",
        "metadata": { "cwd": cwd } });
    let resume = |overrides: Value| {
        json!({ "type": "resume_agent_request", "requestId": "r", "handle": handle,
            "overrides": overrides })
    };
    let resumed = call(&hub, &conn(), resume(json!({}))).await;
    let id = resumed["payload"]["agentId"].as_str().unwrap().to_string();
    let until = |wanted: &'static [&'static str]| {
        let calls = keeper.calls.clone();
        async move {
            for _ in 0..500 {
                if *calls.lock().unwrap() == wanted {
                    return calls.lock().unwrap().clear();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("{wanted:?}, got {:?}", calls.lock().unwrap());
        }
    };
    let archived = || hub.state.lock().unwrap().agents[&id].is_archived();
    hub.archive(&id).unwrap();
    until(&["close", "s1 true"]).await;

    // The same conversation again is the same chat, unarchived.
    let again = call(&hub, &conn(), resume(json!({ "modeId": "ask" }))).await;
    assert_eq!(again["payload"]["status"], "agent_resumed", "{again}");
    assert_eq!(again["payload"]["agentId"], id.as_str());
    assert_eq!(again["payload"]["agent"]["currentModeId"], "ask");
    assert!(!archived());
    until(&["s1 false"]).await;

    // Unarchived by a prompt: before its turn.
    hub.archive(&id).unwrap();
    until(&["close", "s1 true"]).await;
    let send = json!({ "type": "send_agent_message_request", "requestId": "s", "agentId": id,
        "text": "go" });
    call(&hub, &conn(), send).await;
    until(&["s1 false", "turn"]).await;
    until_status(&hub, &id, "idle").await;

    // A failure is reported, and the chat stays archived.
    hub.archive(&id).unwrap();
    until(&["close", "s1 true"]).await;
    let broken = std::sync::atomic::Ordering::SeqCst;
    keeper.broken.store(true, broken);
    let refresh = json!({ "type": "refresh_agent_request", "requestId": "f", "agentId": id });
    let refused = call(&hub, &conn(), refresh).await;
    let error = refused["payload"]["error"].as_str().unwrap();
    assert!(error.contains("no store"), "{refused}");
    assert!(archived());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_new_chat_refuses_a_mode_that_does_not_exist() {
    let home = temp_home();
    let hub = Hub::load_with(&home, vec![Arc::new(Archivist::default())]);
    let create = |mode: &str| {
        json!({ "type": "create_agent_request", "requestId": "c", "config": {
            "provider": "keeper", "cwd": home.to_str().unwrap(), "modeId": mode, "model": "own" } })
    };
    let refused = call(&hub, &conn(), create("nonsense")).await;
    assert_eq!(
        refused["payload"]["error"],
        "Invalid mode 'nonsense' for provider 'keeper'. Available modes: ask, auto"
    );
    let made = call(&hub, &conn(), create("auto")).await;
    assert_eq!(made["payload"]["status"], "agent_created");
    std::fs::remove_dir_all(home).ok();
}

/// Has the features "a" and "b"; what reached a live session is kept.
#[derive(Default)]
struct Picky(Arc<Mutex<Vec<Value>>>);

impl Provider for Picky {
    fn id(&self) -> &str {
        "picky"
    }
    fn check_feature(&self, _config: &Value, id: &str, _value: &Value) -> Result<(), String> {
        let known = ["a", "b"].contains(&id);
        known.then_some(()).ok_or(format!("Unknown feature {id}"))
    }
    fn configure(&self, _agent_id: &str, changes: Value) -> provider::BoxValue {
        self.0.lock().unwrap().push(changes);
        Box::pin(async { Ok(Value::Null) })
    }
    fn run_turn(
        &self,
        _input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        Box::pin(async move {
            let say = |text: &str| json!({ "type": "timeline", "item": { "type": "assistant_message", "text": text } });
            let tool = json!({ "type": "timeline", "item": { "type": "reasoning", "text": "hm" } });
            let done = json!({ "type": "turn_completed" });
            for event in [say("Looking."), tool, say("**All** "), say("done"), done] {
                let _ = out.send(ProviderEvent::Stream(event)).await;
            }
        })
    }
}

#[tokio::test]
async fn the_agent_tools_apply_features_whole_and_hide_internal_agents() {
    let home = temp_home();
    let picky = Arc::new(Picky::default());
    let hub = Hub::load_with(&home, vec![picky.clone()]);
    let create = json!({ "type": "create_agent_request", "requestId": "c",
        "initialPrompt": "\n  Fix   the bug\nin a.rs",
        "config": { "provider": "picky", "cwd": home.to_str().unwrap() } });
    let created = call(&hub, &conn(), create).await;
    let agent = &created["payload"]["agent"];
    assert_eq!(agent["title"], "Fix the bug", "named by its prompt at once");
    let id = agent["id"].as_str().unwrap().to_string();
    let wait = json!({ "type": "wait_for_finish_request", "requestId": "w", "agentId": id,
        "timeoutMs": 5000 });
    let finished = call(&hub, &conn(), wait).await;
    assert_eq!(finished["payload"]["final"]["lastReplyPreview"], "All done");

    let services = crate::mcp::Services {
        agents: Some(hub.clone()),
        ..Default::default()
    };
    let tool = |name: &'static str, args: Value| {
        let services = services.clone();
        async move {
            let proxy = crate::http_proxy::HttpProxy::new();
            let params = json!({ "name": name, "arguments": args });
            crate::mcp::call_tool_without_caller(&services, &proxy, None, None, &params).await
        }
    };
    let features = || {
        let state = hub.state.lock().unwrap();
        state.agents[&id].record["config"]["featureValues"].clone()
    };
    let update = |features: Value| json!({ "agentId": id, "settings": { "features": features } });
    hub.state
        .lock()
        .unwrap()
        .agents
        .get_mut(&id)
        .unwrap()
        .process_live = true;
    picky.0.lock().unwrap().clear();
    let refused = tool("update_agent", update(json!({ "a": true, "nope": true }))).await;
    assert!(
        format!("{refused:?}").contains("Unknown feature nope"),
        "{refused:?}"
    );
    assert_eq!(
        (features(), picky.0.lock().unwrap().len()),
        (Value::Null, 0)
    );
    tool("update_agent", update(json!({ "a": true, "b": 1 }))).await;
    assert_eq!(features(), json!({ "a": true, "b": 1 }));
    assert_eq!(
        *picky.0.lock().unwrap(),
        [json!({ "featureValues": { "a": true, "b": 1 } })]
    );

    // The preview outlives a restart.
    let again = Hub::load_with(&home, vec![picky.clone()]);
    assert_eq!(
        again.agent_snapshot(&id).unwrap()["lastReplyPreview"],
        "All done"
    );

    let listed = tool("list_agents", json!({ "statuses": [] })).await;
    assert!(format!("{listed:?}").contains(&id), "{listed:?}");
    hub.mutate(&id, |agent| {
        agent.record.insert("internal".into(), json!(true));
        Ok(())
    })
    .unwrap();
    assert!(hub.agent_snapshots().is_empty());
}

#[test]
fn a_provisional_title_is_open_until_someone_names_the_chat() {
    let open = |record: Value| auto_title::untitled(record.as_object().unwrap());
    assert!(open(json!({ "title": null })));
    assert!(open(
        json!({ "title": "Fix it", "provisionalTitle": "Fix it" })
    ));
    assert!(!open(
        json!({ "title": "Mine", "provisionalTitle": "Fix it" })
    ));
    assert!(!open(json!({ "title": "Mine" })));
    let long = auto_title::provisional_title(&"é".repeat(80)).unwrap();
    assert_eq!(long.chars().count(), 60);
    assert_eq!(auto_title::provisional_title(" \n "), None);
}

#[test]
fn summary_usage_adds_up_over_the_attempts() {
    let mut total = Map::new();
    add_usage(&mut total, None);
    assert!(total.is_empty());
    let usage = json!({ "inputTokens": 5, "totalCostUsd": 0.5, "contextWindowUsedTokens": 9 });
    add_usage(&mut total, Some(&usage));
    add_usage(&mut total, Some(&usage));
    assert_eq!(
        json!(total),
        json!({ "inputTokens": 10, "totalCostUsd": 1.0 })
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_diagnostic_names_the_configured_program_and_hides_its_settings() {
    let home = temp_home();
    let program = home.join("my-agent");
    crate::workspaces::testutil::write_script(&program, "#!/bin/sh\necho 1.2.3\n");
    let config = json!({ "agents": { "providers": { "mine": { "extends": "acp", "label": "Mine",
        "command": [program, "--key", "hidden-arg"], "env": { "MY_KEY": "hidden-env" } } } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let hub = Hub::load(&home);
    let ask =
        json!({ "type": "provider_diagnostic_request", "requestId": "d", "provider": "mine" });
    let reply = call(&hub, &conn(), ask).await;
    let text = reply["payload"]["diagnostic"].as_str().unwrap();
    let path = program.display();
    assert!(
        text.contains(&format!("  Resolved path: {path}\n")),
        "{text}"
    );
    assert!(text.contains("  Version: 1.2.3\n"), "{text}");
    assert!(!text.contains("hidden"), "{text}");
}

#[tokio::test]
async fn plugin_providers_come_and_go() {
    let home = temp_home();
    let config = json!({ "agents": { "providers": {
        "taken": { "extends": "acp", "label": "T", "command": ["t"] } } } });
    std::fs::write(home.join("config.json"), config.to_string()).unwrap();
    let hub = Hub::load(&home);
    let def = |plugin: &str, token: &str, id: &str| {
        json!({ "pluginId": plugin, "pluginName": "Tools", "token": token, "provider": {
            "id": id, "extends": "acp", "label": "Mine", "command": ["sh"],
            "models": [{ "id": "m", "label": "M" }],
        } })
    };
    for bad in ["taken", "claude", "acp", "Bad"] {
        let refused = hub.register_plugin_provider(&def("a.b", "1", bad));
        assert!(refused.is_err(), "{bad}");
    }
    hub.register_plugin_provider(&def("a.b", "1", "mine"))
        .unwrap();
    assert!(hub
        .register_plugin_provider(&def("c.d", "2", "mine"))
        .is_err());
    // A plugin replaces its own, and the old registration's late goodbye changes nothing.
    hub.register_plugin_provider(&def("a.b", "3", "mine"))
        .unwrap();
    hub.unregister_plugin_providers(|p| p.token == "1");
    let entry = hub.provider_snapshot("", Some("mine")).await.remove(0);
    assert_eq!(entry["plugin"], json!({ "id": "a.b", "name": "Tools" }));
    assert_eq!(entry["label"], "Mine");
    assert!(hub.provider_ids().contains(&"mine".to_string()));
    let own = hub.provider_snapshot("", Some("taken")).await.remove(0);
    assert!(own.get("plugin").is_none());
    hub.unregister_plugin_providers(|p| p.plugin_id == "a.b");
    assert!(hub.provider_snapshot("", Some("mine")).await.is_empty());
    assert!(!hub.provider_ids().contains(&"mine".to_string()));
}

#[tokio::test]
async fn a_plugins_environment_reaches_agents_whose_process_starts_later() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = create(&hub, home.to_str().unwrap()).await;
    let set = |plugin: &str, token: &str, env: Value| {
        hub.register_plugin_env(&json!({ "pluginId": plugin, "token": token, "env": env }))
    };
    for bad in [
        json!({ "PATH": "/x" }),
        json!({ "FROGG_AGENT_ID": "x" }),
        json!({ "a b": "x" }),
        json!({ "A": 1 }),
        json!({ "A": "x\ny" }),
        json!(null),
    ] {
        assert!(set("a.b", "0", bad.clone()).is_err(), "{bad}");
    }
    // As a turn does before it starts a process.
    let env_of = |live: bool| {
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        agent.process_live = live;
        if !live {
            agent.plugin_env = hub.plugin_env_for(&agent.record);
        }
        let input = hub.launch_input(agent, &id);
        let get = |k: &str| input.env.iter().find(|(n, _)| n == k).map(|e| e.1.clone());
        (get("NODE_OPTIONS"), get("A"))
    };
    let some = |s: &str| Some(s.to_string());
    assert_eq!(env_of(false), (None, None));
    set("a.b", "1", json!({ "NODE_OPTIONS": "--one", "A": "1" })).unwrap();
    assert_eq!(env_of(true), (None, None), "one at work keeps its own");
    assert_eq!(env_of(false), (some("--one"), some("1")));
    set("c.d", "2", json!({ "NODE_OPTIONS": "--two" })).unwrap();
    assert_eq!(env_of(false), (some("--one --two"), some("1")));
    let made = json!({ "labels": { "frogg.createdBy": "plugin:x.y" } });
    assert!(hub.plugin_env_for(made.as_object().unwrap()).is_empty());
    let given = vec![("NODE_OPTIONS", "--mine"), ("A", "mine")];
    hub.state.lock().unwrap().agents.get_mut(&id).unwrap().env = given
        .into_iter()
        .map(|(k, v)| (k.into(), v.into()))
        .collect();
    assert_eq!(env_of(false), (some("--mine --one --two"), some("mine")));
    hub.unregister_plugin_env(|token, _| token == "1");
    hub.unregister_plugin_env(|_, plugin| plugin == "c.d");
    assert_eq!(env_of(false), (some("--mine"), some("mine")));
}

#[tokio::test]
async fn long_tool_output_is_previewed_and_fetched_by_call() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = create(&hub, home.to_str().unwrap()).await;
    let full = "line\n".repeat(2000);
    {
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        for (call, status, output) in [
            ("a", "running", Value::Null),
            ("b", "completed", json!("short")),
            ("a", "completed", json!(full)),
        ] {
            let item = json!({ "type": "tool_call", "callId": call, "name": "Bash",
                "status": status, "error": null,
                "detail": { "type": "shell", "command": "x", "output": output } });
            hub.append_row(agent, &id, item, None);
        }
    }
    let fetch = |extra: Value| {
        let mut m = json!({ "type": "fetch_agent_timeline_request", "requestId": "t",
            "agentId": id, "direction": "tail", "limit": 200 });
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        let hub = hub.clone();
        async move { call(&hub, &conn(), m).await["payload"]["entries"].clone() }
    };
    let output = |e: &Value| e["item"]["detail"]["output"].as_str().unwrap().to_owned();

    // A client that does not ask gets everything.
    let all = fetch(json!({})).await;
    assert_eq!(output(&all[0]), full);
    assert!(all[0]["item"]["detail"].get("outputOmitted").is_none());

    let cut = fetch(json!({ "previewToolOutput": true })).await;
    assert_eq!(cut.as_array().unwrap().len(), 2);
    assert!(output(&cut[0]).len() < 1000 && full.starts_with(&output(&cut[0])));
    assert_eq!(cut[0]["item"]["detail"]["outputOmitted"], true);
    assert_eq!(output(&cut[1]), "short");

    let one = fetch(json!({ "callId": "a" })).await;
    assert_eq!(one.as_array().unwrap().len(), 1);
    assert_eq!(output(&one[0]), full);
    assert_eq!(one[0]["item"]["status"], "completed");
    assert_eq!(fetch(json!({ "callId": "gone" })).await, json!([]));
}

/// Keeps every conversation by session id with its times, and what is archived in its store.
#[derive(Default)]
struct Shelf {
    open: Arc<Mutex<HashMap<String, String>>>,
    stored: Arc<Mutex<Vec<(String, Vec<Value>)>>>,
    archived: Arc<Mutex<Vec<String>>>,
}

impl Shelf {
    fn add(&self, session: &str, items: Vec<Value>) {
        self.stored.lock().unwrap().push((session.into(), items));
    }
}

impl Provider for Shelf {
    fn id(&self) -> &str {
        "shelf"
    }
    fn assigns_session_id(&self) -> bool {
        true
    }
    fn persistence_handle(&self, agent_id: &str) -> Option<Value> {
        let session = self.open.lock().unwrap().get(agent_id).cloned()?;
        Some(
            json!({ "provider": "shelf", "sessionId": session, "nativeHandle": session,
            "metadata": {} }),
        )
    }
    fn close(&self, agent_id: &str) -> provider::BoxResult {
        self.open.lock().unwrap().remove(agent_id);
        Box::pin(async { Ok(()) })
    }
    fn archive_native(&self, handle: Value, archived: bool) -> Option<provider::BoxResult> {
        let session = handle["sessionId"].as_str().unwrap().to_string();
        let mut list = self.archived.lock().unwrap();
        list.retain(|s| *s != session);
        if archived {
            list.push(session);
        }
        Some(Box::pin(async { Ok(()) }))
    }
    fn async_history(&self) -> bool {
        true
    }
    fn load_history(&self, handle: Value) -> provider::BoxHistory {
        let stored = self.stored.lock().unwrap();
        let found = stored.iter().find(|(id, _)| handle["sessionId"] == **id);
        let items = found.map(|(_, items)| items.clone()).unwrap_or_default();
        Box::pin(async move { Ok(items) })
    }
    fn importable_sessions(&self, cwd: Option<String>, _limit: usize) -> provider::BoxValue {
        let stored = self.stored.lock().unwrap();
        let list = stored.iter().map(|(id, items)| {
            let at = items.last().unwrap()["_ts"].as_str().unwrap();
            json!({ "providerHandleId": id, "cwd": cwd, "title": id,
                "firstPromptPreview": items[0]["text"], "lastPromptPreview": null,
                "lastActivityMs": super::idle::parse_iso_ms(at) })
        });
        let list = Value::Array(list.collect());
        Box::pin(async move { Ok(list) })
    }
    fn run_turn(
        &self,
        input: TurnInput,
        out: mpsc::Sender<ProviderEvent>,
        _cancel: watch::Receiver<bool>,
    ) -> provider::BoxFut {
        let summary = provider::is_internal(&input.agent_id);
        let answer = if summary { "## Goal" } else { "ok" };
        let answer = json!({ "type": "assistant_message", "text": answer });
        if !summary {
            let mut open = self.open.lock().unwrap();
            let session = open.entry(input.agent_id.clone()).or_insert_with(|| {
                let resumed = input.persistence.as_ref();
                let resumed = resumed.and_then(|p| p["sessionId"].as_str());
                let fresh = || uuid::Uuid::new_v4().to_string();
                resumed.map_or_else(fresh, str::to_owned)
            });
            let mut stored = self.stored.lock().unwrap();
            if !stored.iter().any(|(id, _)| id == session) {
                stored.push((session.clone(), Vec::new()));
            }
            let items = stored.iter_mut().find(|(id, _)| id == session).unwrap();
            let user = json!({ "type": "user_message", "text": input.prompt });
            for mut item in [user, answer.clone()] {
                item["_ts"] = json!(now());
                items.1.push(item);
            }
        }
        Box::pin(async move {
            let item = json!({ "type": "timeline", "item": answer });
            for event in [item, json!({ "type": "turn_completed" })] {
                let _ = out.send(ProviderEvent::Stream(event)).await;
            }
        })
    }
}

/// A chat of four conversations, three clean cuts apart, in workspace `w`.
async fn cut_three_times(home: &std::path::Path, shelf: &Arc<Shelf>) -> (Arc<Hub>, String) {
    let hub = Hub::load_with(home, vec![shelf.clone()]);
    let reply = call(
        &hub,
        &conn(),
        json!({ "type": "create_agent_request", "requestId": "c",
            "config": { "provider": "shelf", "cwd": home.to_str().unwrap() } }),
    )
    .await;
    let id = reply["payload"]["agentId"].as_str().unwrap().to_string();
    hub.mutate(&id, |a| {
        a.record.insert("workspaceId".into(), json!("w"));
        Ok(())
    })
    .unwrap();
    for (index, text) in ["one", "two", "three", "four"].into_iter().enumerate() {
        if index > 0 {
            let cut = json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": id });
            let reply = call(&hub, &conn(), cut).await;
            assert_eq!(reply["payload"]["accepted"], true, "{reply}");
        }
        tokio::time::sleep(Duration::from_millis(3)).await;
        run(&hub, &id, json!({ "text": text })).await;
        tokio::time::sleep(Duration::from_millis(3)).await;
    }
    (hub, id)
}

/// The archived chat a client gets: one `role:text` per message, and the payload.
async fn opened(
    home: &std::path::Path,
    hub: Option<&Arc<Hub>>,
    id: &str,
    page: Value,
) -> (Vec<String>, Value) {
    use crate::workspaces::archived_chats;
    let mut get = json!({ "type": "archive.chats.get_transcript.request", "requestId": "g",
        "workspaceId": "w", "agentId": id });
    let page = page.as_object().unwrap().clone();
    get.as_object_mut().unwrap().extend(page);
    archived_chats::join_earlier(&get, home, hub).await;
    let mut reply = archived_chats::handle(&get, home).reply;
    let payload = reply["message"]["payload"].take();
    assert_eq!(payload["error"], Value::Null, "{payload}");
    let said = payload["messages"].as_array().unwrap().iter();
    let said = said.map(|m| {
        format!(
            "{}:{}",
            m["role"].as_str().unwrap(),
            m["text"].as_str().unwrap()
        )
    });
    (said.collect(), payload)
}

const WHOLE_CHAIN: [&str; 11] = [
    "user:one",
    "assistant:ok",
    "cut:## Goal",
    "user:two",
    "assistant:ok",
    "cut:## Goal",
    "user:three",
    "assistant:ok",
    "cut:## Goal",
    "user:four",
    "assistant:ok",
];

fn write_archive(home: &std::path::Path, agents: Vec<Value>) {
    let bundle = json!({ "version": 1, "workspaceId": "w", "archivedAt": now(),
        "workspace": null, "agents": agents });
    crate::workspaces::archive_bundle::write_bundle(home, &bundle).unwrap();
}

/// A chat's timeline as [`opened`] writes an archived one.
async fn shown(hub: &Arc<Hub>, id: &str) -> Vec<String> {
    hub.ensure_history(id).await;
    let state = hub.state.lock().unwrap();
    let rows = state.agents[id].timeline.rows.iter();
    rows.map(|r| match r.item["type"].as_str().unwrap() {
        "user_message" => format!("user:{}", r.item["text"].as_str().unwrap()),
        "assistant_message" => format!("assistant:{}", r.item["text"].as_str().unwrap()),
        _ => format!("cut:{}", r.item["cleanCut"]["summary"].as_str().unwrap()),
    })
    .collect()
}

#[tokio::test]
async fn a_cut_chat_shows_its_earlier_conversations_after_a_restart() {
    let home = temp_home();
    let shelf = Arc::new(Shelf::default());
    let (hub, id) = cut_three_times(&home, &shelf).await;
    let restart = || Hub::load_with(&home, vec![shelf.clone()]);
    assert_eq!(shown(&restart(), &id).await, WHOLE_CHAIN);

    // Cut again, with nothing sent since: there is no session of its own yet.
    let cut = json!({ "type": "agent.clean_cut.request", "requestId": "k", "agentId": id });
    let reply = call(&hub, &conn(), cut).await;
    assert_eq!(reply["payload"]["accepted"], true, "{reply}");
    let mut whole = WHOLE_CHAIN.to_vec();
    whole.push("cut:## Goal");
    let hub = restart();
    assert_eq!(shown(&hub, &id).await, whole);
    // The next prompt still takes the summary along.
    run(&hub, &id, json!({ "text": "five" })).await;
    let sent = {
        let stored = shelf.stored.lock().unwrap();
        stored.last().unwrap().1[0]["text"].clone()
    };
    assert!(sent.as_str().unwrap().starts_with("<clean_cut_summary>"));
    whole.extend(["user:five", "assistant:ok"]);
    assert_eq!(shown(&restart(), &id).await, whole);

    // It starts after a conversation that is gone, and an archive knows some is missing.
    shelf.stored.lock().unwrap()[1].1.clear();
    let hub = restart();
    assert_eq!(shown(&hub, &id).await, whole[5..]);
    let (_, history) = hub.archive_history(&id).await.unwrap();
    assert_eq!(history, workspace::History::Missing);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn archiving_a_cut_chat_archives_every_conversation_before_it() {
    let home = temp_home();
    let shelf = Arc::new(Shelf::default());
    let (hub, id) = cut_three_times(&home, &shelf).await;
    let sessions: Vec<String> = {
        let stored = shelf.stored.lock().unwrap();
        stored.iter().map(|(id, _)| id.clone()).collect()
    };
    assert_eq!(sessions.len(), 4);
    let shelved = |wanted: Vec<String>| {
        let archived = shelf.archived.clone();
        async move {
            for _ in 0..500 {
                if *archived.lock().unwrap() == wanted {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            panic!("{wanted:?}, got {:?}", archived.lock().unwrap());
        }
    };
    // None of them is offered as a chat of its own, before or after the archive.
    let recent = json!({ "type": "fetch_recent_provider_sessions_request", "requestId": "i", "limit": 20,
            "providers": ["shelf"] });
    let offered = call(&hub, &conn(), recent.clone()).await;
    assert_eq!(offered["payload"]["entries"], json!([]), "{offered}");

    // Whether the timeline is live or was read again after a restart.
    let reloaded = Hub::load_with(&home, vec![shelf.clone()]);
    for hub in [&hub, &reloaded] {
        let histories = hub.workspace_archive_histories("w").await;
        assert_eq!(histories[0].1, workspace::History::Complete);
        write_archive(&home, histories.into_iter().map(|(a, _)| a).collect());
        let (said, payload) = opened(&home, None, &id, json!({})).await;
        assert_eq!(said, WHOLE_CHAIN);
        let cut = &payload["messages"][5]["item"]["cleanCut"];
        assert_eq!(cut["previousSessionId"], sessions[1].as_str());
        assert!(cut.get("previousHandle").is_none(), "{cut}");
    }
    // Pages end where the next begins.
    let (said, payload) = opened(&home, None, &id, json!({ "limit": 4 })).await;
    assert_eq!(said, WHOLE_CHAIN[7..]);
    assert_eq!(
        (&payload["start"], &payload["total"]),
        (&json!(7), &json!(11))
    );
    let (said, payload) = opened(&home, None, &id, json!({ "limit": 9, "before": 7 })).await;
    assert_eq!(said, WHOLE_CHAIN[..7]);
    assert_eq!(payload["start"], 0);

    reloaded.archive(&id).unwrap();
    let latest_first: Vec<String> = sessions.iter().rev().cloned().collect();
    shelved(latest_first).await;
    let offered = call(&reloaded, &conn(), recent).await;
    let entries = offered["payload"]["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1, "{offered}");
    assert_eq!(entries[0]["providerHandleId"], sessions[3].as_str());

    // Purged once the archive holds it, then restored from there: all of them come back.
    reloaded.purge_archived(&id).unwrap();
    let bundle = crate::workspaces::archive_bundle::read_bundle(&home, "w").unwrap();
    let mut record = bundle["agents"][0]["record"].as_object().unwrap().clone();
    record.insert("archivedAt".into(), bundle["archivedAt"].clone());
    let restored =
        reloaded.restore_workspace_agents("w", bundle["archivedAt"].as_str(), vec![record]);
    assert_eq!(restored, [id.clone()]);
    shelved(Vec::new()).await;
    run(&reloaded, &id, json!({ "text": "five" })).await;
    let histories = reloaded.workspace_archive_histories("w").await;
    write_archive(&home, histories.into_iter().map(|(a, _)| a).collect());
    let (said, _) = opened(&home, None, &id, json!({})).await;
    assert_eq!(said[..11], WHOLE_CHAIN);
    assert_eq!(said[11..], ["user:five", "assistant:ok"]);
    std::fs::remove_dir_all(home).ok();
}

/// The archive as it was written before archives knew of clean cuts.
fn age_archive(home: &std::path::Path, hub: &Hub, id: &str, keep_links: bool, shelf: &Shelf) {
    let mut record = hub.state.lock().unwrap().agents[id].record.clone();
    if !keep_links {
        record.remove("cleanCutChain");
    }
    let last = shelf.stored.lock().unwrap().last().unwrap().1.clone();
    let rows: Vec<Value> = last
        .iter()
        .map(|i| json!({ "seq": 0, "timestamp": i["_ts"], "item": i }))
        .collect();
    write_archive(home, vec![json!({ "record": record, "timeline": rows })]);
    let messages: Vec<Value> = last
        .iter()
        .map(|i| {
            let role = i["type"].as_str().unwrap().trim_end_matches("_message");
            json!({ "role": role, "text": i["text"], "timestamp": i["_ts"] })
        })
        .collect();
    let path = crate::workspaces::archive_bundle::bundle_dir(home, "w").join("transcript.json");
    let mut old: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    old["sessions"][0]["messages"] = json!(messages);
    std::fs::write(path, old.to_string()).unwrap();
}

#[tokio::test]
async fn an_older_archive_of_a_cut_chat_is_joined_as_it_is_opened() {
    // With the links on the record, and without them.
    for keep_links in [true, false] {
        let home = temp_home();
        let shelf = Arc::new(Shelf::default());
        let (hub, id) = cut_three_times(&home, &shelf).await;
        age_archive(&home, &hub, &id, keep_links, &shelf);
        hub.purge_archived(&id).unwrap();
        let (said, _) = opened(&home, Some(&hub), &id, json!({})).await;
        assert_eq!(said, WHOLE_CHAIN, "links: {keep_links}");
        // Saved: the provider's files are not needed again.
        shelf.stored.lock().unwrap().clear();
        let (said, _) = opened(&home, Some(&hub), &id, json!({})).await;
        assert_eq!(said, WHOLE_CHAIN);
        std::fs::remove_dir_all(home).ok();
    }
}

#[tokio::test]
async fn an_older_archive_shows_its_cut_when_nothing_before_it_is_sure() {
    for other_chat in [false, true] {
        let home = temp_home();
        let shelf = Arc::new(Shelf::default());
        let (hub, id) = cut_three_times(&home, &shelf).await;
        age_archive(&home, &hub, &id, false, &shelf);
        let middle = {
            let mut stored = shelf.stored.lock().unwrap();
            if other_chat {
                stored[1].1[0]["_ts"].clone()
            } else {
                stored.clear();
                Value::Null
            }
        };
        if other_chat {
            // A chat of the same folder and time that no record names.
            let item = |text: &str| json!({ "type": "user_message", "text": text, "_ts": middle });
            shelf.add("stranger", vec![item("secret")]);
        }
        hub.purge_archived(&id).unwrap();
        let (said, _) = opened(&home, Some(&hub), &id, json!({})).await;
        assert_eq!(said, WHOLE_CHAIN[8..], "other chat: {other_chat}");
        std::fs::remove_dir_all(home).ok();
    }
}

async fn side_chat(hub: &Arc<Hub>, c: &ConnRef, of: &str) -> Value {
    let open = json!({ "type": "agent.side_chat.open.request", "requestId": "o", "agentId": of });
    call(hub, c, open).await["payload"].clone()
}

#[tokio::test]
async fn a_side_chat_forks_the_session_unlisted_and_leaves_nothing_behind() {
    let home = temp_home();
    let probe = Arc::new(Probe {
        forks: true,
        ..Default::default()
    });
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let main = probe_agent(&hub, home.to_str().unwrap(), json!({})).await;
    run(&hub, &main, json!({ "text": "build it" })).await;
    if let Some(agent) = hub.state.lock().unwrap().agents.get_mut(&main) {
        agent.record["persistence"] = json!({ "sessionId": "s1", "nativeHandle": "s1" });
    }

    let mut events = hub.subscribe();
    let c = conn();
    let opened = side_chat(&hub, &c, &main).await;
    assert_eq!(opened["error"], Value::Null, "{opened}");
    let side = opened["agent"]["id"].as_str().unwrap().to_owned();
    assert_eq!(
        opened["agent"]["labels"][super::side_chat::LABEL],
        main.as_str()
    );
    assert_eq!(opened["agent"]["model"], "big");
    // It is told to who opened it, not to every session list.
    let told = events.try_recv();
    assert!(told.is_err(), "{told:?}");
    assert!(c.lock().unwrap().viewed.contains(&side));

    run(&hub, &side, json!({ "text": "why?" })).await;
    let input = probe.inputs.lock().unwrap().last().unwrap().clone();
    assert_eq!(input.session_id, "fork-of-s1");
    assert!(input.prompt.starts_with("<side-chat>"), "{}", input.prompt);
    assert!(input.prompt.ends_with("\n\nwhy?"), "{}", input.prompt);
    run(&hub, &side, json!({ "text": "and?" })).await;
    assert_eq!(probe.inputs.lock().unwrap().last().unwrap().prompt, "and?");
    while let Ok(event) = events.try_recv() {
        assert!(event.agent_id != side || event.kind != EventKind::Update);
    }
    {
        let state = hub.state.lock().unwrap();
        let rows = &state.agents[&side].timeline.rows;
        assert_eq!(
            rows[0].item["text"], "why?",
            "the window shows what was typed"
        );
    }
    for kind in ["fetch_agents_request", "fetch_agent_history_request"] {
        let list = call(&hub, &c, json!({ "type": kind, "requestId": "l" })).await;
        assert!(!list.to_string().contains(&side), "{list}");
    }
    let nested = side_chat(&hub, &c, &side).await;
    assert_eq!(nested["error"], "This is a side chat already");

    let files = || {
        let mut found = Vec::new();
        let mut dirs = vec![home.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                match entry.path().is_dir() {
                    true => dirs.push(entry.path()),
                    false => found.push(entry.path().display().to_string()),
                }
            }
        }
        found.retain(|f| f.contains(&side));
        found
    };
    assert!(!files().is_empty());
    let gone = json!({ "type": "delete_agent_request", "requestId": "d", "agentId": side });
    assert_eq!(call(&hub, &c, gone).await["type"], "agent_deleted");
    until(|| !probe.forgot.lock().unwrap().is_empty()).await;
    assert_eq!(probe.forgot.lock().unwrap()[0]["sessionId"], "fork-of-s1");
    assert!(probe.closed.lock().unwrap().contains(&side));
    assert!(files().is_empty(), "{:?}", files());

    // Archiving the session closes the ones still open.
    let left = side_chat(&hub, &c, &main).await;
    let left = left["agent"]["id"].as_str().unwrap().to_owned();
    hub.archive(&main).unwrap();
    assert!(hub.agent_snapshot(&left).is_none());
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_side_chat_without_a_fork_takes_the_chat_as_text_and_old_ones_go() {
    let home = temp_home();
    let probe = Arc::new(Probe::default());
    let hub = Hub::load_with(&home, vec![probe.clone()]);
    let main = probe_agent(&hub, home.to_str().unwrap(), json!({})).await;
    run(&hub, &main, json!({ "text": "build it" })).await;
    let opened = side_chat(&hub, &conn(), &main).await;
    let side = opened["agent"]["id"].as_str().unwrap().to_owned();
    run(&hub, &side, json!({ "text": "why?" })).await;
    let prompt = probe.inputs.lock().unwrap().last().unwrap().prompt.clone();
    assert!(prompt.contains("[User] build it"), "{prompt}");
    assert!(prompt.ends_with("\n\nwhy?"), "{prompt}");

    let now = crate::push::time::parse_iso_ms(&now()).unwrap();
    hub.sweep_side_chats(now);
    assert!(hub.agent_snapshot(&side).is_some());
    hub.sweep_side_chats(now + 8 * 24 * 60 * 60 * 1000);
    assert!(hub.agent_snapshot(&side).is_none());
    assert!(hub.agent_snapshot(&main).is_some());
    std::fs::remove_dir_all(home).ok();
}

async fn until(done: impl Fn() -> bool) {
    for _ in 0..250 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("timed out");
}

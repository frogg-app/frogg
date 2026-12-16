use super::*;

fn temp_home() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("frogg-agents-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn conn() -> ConnRef {
    Arc::new(Mutex::new(Conn::default()))
}

async fn call(hub: &Arc<Hub>, conn: &ConnRef, message: Value) -> Value {
    let mut frames = hub.handle(&message, conn).await;
    assert_eq!(frames.len(), 1, "one reply for {message}");
    frames.remove(0)["message"].clone()
}

async fn create(hub: &Arc<Hub>, cwd: &str) -> String {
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
    };
    assert!(!conn.accepts(&event));
    conn.viewed.insert("a".into());
    assert!(conn.accepts(&event));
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
    let before = hub.state.lock().unwrap().agents[&id].record["persistence"]["sessionId"].clone();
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
    assert_ne!(agent.record["persistence"]["sessionId"], before);
    let last = agent.timeline.rows.last().unwrap();
    assert_eq!(last.item["type"], "compaction");
    assert!(last.item["cleanCut"]["summary"].as_str().is_some());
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
    assert_eq!(moved["payload"]["accepted"], true);
    let f = call(
        &hub,
        &c,
        json!({ "type": "fetch_agent_request", "requestId": "f", "agentId": id }),
    )
    .await;
    assert_eq!(f["payload"]["agent"]["providerAccountId"], "work");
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

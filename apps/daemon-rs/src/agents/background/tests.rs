use std::sync::Arc;

use super::super::tests::{call, conn, create, temp_home};
use super::super::{Hub, PARENT_AGENT_ID_LABEL};
use super::*;

fn stream(hub: &Hub, id: &str, event: Value) {
    hub.apply_stream(id, "", event);
}

fn subagent(status: &str) -> Value {
    json!({ "type": "provider_subagent", "provider": "mock",
            "event": { "type": "upsert", "id": "s1", "status": status } })
}

fn shells(count: u64) -> Value {
    json!({ "type": "background_tasks", "count": count })
}

/// An agent whose turn is over but whose session is still open, last active long ago.
async fn idle(hub: &Arc<Hub>, home: &std::path::Path) -> String {
    let id = create(hub, home.to_str().unwrap()).await;
    let mut state = hub.state.lock().unwrap();
    let agent = state.agents.get_mut(&id).unwrap();
    agent.status = "idle";
    agent.active_turn = None;
    agent.process_live = true;
    agent.process_since_ms = Some(0);
    agent.record["lastActivityAt"] = json!("2026-01-01T00:00:00.000Z");
    id
}

fn work(hub: &Hub, id: &str) -> Value {
    let state = hub.state.lock().unwrap();
    hub.snapshot(&state.agents[id])["backgroundWork"].clone()
}

fn working(hub: &Hub, id: &str) -> bool {
    hub.state.lock().unwrap().agents[id].is_working()
}

#[tokio::test]
async fn background_commands_say_since_when() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = idle(&hub, &home).await;
    let event = json!({ "type": "background_tasks", "count": 1, "since": 1_797_416_430_456_i64 });
    stream(&hub, &id, event);
    assert_eq!(
        work(&hub, &id)["tasksSince"],
        lifecycle::iso(1_797_416_430_456)
    );
    // Gone with the last of them, and never there when the provider does not say.
    for event in [shells(0), shells(1)] {
        stream(&hub, &id, event);
        assert!(work(&hub, &id).get("tasksSince").is_none());
    }
}

const NOW: i64 = 1_797_416_430_456;

#[tokio::test]
async fn nothing_cleans_up_an_agent_with_background_work() {
    let (busy, done) = (
        [subagent("running"), shells(1)],
        [subagent("completed"), shells(0)],
    );
    for (busy, done) in busy.into_iter().zip(done) {
        let home = temp_home();
        let hub = Hub::load(&home);
        let id = idle(&hub, &home).await;
        assert!(hub.idle_agents(7.0, NOW).contains(&id));
        assert!(!hub.any_running());

        stream(&hub, &id, busy);
        assert!(hub.any_running(), "a daemon update waits");
        assert!(
            hub.working_in(home.to_str().unwrap()),
            "an archive after a merge waits"
        );
        assert!(hub.sweep_idle(7.0, NOW).is_empty());
        assert!(hub.unload_idle(None, Some(1), NOW).0.is_empty());
        let (unloaded, skipped) = hub.unload_idle(Some(&[id.clone()]), None, NOW);
        assert!(unloaded.is_empty());
        assert_eq!(skipped, [(id.clone(), "background_work")]);
        // Nor does a cut nobody asked for.
        let refused = hub.cut(&id, &json!({}), "cold-cache", false).await.1;
        assert!(refused.unwrap_err().contains("background work"));

        // Over: the idle clock starts now, so the agent can still read the results.
        stream(&hub, &id, done);
        assert!(!hub.any_running());
        assert!(!hub.working_in(home.to_str().unwrap()));
        let now = lifecycle::now_ms();
        assert!(hub.unload_idle(None, Some(60_000), now).0.is_empty());
        assert!(hub.sweep_idle(7.0, now).is_empty());
        let later = hub.unload_idle(None, Some(60_000), now + 61_000).0;
        assert_eq!(later, [id]);
        std::fs::remove_dir_all(home).ok();
    }
}

#[tokio::test]
async fn a_clean_cut_the_user_asks_for_stops_background_work() {
    for (busy, what) in [
        (subagent("running"), "1 sub-agent."),
        (shells(2), "2 background commands."),
    ] {
        let home = temp_home();
        let hub = Hub::load(&home);
        let id = idle(&hub, &home).await;
        stream(
            &hub,
            &id,
            json!({ "type": "timeline", "provider": "mock",
                "item": { "type": "user_message", "text": "hello" } }),
        );
        stream(&hub, &id, busy);
        assert!(working(&hub, &id));

        let cut = json!({ "type": "agent.clean_cut.request", "requestId": "c", "agentId": id });
        let reply = call(&hub, &conn(), cut).await;
        assert_eq!(reply["payload"]["accepted"], true, "{reply}");
        assert!(!working(&hub, &id));
        let state = hub.state.lock().unwrap();
        let marker = &state.agents[&id].timeline.rows.last().unwrap().item["cleanCut"];
        let summary = marker["summary"].as_str().unwrap();
        assert!(summary.contains(what), "{summary}");
        for sub in state.subagents.values() {
            assert_eq!(sub.descriptor["status"], "canceled");
        }
        drop(state);
        std::fs::remove_dir_all(home).ok();
    }
}

#[tokio::test]
async fn clients_are_told_when_background_work_changes() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = idle(&hub, &home).await;
    let none = json!({ "subagents": 0, "tasks": 0, "agents": 0 });
    assert_eq!(work(&hub, &id), none);
    let mut events = hub.subscribe();
    stream(&hub, &id, shells(2));
    let frame: Value = serde_json::from_str(&events.try_recv().unwrap().frame).unwrap();
    let agent = &frame["message"]["payload"]["agent"];
    assert_eq!(
        agent["backgroundWork"],
        json!({ "subagents": 0, "tasks": 2, "agents": 0 })
    );
    // The turn itself stays over: a prompt sent now starts one.
    assert_eq!(agent["status"], "idle");
    assert!(
        events.try_recv().is_err(),
        "the count itself is not a chat event"
    );
    // The session died, and what ran in it.
    stream(&hub, &id, subagent("running"));
    stream(
        &hub,
        &id,
        json!({ "type": "background_tasks", "closed": true }),
    );
    assert_eq!(work(&hub, &id), none);
    stream(&hub, &id, shells(1));
    hub.state
        .lock()
        .unwrap()
        .agents
        .get_mut(&id)
        .unwrap()
        .process_closed();
    assert_eq!(work(&hub, &id), none);
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_parent_works_while_an_agent_it_started_does() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let mut ids = Vec::new();
    for _ in 0..3 {
        ids.push(idle(&hub, &home).await);
    }
    let link = |child: &str, parent: &str| {
        hub.mutate(child, |agent| {
            let labels = json!({ PARENT_AGENT_ID_LABEL: parent });
            agent.record.insert("labels".into(), labels);
            Ok(())
        })
        .unwrap();
    };
    link(&ids[1], &ids[0]);
    link(&ids[2], &ids[1]);
    let all = |hub: &Hub| ids.iter().map(|id| working(hub, id)).collect::<Vec<_>>();
    assert_eq!(all(&hub), [false; 3]);

    // Through every level, and back.
    stream(&hub, &ids[2], shells(1));
    assert_eq!(all(&hub), [true; 3]);
    assert_eq!(work(&hub, &ids[0])["agents"], 1);
    stream(&hub, &ids[2], shells(0));
    assert_eq!(all(&hub), [false; 3]);

    // One that is deleted, archived or let go is not waited for.
    stream(&hub, &ids[2], shells(1));
    hub.mutate(&ids[2], |a| {
        a.detach();
        Ok(())
    })
    .unwrap();
    assert_eq!(all(&hub), [false, false, true]);
    link(&ids[2], &ids[1]);
    assert_eq!(all(&hub), [true; 3]);
    hub.archive(&ids[2]).unwrap();
    assert_eq!(all(&hub), [false; 3]);
    stream(&hub, &ids[1], shells(1));
    assert!(working(&hub, &ids[0]));
    hub.delete(&ids[1]).unwrap();
    assert!(!working(&hub, &ids[0]));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn a_loop_of_parents_does_not_work_for_ever() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let (a, b) = (idle(&hub, &home).await, idle(&hub, &home).await);
    for (child, parent) in [(&a, &b), (&b, &a)] {
        hub.mutate(child, |agent| {
            let labels = json!({ PARENT_AGENT_ID_LABEL: parent });
            agent.record.insert("labels".into(), labels);
            Ok(())
        })
        .unwrap();
    }
    stream(&hub, &a, shells(1));
    stream(&hub, &a, shells(0));
    assert!(!working(&hub, &a) && !working(&hub, &b));
    std::fs::remove_dir_all(home).ok();
}

#[tokio::test]
async fn auto_archive_waits_for_background_work() {
    let home = temp_home();
    let hub = Hub::load(&home);
    let id = idle(&hub, &home).await;
    stream(&hub, &id, subagent("running"));
    {
        let mut state = hub.state.lock().unwrap();
        let agent = state.agents.get_mut(&id).unwrap();
        agent.auto_archive = Some(None);
        agent.status = "running";
    }
    let archived = || hub.state.lock().unwrap().agents[&id].is_archived();
    hub.finish(&id, "t", None);
    tokio::time::sleep(super::super::AUTO_ARCHIVE_GRACE + RESULTS_GRACE).await;
    assert!(!archived());
    stream(&hub, &id, subagent("completed"));
    // It reads the results first.
    tokio::time::sleep(RESULTS_GRACE / 2).await;
    assert!(!archived());
    tokio::time::sleep(RESULTS_GRACE).await;
    assert!(archived());
    std::fs::remove_dir_all(home).ok();
}

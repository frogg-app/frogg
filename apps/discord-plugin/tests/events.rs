//! Event-driven dispatch: gateway payloads delivered straight from the carry, ask clicks and
//! thread updates, against a mocked Discord and daemon.

mod common;

use common::*;
use serde_json::{json, Value};

use frogg_discord::events::Carry;

fn args(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

/// Calls to the channel's message list: the REST read events must not need.
fn channel_reads(e: &Env) -> usize {
    e.d()
        .calls_to("GET", &format!("/channels/{CHANNEL}/messages"))
        .iter()
        .filter(|(p, _)| p == &format!("/channels/{CHANNEL}/messages"))
        .count()
}

/// A post from paz, as MESSAGE_CREATE carries it (Discord has it too).
fn post(e: &Env, text: &str) -> (String, Value) {
    let id = e.d().say(CHANNEL, PAZ, text);
    let m = e.d().get(CHANNEL, &id);
    (id, m)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_post_event_spawns_an_agent_without_reading_the_channel() {
    let e = env().await;
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    let (id, m) = post(&e, "The rail flickers");
    let r = e.ctx(None);
    let mut carry = Carry::default();
    carry.push_message(m);
    let report = r.ctx.deliver_events(&mut carry).await.unwrap().unwrap();
    assert_eq!(report, vec!["spawned agent-1 (post:501)"]);
    assert!(carry.is_empty());
    let s = e.state();
    assert_eq!(s["ledger"][&id]["agentId"], "agent-1");
    assert_eq!(s["cursor"], id.as_str());
    assert_eq!(e.d().my_reacts(CHANNEL, &id), vec!["🤔"]);
    assert_eq!(channel_reads(&e), 0);

    // A follow-up from the same author joins the busy agent.
    let (next, m) = post(&e, "And another thing");
    carry.push_message(m);
    let report = r.ctx.deliver_events(&mut carry).await.unwrap().unwrap();
    assert_eq!(
        report,
        vec!["steered agent-1 (thread:".to_owned() + &id + ")"]
    );
    assert_eq!(e.state()["ledger"][&next]["agentId"], "agent-1");

    // Bots and strangers are dropped without any call.
    let calls = e.d().calls.len();
    let bot = e.d().say(CHANNEL, BOT, "noise");
    let other = e.d().say(CHANNEL, STRANGER, "hi");
    carry.push_message(e.d().get(CHANNEL, &bot));
    carry.push_message(e.d().get(CHANNEL, &other));
    assert!(r.ctx.deliver_events(&mut carry).await.unwrap().is_none());
    assert!(carry.is_empty());
    assert_eq!(e.d().calls.len(), calls);
    assert_eq!(channel_reads(&e), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_delivery_stays_in_the_carry_and_holds_the_cursor() {
    let e = env().await;
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    e.dm().fail_create = true;
    let (id, m) = post(&e, "Crash on start");
    let r = e.ctx(None);
    let mut carry = Carry::default();
    carry.push_message(m);
    r.ctx.deliver_events(&mut carry).await.unwrap();
    assert_eq!(carry.messages.len(), 1, "kept for a retry");
    assert_eq!(e.state()["cursor"], "1", "a restart's catch-up finds it");
    assert!(e.state()["ledger"].get(&id).is_none());

    e.dm().fail_create = false;
    let report = r.ctx.deliver_events(&mut carry).await.unwrap().unwrap();
    assert_eq!(report, vec!["spawned agent-1 (post:501)"]);
    assert!(carry.is_empty());
    assert_eq!(e.state()["cursor"], id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reply_waits_for_its_thread_to_be_tracked_then_reaches_the_owner() {
    let e = env().await;
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    let (root, m) = post(&e, "Rail flickers");
    let r = e.ctx(None);
    let mut carry = Carry::default();
    carry.push_message(m);
    r.ctx.deliver_events(&mut carry).await.unwrap();

    // paz opens the thread before the agent has replied in it.
    {
        let mut d = e.d();
        d.channel(&root).thread = true;
    }
    let early = e.d().say(&root, PAZ, "Only on Windows");
    carry.push_message(e.d().get(&root, &early));
    assert!(r.ctx.deliver_events(&mut carry).await.unwrap().is_none());
    assert_eq!(carry.messages.len(), 1, "waits for the thread");

    // The agent replies there (tracking the thread); the waiting reply now routes to it.
    e.ctx(Some("agent-1"))
        .ctx
        .triage(args(&["say", "Looking"]))
        .await
        .unwrap();
    e.dm()
        .agents
        .iter_mut()
        .for_each(|a| a["status"] = json!("idle"));
    let report = r.ctx.deliver_events(&mut carry).await.unwrap().unwrap();
    assert_eq!(report, vec![format!("woke agent-1 (thread:{root})")]);
    assert!(carry.is_empty());
    let steer = &e.dm().of_type("send_agent_message_request")[0];
    assert_eq!(steer["agentId"], "agent-1");
    assert!(steer["text"].as_str().unwrap().contains("Only on Windows"));
    assert_eq!(e.state()["ledger"][&root]["threadCursor"], early.as_str());

    // A stranger in the thread is dropped.
    let other = e.d().say(&root, STRANGER, "me too");
    carry.push_message(e.d().get(&root, &other));
    assert!(r.ctx.deliver_events(&mut carry).await.unwrap().is_none());
    assert!(carry.is_empty());
    assert_eq!(channel_reads(&e), 0);
}

fn click(channel: &str, message: Value, user: &str, custom_id: &str) -> Value {
    json!({
        "id": "int-1", "token": "int-token", "type": 3, "channel_id": channel,
        "data": { "custom_id": custom_id, "component_type": 2 },
        "member": { "user": { "id": user, "username": name_of(user) } },
        "message": message,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_click_is_acked_recorded_on_the_card_and_routed_back() {
    let e = env().await;
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    let (root, m) = post(&e, "Ship it?");
    let r = e.ctx(None);
    let mut carry = Carry::default();
    carry.push_message(m);
    r.ctx.deliver_events(&mut carry).await.unwrap();
    e.ctx(Some("agent-1"))
        .ctx
        .triage(args(&["ask", "Ship it|Hold", "Which way?"]))
        .await
        .unwrap();
    let ask_id = e.state()["asks"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();

    // A click in another channel is another client's: not acked, not recorded.
    let card = e.d().get(&root, &ask_id);
    let mut elsewhere = click("777", card.clone(), PAZ, "ask:1");
    elsewhere["channel"] = json!({ "id": "777", "parent_id": "42" });
    assert!(r.ctx.on_interaction(&elsewhere).await.is_none());
    let mut foreign_thread = click("778", card.clone(), PAZ, "ask:1");
    foreign_thread["channel"] = json!({ "id": "778", "parent_id": "999" });
    assert!(r.ctx.on_interaction(&foreign_thread).await.is_none());
    assert!(e.d().calls_to("POST", "/interactions/").is_empty());
    assert_eq!(e.d().get(&root, &ask_id)["components"], card["components"]);

    // Someone off the allowlist: a private note, the ask stays open.
    assert!(r
        .ctx
        .on_interaction(&click(&root, card.clone(), STRANGER, "ask:1"))
        .await
        .is_none());
    let cb = e
        .d()
        .calls_to("POST", "/interactions/int-1/int-token/callback");
    assert_eq!(cb[0].1["type"], 4);
    assert_eq!(cb[0].1["data"]["flags"], 64);
    assert_eq!(e.d().get(&root, &ask_id)["components"], card["components"]);

    // paz: a deferred update at once, then the pick written onto the card.
    let a = r
        .ctx
        .on_interaction(&click(&root, card, PAZ, "ask:1"))
        .await
        .expect("an answer");
    let cb = e
        .d()
        .calls_to("POST", "/interactions/int-1/int-token/callback");
    assert_eq!(cb[1].1, json!({ "type": 6 }));
    let after = e.d().get(&root, &ask_id);
    let text = after.to_string();
    assert!(text.contains("\"ask:1:paz\""), "{text}");
    assert!(text.contains("👀 Seen"), "{text}");
    assert_eq!(a.label, "Hold");

    e.dm()
        .agents
        .iter_mut()
        .for_each(|a| a["status"] = json!("idle"));
    carry.push_answer(a);
    let report = r.ctx.deliver_events(&mut carry).await.unwrap().unwrap();
    assert_eq!(report, vec![format!("woke agent-1 (thread:{root})")]);
    let steer = &e.dm().of_type("send_agent_message_request")[0];
    assert!(steer["text"].as_str().unwrap().contains(&format!(
        "[answer to ask {ask_id} in thread {root}] paz picked 2 \"Hold\""
    )));
    assert_eq!(e.state()["asks"][&ask_id]["answered"], true);
    assert!(carry.is_empty());
    // The catch-up's answer read sees it answered and doesn't send it twice.
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.dm().of_type("send_agent_message_request").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn thread_updates_close_and_reopen_the_ledger_entry() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root post");
    e.dm().agent("owner-1", "idle");
    e.write_state(&json!({
        "cursor": root,
        "ledger": { &root: { "threadId": root, "repliedAt": "2026-12-05T09:00:00.000Z", "agentId": "owner-1", "threadCursor": root } },
        "agent": null,
    }));
    let r = e.ctx(None);
    let update = |archived: bool| json!({ "id": root, "parent_id": CHANNEL, "type": 11, "thread_metadata": { "archived": archived } });
    assert_eq!(
        r.ctx.on_thread_update(&update(true)).await.unwrap(),
        Some(format!("closed {root}"))
    );
    assert_eq!(e.state()["ledger"][&root]["closed"], true);
    let archived = e.dm().of_type("archive_agent_request");
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0]["agentId"], "owner-1");
    // Already closed (as `close` does it): nothing more.
    assert_eq!(r.ctx.on_thread_update(&update(true)).await.unwrap(), None);
    assert_eq!(
        r.ctx.on_thread_update(&update(false)).await.unwrap(),
        Some(format!("reopened {root}"))
    );
    assert_eq!(e.state()["ledger"][&root]["closed"], false);
    // Threads the ledger doesn't know are ignored.
    let other = json!({ "id": "42", "thread_metadata": { "archived": true } });
    assert_eq!(r.ctx.on_thread_update(&other).await.unwrap(), None);
}

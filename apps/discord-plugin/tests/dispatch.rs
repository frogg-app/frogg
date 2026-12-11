//! Dispatch against a mocked Discord and a mocked daemon.

mod common;

use common::*;
use serde_json::{json, Value};

#[tokio::test(flavor = "multi_thread")]
async fn new_post_spawns_a_triage_agent_and_commits() {
    let e = env().await;
    let post = e
        .d()
        .say(CHANNEL, PAZ, "The rail <@123> flickers\nmore detail");
    let bot = e.d().say(CHANNEL, BOT, "bot noise");
    let other = e.d().say(CHANNEL, STRANGER, "not allowed");

    let r = e.ctx(None);
    r.ctx.dispatch(false).await.unwrap();

    let creates = e.dm().of_type("create_agent_request");
    assert_eq!(creates.len(), 1);
    let c = &creates[0];
    assert_eq!(c["labels"], json!({ "role": "discord-triage" }));
    assert_eq!(c["config"]["provider"], "claude");
    assert_eq!(c["config"]["model"], "opus");
    assert_eq!(c["config"]["thinkingOptionId"], "low");
    assert_eq!(c["config"]["modeId"], "bypassPermissions");
    assert_eq!(c["config"]["providerAccountId"], "acct-paz");
    assert_eq!(c["config"]["cwd"], "/repo/triage");
    assert_eq!(c["config"]["title"], "DISCORD: The rail  flickers");
    assert!(c.get("workspaceId").is_none());
    let prompt = c["initialPrompt"].as_str().unwrap();
    assert!(prompt.starts_with("Act as the discord-triage agent"));
    assert!(prompt.contains("You own 1 new #frogg-app post(s)"));
    assert!(prompt.contains(&format!(
        "[post {post}] paz 10:20 UTC:\n  The rail <@123> flickers\n  more detail"
    )));
    assert!(prompt.ends_with("🤔 is already set."));

    // The shared workspace is remembered and titled.
    let titles = e.dm().of_type("workspace.title.set.request");
    assert_eq!(titles[0]["title"], "Discord triage");
    let s = e.state();
    assert_eq!(s["workspaceId"], titles[0]["workspaceId"]);
    assert_eq!(s["ledger"][&post]["agentId"], "agent-1");
    assert_eq!(s["ledger"][&post]["open"], true);
    assert_eq!(s["ledger"][&post]["authorId"], PAZ);
    assert_eq!(
        s["cursor"],
        other.as_str(),
        "the cursor passes bots and strangers too"
    );
    assert_eq!(
        s["current"]["agent-1"],
        json!({ "root": post, "item": post, "inThread": false })
    );
    assert_eq!(s["items"][&post]["root"], post.as_str());
    assert!(s["ledger"].get(&bot).is_none());
    assert_eq!(e.d().my_reacts(CHANNEL, &post), vec!["🤔"]);
    assert!(r
        .lines()
        .iter()
        .any(|l| l.contains("spawned agent-1 (post:501)")));

    // Nothing new: a second run delivers nothing.
    let r2 = e.ctx(None);
    r2.ctx.dispatch(false).await.unwrap();
    assert_eq!(e.dm().of_type("create_agent_request").len(), 1);
    assert!(r2.lines().iter().any(|l| l == "nothing new"));
}

#[tokio::test(flavor = "multi_thread")]
async fn follow_up_post_steers_the_busy_agent_and_marks_seen() {
    let e = env().await;
    let first = e.d().say(CHANNEL, PAZ, "First");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let second = e.d().say(CHANNEL, PAZ, "And another thing");
    let r = e.ctx(None);
    r.ctx.dispatch(false).await.unwrap();

    let steers = e.dm().of_type("send_agent_message_request");
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0]["agentId"], "agent-1");
    assert_eq!(steers[0]["activeTurnBehavior"], "steer");
    let text = steers[0]["text"].as_str().unwrap();
    assert!(text.starts_with("New messages in your #frogg-app thread(s)."));
    assert!(text.contains(&format!("[post {second}]")));
    // A busy agent: 👀, not 🤔.
    assert_eq!(e.d().my_reacts(CHANNEL, &second), vec!["👀"]);
    let s = e.state();
    assert_eq!(s["ledger"][&second]["agentId"], "agent-1");
    assert_eq!(s["ledger"][&first]["agentId"], "agent-1");
    assert!(r.lines().iter().any(|l| l.starts_with("steered agent-1")));
}

fn tracked_state(root: &str, agent: &str) -> Value {
    json!({
        "cursor": root,
        "ledger": { root: { "threadId": root, "repliedAt": "2026-12-05T09:00:00.000Z", "agentId": agent, "threadCursor": root } },
        "agent": null,
        "reacts": { "legacy": "working" },
        "workspaceId": "wks_triage",
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn thread_reply_wakes_its_idle_owner() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root post");
    {
        let mut d = e.d();
        let ch = d.channel(&root);
        ch.thread = true;
        ch.name = "Root post".into();
    }
    let reply = e.d().say(&root, PAZ, "Still broken");
    e.d().say(&root, STRANGER, "me too");
    e.dm().agent("owner-1", "idle");
    e.write_state(&tracked_state(&root, "owner-1"));

    let r = e.ctx(None);
    r.ctx.dispatch(false).await.unwrap();
    let steers = e.dm().of_type("send_agent_message_request");
    assert_eq!(steers.len(), 1);
    assert!(steers[0]["text"]
        .as_str()
        .unwrap()
        .contains(&format!("[reply {reply} in thread {root}] paz")));
    assert!(!steers[0]["text"].as_str().unwrap().contains("me too"));
    assert_eq!(e.d().my_reacts(&root, &reply), vec!["🤔"]);
    let s = e.state();
    assert_eq!(s["ledger"][&root]["threadCursor"], reply.as_str());
    assert_eq!(
        s["current"]["owner-1"],
        json!({ "root": root, "item": reply, "inThread": true })
    );
    assert_eq!(
        s["reacts"],
        json!({ "legacy": "working" }),
        "unknown keys survive"
    );
    assert!(r.lines().iter().any(|l| l.starts_with("woke owner-1")));
    // The idle agent was reaped after the run... but it was just woken (now running), so kept.
    assert!(e.dm().get("owner-1").unwrap()["archivedAt"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn thread_with_no_live_owner_gets_a_new_agent_in_the_shared_workspace() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root post");
    {
        let mut d = e.d();
        let ch = d.channel(&root);
        ch.thread = true;
        ch.name = "Rail flicker".into();
    }
    let reply = e.d().say(&root, PAZ, "ping");
    e.write_state(&tracked_state(&root, "gone-agent"));
    e.ctx(None).ctx.dispatch(false).await.unwrap();

    let c = &e.dm().of_type("create_agent_request")[0];
    assert_eq!(c["workspaceId"], "wks_triage");
    assert_eq!(c["config"]["title"], "DISCORD: Rail flicker");
    assert!(c["initialPrompt"]
        .as_str()
        .unwrap()
        .contains("You now own an existing #frogg-app thread"));
    let s = e.state();
    assert_eq!(s["ledger"][&root]["agentId"], "agent-1");
    assert_eq!(s["ledger"][&root]["threadCursor"], reply.as_str());
    assert!(e.dm().of_type("workspace.title.set.request").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn archived_workspace_falls_back_to_a_new_one() {
    let e = env().await;
    e.d().say(CHANNEL, PAZ, "hello");
    e.write_state(
        &json!({ "cursor": null, "ledger": {}, "agent": null, "workspaceId": "wks_old" }),
    );
    // A first run reads only the latest page, so seed a cursor below the post.
    let mut s = e.state();
    s["cursor"] = json!("1");
    e.write_state(&s);
    e.dm().fail_workspace = Some("wks_old".into());
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let creates = e.dm().of_type("create_agent_request");
    assert_eq!(creates.len(), 2);
    assert!(creates[1].get("workspaceId").is_none());
    assert_eq!(e.state()["workspaceId"], "wks_1");
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_steer_spawns_instead() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root");
    e.d().channel(&root).thread = true;
    e.d().say(&root, PAZ, "reply");
    e.dm().agent("owner-1", "running");
    e.dm().fail_steer = true;
    e.write_state(&tracked_state(&root, "owner-1"));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.dm().of_type("create_agent_request").len(), 1);
    assert_eq!(e.state()["ledger"][&root]["agentId"], "agent-1");
}

#[tokio::test(flavor = "multi_thread")]
async fn context_replies_ride_with_their_post_or_wait() {
    let e = env().await;
    let post = e.d().say(CHANNEL, PAZ, "Question");
    let ctx_id = e.d().id();
    let mut m = msg(&ctx_id, CHANNEL, PAZ, "replying to a person");
    m["referenced_message"] = msg(&post, CHANNEL, PAZ, "Question");
    m["message_reference"] = json!({ "message_id": post });
    e.d().channel(CHANNEL).messages.push(m);
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let c = &e.dm().of_type("create_agent_request")[0];
    assert!(c["initialPrompt"]
        .as_str()
        .unwrap()
        .contains(&format!("[context {ctx_id}, replying to paz]")));
    let s = e.state();
    assert_eq!(s["ledger"][&ctx_id]["status"], "skip");
    assert_eq!(s["cursor"], ctx_id.as_str());

    // A context reply with nothing to ride with is held: the cursor stops before it.
    let e = env().await;
    let lone = e.d().id();
    let mut m = msg(&lone, CHANNEL, PAZ, "reply to an old message");
    m["referenced_message"] = msg("42", CHANNEL, STRANGER, "old");
    e.d().channel(CHANNEL).messages.push(m);
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.state()["cursor"], "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn dry_run_changes_nothing() {
    let e = env().await;
    e.d().say(CHANNEL, PAZ, "hi");
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    let r = e.ctx(None);
    r.ctx.dispatch(true).await.unwrap();
    assert!(r.lines()[0].starts_with("post:501: new agent\n[post "));
    assert!(e.dm().of_type("create_agent_request").is_empty());
    assert_eq!(e.state()["cursor"], "1");
}

#[tokio::test(flavor = "multi_thread")]
async fn sweep_archives_closed_threads_and_reap_archives_idle_triage_agents() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root");
    {
        let mut d = e.d();
        let ch = d.channel(&root);
        ch.thread = true;
        ch.archived = true;
    }
    {
        let mut d = e.dm();
        d.agent("owner-1", "idle");
        d.agent("other", "idle")["labels"] = json!({});
        d.agent("busy", "running");
        d.workspaces = vec![
            json!({ "id": "wks_triage", "workspaceDirectory": "/repo/triage", "archivedAt": null }),
            json!({ "id": "wks_stale", "workspaceDirectory": "/repo/triage", "archivedAt": null }),
            json!({ "id": "wks_elsewhere", "workspaceDirectory": "/else", "archivedAt": null }),
        ];
    }
    e.write_state(&tracked_state(&root, "owner-1"));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let s = e.state();
    assert_eq!(s["ledger"][&root]["closed"], true);
    let d = e.dm();
    assert!(!d.get("owner-1").unwrap()["archivedAt"].is_null());
    assert!(
        d.get("other").unwrap()["archivedAt"].is_null(),
        "not a triage agent"
    );
    assert!(d.get("busy").unwrap()["archivedAt"].is_null());
    let archived: Vec<Value> = d.of_type("archive_workspace_request");
    // wks_triage is kept (shared), and the busy agent sits in wks_triage too.
    assert_eq!(archived.len(), 1);
    assert_eq!(archived[0]["workspaceId"], "wks_stale");
}

#[tokio::test(flavor = "multi_thread")]
async fn reopened_threads_are_tracked_again() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root");
    e.d().channel(&root).thread = true;
    let mut s = tracked_state(&root, "owner-1");
    s["ledger"][&root]["closed"] = json!(true);
    s["ledger"][&root]["repliedAt"] = json!(frogg_discord::state::now_iso());
    e.write_state(&s);
    e.dm().agent("owner-1", "idle");
    let reply = e.d().say(&root, PAZ, "reopening");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let s = e.state();
    assert_eq!(s["ledger"][&root]["closed"], false);
    assert_eq!(s["ledger"][&root]["threadCursor"], reply.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn legacy_sent_list_is_migrated_into_cursors() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root");
    e.d().channel(&root).thread = true;
    let a = e.d().say(&root, PAZ, "one");
    let b = e.d().say(&root, PAZ, "two");
    let mut s = tracked_state(&root, "owner-1");
    s["sent"] = json!([a]);
    s["pulled"] = json!([]);
    e.write_state(&s);
    e.dm().agent("owner-1", "idle");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let st = e.dm().of_type("send_agent_message_request");
    let text = st[0]["text"].as_str().unwrap();
    assert!(!text.contains(&format!("[reply {a} ")), "already delivered");
    assert!(text.contains(&format!("[reply {b} ")));
    let s = e.state();
    assert!(s.get("sent").is_none() && s.get("pulled").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_dispatches_deliver_once() {
    let e = env().await;
    e.d().say(CHANNEL, PAZ, "once");
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    let (r1, r2) = (e.ctx(None), e.ctx(None));
    let (a, b) = tokio::join!(r1.ctx.dispatch(false), r2.ctx.dispatch(false));
    a.unwrap();
    b.unwrap();
    assert_eq!(e.dm().of_type("create_agent_request").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn screenshots_go_in_as_images() {
    let e = env().await;
    let id = e.d().id();
    let mut m = msg(&id, CHANNEL, PAZ, "see screenshot");
    let api = e.settings.api_base.clone();
    m["attachments"] =
        json!([{ "filename": "shot one.png", "url": format!("{api}/files/shot.png") }]);
    {
        let mut d = e.d();
        d.files.insert("shot.png".into(), vec![137, 80, 78, 71]);
        d.channel(CHANNEL).messages.push(m);
    }
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let c = &e.dm().of_type("create_agent_request")[0];
    assert_eq!(c["images"][0]["mimeType"], "image/png");
    assert_eq!(c["images"][0]["data"], "iVBORw==");
    let saved = e
        .state_dir()
        .join("attachments")
        .join(&id)
        .join("shot_one.png");
    assert!(saved.exists());
    assert!(c["initialPrompt"]
        .as_str()
        .unwrap()
        .contains(&format!("image: {}", saved.display())));
}

#[tokio::test(flavor = "multi_thread")]
async fn held_thread_gets_a_durable_check_back() {
    let e = env().await;
    e.dm().agent("agent-1", "idle");
    e.write_state(&json!({
        "cursor": null,
        "ledger": {
            "900": { "status": "in-progress", "at": "2020-01-01T00:00:00.000Z", "agentId": "agent-1" },
            "901": { "status": "in-progress", "at": "2099-01-01T00:00:00.000Z", "agentId": "agent-1" }
        }
    }));
    let r = e.ctx(None);
    r.ctx.dispatch(false).await.unwrap();
    let steers = e.dm().of_type("send_agent_message_request");
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0]["agentId"], "agent-1");
    let text = steers[0]["text"].as_str().unwrap();
    assert!(text.contains("triage say --item 900"));
    let st = e.state();
    assert_eq!(st["ledger"]["900"]["checkBacks"], 1);
    assert!(st["ledger"]["900"]["checkedAt"].is_string());

    // Checked just now: not again on the next pass.
    r.ctx.dispatch(false).await.unwrap();
    assert_eq!(e.dm().of_type("send_agent_message_request").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn reap_keeps_an_idle_parent_whose_worker_is_running() {
    let e = env().await;
    {
        let mut d = e.dm();
        d.agent("parent", "idle");
        d.agent("worker", "running")["labels"] = json!({ "frogg.parent-agent-id": "parent" });
        d.agent("lonely", "idle");
    }
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let d = e.dm();
    assert!(d.get("parent").unwrap()["archivedAt"].is_null());
    assert!(!d.get("lonely").unwrap()["archivedAt"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn watchdog_wakes_a_silent_owner_once() {
    let e = env().await;
    let post = e.d().say(CHANNEL, PAZ, "Please fix");
    {
        let mut d = e.d();
        let ch = d.channel(&post);
        ch.thread = true;
    }
    {
        let mut d = e.dm();
        d.agent("quiet", "idle");
        d.agent("busy", "running");
    }
    let held = "9001";
    e.write_state(&json!({
        "cursor": post,
        "ledger": {
            post.clone(): { "open": true, "agentId": "quiet", "threadId": post, "authorId": PAZ },
            held: { "open": true, "agentId": "busy" }
        },
        "agent": null
    }));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let steers = e.dm().of_type("send_agent_message_request");
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0]["agentId"], "quiet");
    assert!(steers[0]["text"]
        .as_str()
        .unwrap()
        .starts_with("[watchdog]"));
    let notes = e
        .d()
        .calls_to("POST", &format!("/channels/{post}/messages"));
    assert_eq!(notes.len(), 1);
    assert!(notes[0].1["content"]
        .as_str()
        .unwrap()
        .contains("stopped before replying"));
    let s = e.state();
    assert!(s["ledger"][&post]["watchdogAt"].is_string());
    assert!(s["ledger"][held].get("watchdogAt").is_none());
    // Fires once.
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.dm().of_type("send_agent_message_request").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_reply_supersedes_open_ask_buttons() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root post");
    e.d().channel(&root).thread = true;
    let ask = e.d().say(&root, BOT, "Pick one");
    e.d().find(&root, &ask).unwrap()["components"] = json!([{ "type": 1, "components": [
        { "type": 2, "style": 2, "label": "A", "custom_id": "ask:0" },
        { "type": 2, "style": 2, "label": "B", "custom_id": "ask:1" }
    ]}]);
    e.d().say(&root, PAZ, "Neither, do C");
    e.dm().agent("owner-1", "idle");
    let mut s = tracked_state(&root, "owner-1");
    s["asks"] = json!({ ask.clone(): {
        "rootId": root, "threadId": root, "options": [{ "label": "A" }, { "label": "B" }],
        "buttons": true, "at": "2026-12-10T00:00:00.000Z"
    }});
    e.write_state(&s);
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let m = e.d().get(&root, &ask);
    assert_eq!(m["components"][0]["components"][0]["disabled"], true);
    assert_eq!(m["components"][0]["components"][1]["disabled"], true);
    assert_eq!(e.state()["asks"][&ask]["answered"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn relayed_authors_are_stamped_per_run_when_the_daemon_supports_it() {
    let mut e = env().await;
    e.settings.allowed.push(STRANGER.into());
    e.dm().features = json!({ "messageOnBehalfOf": true });
    let post = e.d().say(CHANNEL, PAZ, "New thing");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let c = &e.dm().of_type("create_agent_request")[0];
    assert_eq!(c["onBehalfOf"]["source"], "discord");
    assert_eq!(c["onBehalfOf"]["externalId"], PAZ);
    let _ = post;

    let root = e.d().say(CHANNEL, PAZ, "Root post");
    e.d().channel(&root).thread = true;
    e.d().say(&root, PAZ, "first");
    e.d().say(&root, STRANGER, "second");
    e.dm().agent("owner-1", "idle");
    let mut s = e.state();
    s["ledger"][&root] = json!({ "threadId": root, "repliedAt": "2026-12-05T09:00:00.000Z", "agentId": "owner-1", "threadCursor": root });
    s["cursor"] = json!(root);
    e.write_state(&s);
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let steers: Vec<Value> = e
        .dm()
        .of_type("send_agent_message_request")
        .into_iter()
        .filter(|r| r["agentId"] == "owner-1")
        .collect();
    assert_eq!(steers.len(), 2);
    assert_eq!(steers[0]["onBehalfOf"]["externalId"], PAZ);
    assert_eq!(steers[1]["onBehalfOf"]["externalId"], STRANGER);
    assert!(steers[0]["text"]
        .as_str()
        .unwrap()
        .starts_with("New messages"));
    assert!(steers[1]["text"]
        .as_str()
        .unwrap()
        .ends_with("is already set."));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_stamp_without_the_daemon_feature() {
    let e = env().await;
    e.d().say(CHANNEL, PAZ, "New thing");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert!(e.dm().of_type("create_agent_request")[0]
        .get("onBehalfOf")
        .is_none());
}

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "init.defaultBranch=main",
        ])
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn repo_refresh_checks_out_the_latest_branch_before_booting_an_agent() {
    let mut e = env().await;
    let origin = e.dir.path().join("origin");
    let checkout = e.dir.path().join("checkout");
    std::fs::create_dir_all(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    git(&origin, &["commit", "-q", "--allow-empty", "-m", "one"]);
    git(
        e.dir.path(),
        &["clone", "-q", origin.to_str().unwrap(), "checkout"],
    );
    git(&origin, &["commit", "-q", "--allow-empty", "-m", "two"]);
    let latest = git(&origin, &["rev-parse", "HEAD"]);
    assert_ne!(git(&checkout, &["rev-parse", "HEAD"]), latest);

    e.settings.repo = checkout.to_string_lossy().into_owned();
    e.settings.repo_refresh = Some("main".into());
    e.d().say(CHANNEL, PAZ, "New thing");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), latest);
    assert_eq!(e.dm().of_type("create_agent_request").len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn repo_refresh_is_off_by_default_and_a_failure_does_not_block_delivery() {
    let mut e = env().await;
    assert!(e.settings.repo_refresh.is_none());
    e.settings.repo_refresh = Some("main".into()); // /repo/triage does not exist
    e.d().say(CHANNEL, PAZ, "New thing");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.dm().of_type("create_agent_request").len(), 1);
}

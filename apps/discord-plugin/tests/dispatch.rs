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
    assert_eq!(
        c["labels"],
        json!({ "role": "discord-triage", "frogg.createdBy": "plugin:frogg.discord" })
    );
    assert_eq!(c["config"]["provider"], "claude");
    assert_eq!(c["config"]["model"], "opus");
    assert_eq!(c["config"]["thinkingOptionId"], "low");
    assert_eq!(c["config"]["modeId"], "bypassPermissions");
    assert_eq!(c["config"]["providerAccountId"], "acct-paz");
    assert_eq!(c["config"]["cwd"], "/repo/triage");
    assert_eq!(c["config"]["title"], "Discord: The rail  flickers");
    assert!(c.get("workspaceId").is_none());
    let prompt = c["initialPrompt"].as_str().unwrap();
    // The mock has no `/users/@me`, so the bot goes by the fallback name.
    assert!(prompt.starts_with("Act as Discord, this Discord channel's agent."));
    assert!(prompt.contains("You own 1 new post(s)"));
    assert!(prompt.contains(&format!(
        "[post {post}] paz 10:20 UTC:\n  The rail <@123> flickers\n  more detail"
    )));
    assert!(prompt.ends_with("🤔 is already set."));

    // The shared workspace is remembered and titled.
    let titles = e.dm().of_type("workspace.title.set.request");
    assert_eq!(titles[0]["title"], "Discord");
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
    assert!(text.starts_with("New messages in your Discord thread(s)."));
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
    assert_eq!(c["config"]["title"], "Discord: Rail flicker");
    assert!(c["initialPrompt"]
        .as_str()
        .unwrap()
        .contains("You now own an existing thread"));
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
async fn new_post_over_the_cap_queues_then_dispatches_when_a_slot_frees() {
    let e = env().await;
    for id in ["busy-1", "busy-2", "busy-3"] {
        e.dm().agent(id, "running");
    }
    let post = e.d().say(CHANNEL, PAZ, "Queued please");

    let r = e.ctx(None);
    r.ctx.dispatch(false).await.unwrap();
    assert!(e.dm().of_type("create_agent_request").is_empty());
    assert_eq!(e.d().my_reacts(CHANNEL, &post), vec!["👀", "⏳"]);
    let s = e.state();
    assert_eq!(s["queued"], json!([post]));
    assert!(s["ledger"].get(&post).is_none());
    assert!(
        s["cursor"].is_null(),
        "the cursor stays before a queued post"
    );
    assert!(r.lines().iter().any(|l| l.contains("queued (post:")));

    // Still full: nothing is spawned and ⏳ is not set twice.
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert!(e.dm().of_type("create_agent_request").is_empty());
    assert_eq!(e.d().my_reacts(CHANNEL, &post), vec!["👀", "⏳"]);

    // A triage agent finishes: the queued post is dispatched, ⏳ gives way to 🤔.
    e.dm().agents[0]["status"] = json!("idle");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.dm().of_type("create_agent_request").len(), 1);
    assert_eq!(e.d().my_reacts(CHANNEL, &post), vec!["🤔"]);
    let s = e.state();
    assert!(s.get("queued").is_none());
    assert_eq!(s["cursor"], post.as_str());
    assert_eq!(s["ledger"][&post]["open"], true);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_post_and_its_authors_later_post_go_to_one_agent() {
    let mut e = env().await;
    e.settings.max_agents = 1;
    e.dm().agent("busy-1", "running");
    let a = e.d().say(CHANNEL, PAZ, "First");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.state()["queued"], json!([a]));

    // A slot frees: the queued post and the author's later one boot one agent together.
    e.dm().agents[0]["status"] = json!("idle");
    let b = e.d().say(CHANNEL, PAZ, "Second");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let creates = e.dm().of_type("create_agent_request");
    assert_eq!(creates.len(), 1, "one slot: one agent");
    let prompt = creates[0]["initialPrompt"].as_str().unwrap();
    assert!(prompt.contains(&format!("[post {a}]")));
    assert!(prompt.contains(&format!("[post {b}]")));
    assert_eq!(e.d().my_reacts(CHANNEL, &a), vec!["👀"], "⏳ is cleared");
    assert_eq!(e.d().my_reacts(CHANNEL, &b), vec!["🤔"]);
    assert!(e.state().get("queued").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn replies_to_a_live_owner_are_not_capped() {
    let e = env().await;
    let root = e.d().say(CHANNEL, PAZ, "Root post");
    {
        let mut d = e.d();
        let ch = d.channel(&root);
        ch.thread = true;
        ch.name = "Root post".into();
    }
    let reply = e.d().say(&root, PAZ, "More info");
    e.dm().agent("owner-1", "running");
    for id in ["busy-1", "busy-2"] {
        e.dm().agent(id, "running");
    }
    e.write_state(&tracked_state(&root, "owner-1"));

    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let steers = e.dm().of_type("send_agent_message_request");
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0]["agentId"], "owner-1");
    assert_eq!(e.d().my_reacts(&root, &reply), vec!["👀"]);
    assert!(e.state().get("queued").is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn project_rules_lead_a_new_agents_prompt() {
    let mut e = env().await;
    e.settings.projects = vec![
        frogg_discord::config::ProjectConfig {
            name: "frogg".into(),
            repo: Some("/repo/frogg".into()),
            channel_ids: vec![CHANNEL.into()],
            rules: Some("Every report gets a GitHub issue; dedupe first.".into()),
            channels: Vec::new(),
        },
        frogg_discord::config::ProjectConfig {
            name: "other".into(),
            repo: None,
            channel_ids: vec!["999".into()],
            rules: Some("not these".into()),
            channels: Vec::new(),
        },
    ];
    e.d().say(CHANNEL, PAZ, "crash on launch");
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let c = &e.dm().of_type("create_agent_request")[0];
    let prompt = c["initialPrompt"].as_str().unwrap();
    assert!(prompt.starts_with("Project rules"));
    assert!(prompt.contains("Every report gets a GitHub issue; dedupe first."));
    assert!(!prompt.contains("not these"));
    assert!(prompt.contains("Act as Discord, this Discord channel's agent."));
    // The agent is told which lane it serves.
    assert_eq!(c["env"]["FROGG_DISCORD_LANE"], CHANNEL);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_lane_dispatches_with_its_own_channel_repo_rules_and_state() {
    use frogg_discord::config::{ChannelRef, Lane, PluginConfig, ProjectConfig, Settings};
    let e = env().await;
    let cfg: PluginConfig = serde_json::from_value(json!({
        "channelId": CHANNEL,
        "servers": [{ "id": "s1", "name": "One" }, { "id": "s2", "name": "Two", "botToken": "tok2" }],
    }))
    .unwrap();
    let mut s = e.settings.clone();
    let mut resolved = Settings::resolve(&cfg);
    resolved.servers[1].allowed = vec![PAZ.into()];
    s.servers = resolved.servers;
    s.projects = vec![ProjectConfig {
        name: "web".into(),
        repo: Some("/repo/web".into()),
        channels: vec![ChannelRef {
            server: "s2".into(),
            id: "555".into(),
        }],
        rules: Some("Web rules".into()),
        ..Default::default()
    }];
    let lane = Lane {
        server: "s2".into(),
        channel: "555".into(),
        project: Some("web".into()),
        primary: false,
    };
    s.lanes = vec![lane.clone()];
    let ls = s.for_lane(&lane);
    assert_eq!(ls.token.as_deref(), Some("tok2"));
    e.d().say("555", PAZ, "site is down");
    e.d().say(CHANNEL, PAZ, "not this lane");
    let dir = frogg_discord::config::lane_dir(&e.state_dir(), &lane);
    let mut ctx = frogg_discord::ctx::Ctx::new(ls, frogg_discord::state::Store::new(&dir), None);
    ctx.typing = frogg_discord::ctx::Typing::Record;
    ctx.out = frogg_discord::ctx::Out::Capture(Default::default());
    ctx.dispatch(false).await.unwrap();
    let creates = e.dm().of_type("create_agent_request");
    assert_eq!(creates.len(), 1);
    let c = &creates[0];
    assert_eq!(c["config"]["cwd"], "/repo/web");
    assert_eq!(c["env"]["FROGG_DISCORD_LANE"], "555");
    let prompt = c["initialPrompt"].as_str().unwrap();
    assert!(prompt.starts_with("Project rules"));
    assert!(prompt.contains("Web rules"));
    assert!(prompt.contains("site is down"));
    assert!(!prompt.contains("not this lane"));
    assert!(dir.join("state.json").is_file());
    assert!(!e.state_dir().join("state.json").exists());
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

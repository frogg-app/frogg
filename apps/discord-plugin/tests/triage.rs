//! The agent-facing `triage` verbs and the lower-level commands, against the mocks.

mod common;

use common::*;
use serde_json::{json, Value};

/// A post delivered to agent A by dispatch: open, A's current item.
async fn delivered(e: &Env) -> String {
    let post = e.d().say(CHANNEL, PAZ, "Rail flickers on resize\nsteps…");
    e.write_state(&json!({ "cursor": "1", "ledger": {}, "agent": null }));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    post
}

fn args(s: &[&str]) -> Vec<String> {
    s.iter().map(|x| x.to_string()).collect()
}

fn card_of(m: &Value) -> &Value {
    &m["components"][0]
}

#[tokio::test(flavor = "multi_thread")]
async fn done_opens_the_thread_posts_a_done_card_and_settles() {
    let e = env().await;
    let post = delivered(&e).await;
    let r = e.ctx(Some("agent-1"));
    r.stdin("Fixed the flicker\nIt was the resize observer.\n---\nShips in the next beta.");
    r.ctx
        .triage(args(&[
            "done",
            "-",
            "--field",
            "Commit=abcdef1234",
            "--field",
            "PR=#7",
            "--field",
            "Build=https://ci.example/1",
            "--title",
            "Rail flicker",
        ]))
        .await
        .unwrap();

    // The thread is opened off the post with --title, and the session takes its name.
    let threads = e.d().calls_to(
        "POST",
        &format!("/channels/{CHANNEL}/messages/{post}/threads"),
    );
    assert_eq!(
        threads[0].1,
        json!({ "name": "Rail flicker", "auto_archive_duration": 10080 })
    );
    let renames = e.dm().of_type("update_agent_request");
    assert_eq!(renames[0]["agentId"], "agent-1");
    assert_eq!(renames[0]["name"], "DISCORD: Rail flicker");

    let d = e.d();
    let m = d.channels[&post].messages.last().unwrap().clone();
    assert_eq!(m["flags"], 32768);
    let c = card_of(&m);
    assert_eq!(c["type"], 17);
    assert_eq!(c["accent_color"], 0x3ba55c);
    let head = c["components"][0]["content"].as_str().unwrap();
    assert!(head.starts_with("### ✅ Fixed the flicker\n-# Done · <t:"));
    assert_eq!(c["components"][2]["content"], "It was the resize observer.");
    assert_eq!(c["components"][4]["content"], "Ships in the next beta.");
    let row = c["components"].as_array().unwrap().last().unwrap();
    assert_eq!(row["components"][0]["label"], "Open in Frogg");
    assert_eq!(
        row["components"][0]["url"],
        "https://frogg.app/open/h/srv-test/agent/agent-1"
    );
    assert_eq!(row["components"][1]["url"], "https://ci.example/1");
    assert!(
        d.my_reacts(CHANNEL, &post).is_empty(),
        "the outcome card replaces the react"
    );
    drop(d);

    let s = e.state();
    assert_eq!(s["ledger"][&post]["status"], "done");
    assert_eq!(s["ledger"][&post]["threadId"], post.as_str());
    assert!(s["ledger"][&post].get("open").is_none());
    assert!(s["ledger"][&post]["repliedAt"].is_string());
    assert_eq!(r.lines(), vec![post.clone()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn say_edits_its_progress_card_and_done_keeps_the_log() {
    let e = env().await;
    let post = delivered(&e).await;
    let r = e.ctx(Some("agent-1"));
    r.ctx
        .triage(args(&["say", "Reproducing it"]))
        .await
        .unwrap();
    let first = e.state()["progressCard"][&post]
        .as_str()
        .unwrap()
        .to_owned();
    r.ctx
        .triage(args(&["say", "Found the cause"]))
        .await
        .unwrap();
    let s = e.state();
    assert_eq!(s["progressCard"][&post], first.as_str(), "edited in place");
    assert_eq!(
        s["progressLog"][&post],
        json!(["Reproducing it", "Found the cause"])
    );
    let m = e.d().get(&post, &first);
    let parts = &card_of(&m)["components"];
    assert!(parts[0]["content"]
        .as_str()
        .unwrap()
        .starts_with("### 🛠️ Found the cause"));
    assert_eq!(parts[2]["content"], "-# ✓ Reproducing it");
    // The status follows the interim reply: a card carries it in its subtitle.
    assert_eq!(
        s["statusOn"][&post],
        json!({ "channelId": post, "msgId": first })
    );
    assert!(parts[0]["content"]
        .as_str()
        .unwrap()
        .contains("-# 🛠️ Working · <t:"));

    // Someone replies below the card: the next card is posted fresh and the old one goes.
    e.d().say(&post, PAZ, "any news?");
    r.ctx.triage(args(&["done", "All fixed"])).await.unwrap();
    let s = e.state();
    assert!(s["progressCard"].get(&post).is_none());
    assert!(
        e.d().get(&post, &first).is_null(),
        "stale progress card deleted"
    );
    let last = e.d().channels[&post].messages.last().unwrap().clone();
    let parts = &card_of(&last)["components"];
    assert!(parts[0]["content"]
        .as_str()
        .unwrap()
        .starts_with("### ✅ All fixed"));
    assert_eq!(
        parts[2]["content"],
        "-# ✓ Reproducing it\n-# ✓ Found the cause"
    );
    // The status had moved to the deleted card; done still settles the post.
    assert!(e.d().my_reacts(CHANNEL, &post).is_empty());
    assert!(e.state()["statusOn"].get(&post).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_posts_buttons_and_the_answer_is_routed_back() {
    let e = env().await;
    let post = delivered(&e).await;
    let r = e.ctx(Some("agent-1"));
    r.ctx
        .triage(args(&["ask", "Ship it|Hold|!Revert", "Which way?"]))
        .await
        .unwrap();
    let s = e.state();
    let (ask_id, ask) = s["asks"]
        .as_object()
        .unwrap()
        .iter()
        .next()
        .map(|(k, v)| (k.clone(), v.clone()))
        .unwrap();
    assert_eq!(ask["rootId"], post.as_str());
    assert_eq!(ask["buttons"], true);
    assert_eq!(
        ask["options"],
        json!([{ "label": "Ship it" }, { "label": "Hold" }, { "label": "Revert" }])
    );
    assert_eq!(s["ledger"][&post]["status"], "needs-user");
    let m = e.d().get(&post, &ask_id);
    let c = card_of(&m);
    assert_eq!(c["accent_color"], 0x5865f2);
    let row = c["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["type"] == 1)
        .unwrap()
        .clone();
    assert_eq!(row["components"][2]["style"], 4);
    assert_eq!(row["components"][0]["custom_id"], "ask:0");

    // The listener records the click on the message; the agent is idle by now.
    {
        let mut d = e.d();
        let m = d.find(&post, &ask_id).unwrap();
        let rows = m["components"][0]["components"].as_array_mut().unwrap();
        let row = rows.iter_mut().find(|x| x["type"] == 1).unwrap();
        row["components"][1]["custom_id"] = json!("ask:1:paz");
    }
    e.dm()
        .agents
        .iter_mut()
        .for_each(|a| a["status"] = json!("idle"));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    let steer = &e.dm().of_type("send_agent_message_request")[0];
    assert!(steer["text"].as_str().unwrap().contains(&format!(
        "[answer to ask {ask_id} in thread {post}] paz picked 2 \"Hold\""
    )));
    assert_eq!(e.state()["asks"][&ask_id]["answered"], true);
    let m = e.d().get(&post, &ask_id);
    assert!(card_of(&m)["components"][0]["content"]
        .as_str()
        .unwrap()
        .contains("-# 🤔 Thinking"));
}

#[tokio::test(flavor = "multi_thread")]
async fn ask_multi_is_a_dropdown_and_plain_ask_has_rows() {
    let e = env().await;
    let post = delivered(&e).await;
    let r = e.ctx(Some("agent-1"));
    r.ctx
        .triage(args(&["ask", "--multi", "--ask", "A|B|C", "Pick any"]))
        .await
        .unwrap();
    let m = e.d().channels[&post].messages.last().unwrap().clone();
    let dd = card_of(&m)["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["type"] == 1)
        .unwrap()
        .clone();
    assert_eq!(dd["components"][0]["type"], 3);
    assert_eq!(dd["components"][0]["max_values"], 3);

    r.ctx
        .triage(args(&["ask", "Yes|No", "--plain", "Plain question?"]))
        .await
        .unwrap();
    let m = e.d().channels[&post].messages.last().unwrap().clone();
    assert_eq!(m["content"], "Plain question?");
    assert_eq!(m["components"][0]["components"][1]["label"], "No");
}

#[tokio::test(flavor = "multi_thread")]
async fn phase_moves_the_single_react_and_writing_types() {
    let e = env().await;
    let post = delivered(&e).await;
    let r = e.ctx(Some("agent-1"));
    r.ctx.triage(args(&["phase", "reading"])).await.unwrap();
    assert_eq!(e.d().my_reacts(CHANNEL, &post), vec!["📖"]);
    r.ctx.triage(args(&["phase", "writing"])).await.unwrap();
    assert_eq!(e.d().my_reacts(CHANNEL, &post), vec!["✍️"]);
    let typing = e.state_dir().join("typing-agent-1.json");
    let t: Value = serde_json::from_str(&std::fs::read_to_string(&typing).unwrap()).unwrap();
    assert_eq!(
        t["channelId"], CHANNEL,
        "no thread yet: typing shows in the channel"
    );
    assert_eq!(
        e.state()["kinds"][&post],
        json!({ "kind": "writing", "channelId": CHANNEL })
    );
    assert_eq!(e.state()["ledger"][&post]["react"], "writing");
    r.ctx
        .triage(args(&["done", "--plain", "Done."]))
        .await
        .unwrap();
    assert!(!typing.exists(), "the reply stops typing");
    assert!(e.d().my_reacts(CHANNEL, &post).is_empty());
    let err = r.ctx.triage(args(&["phase", "dancing"])).await.unwrap_err();
    assert!(err.starts_with("react must be one of eyes, thinking"));
}

#[tokio::test(flavor = "multi_thread")]
async fn skip_hold_read_and_item_flags() {
    let e = env().await;
    let post = delivered(&e).await;
    let r = e.ctx(Some("agent-1"));
    r.ctx.triage(args(&["hold", "todo", "tmx1"])).await.unwrap();
    let s = e.state();
    assert_eq!(s["ledger"][&post]["status"], "in-progress");
    assert_eq!(s["ledger"][&post]["note"], "todo tmx1");
    r.ctx.triage(args(&["skip"])).await.unwrap();
    let s = e.state();
    assert_eq!(s["ledger"][&post]["status"], "skip");
    assert!(
        s["ledger"][&post].get("note").is_none(),
        "a new mark replaces the note"
    );
    assert!(e.d().my_reacts(CHANNEL, &post).is_empty());

    // read: the thread so far, oldest first.
    r.ctx
        .triage(args(&["done", "--plain", "Answer"]))
        .await
        .unwrap();
    let r2 = e.ctx(Some("agent-1"));
    r2.ctx.triage(args(&["read"])).await.unwrap();
    let lines: Vec<Value> = r2
        .lines()
        .iter()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.last().unwrap()["text"], "Answer");
    assert_eq!(lines.last().unwrap()["author"], "FroggBot");

    // Unknown flags fail rather than leak into the text; no current item needs --item.
    let err = r
        .ctx
        .triage(args(&["done", "--bogus", "x"]))
        .await
        .unwrap_err();
    assert_eq!(err, "triage done: unknown flag --bogus");
    let nobody = e.ctx(Some("agent-zzz"));
    assert_eq!(
        nobody.ctx.triage(args(&["done", "x"])).await.unwrap_err(),
        "no current item: pass --item <message id>"
    );
    nobody
        .ctx
        .triage(args(&["hold", "--item", &post]))
        .await
        .unwrap();
    assert_eq!(e.state()["ledger"][&post]["status"], "in-progress");
}

#[tokio::test(flavor = "multi_thread")]
async fn image_uploads_show_in_a_gallery_before_link_buttons() {
    let e = env().await;
    let post = delivered(&e).await;
    let shot = e.dir.path().join("shot.png");
    std::fs::write(&shot, [137, 80, 78, 71]).unwrap();
    let r = e.ctx(Some("agent-1"));
    r.ctx
        .triage(args(&[
            "done",
            "--image",
            shot.to_str().unwrap(),
            "--session",
            "Worker=agent-9",
            "Looks right now",
        ]))
        .await
        .unwrap();
    let m = e.d().channels[&post].messages.last().unwrap().clone();
    let parts = card_of(&m)["components"].as_array().unwrap().clone();
    let g = parts.iter().position(|p| p["type"] == 12).unwrap();
    assert_eq!(
        parts[g]["items"][0]["media"]["url"],
        "attachment://0-shot.png"
    );
    assert_eq!(parts[g + 1]["type"], 1);
    assert_eq!(parts[g + 1]["components"][1]["label"], "Worker");
    assert_eq!(e.d().uploads.len(), 1);
    let err = r
        .ctx
        .triage(args(&["say", "--image", "/nope.png", "x"]))
        .await
        .unwrap_err();
    assert_eq!(err, "--image: no file at /nope.png");
}

#[tokio::test(flavor = "multi_thread")]
async fn pull_mark_ack_status_link_close() {
    let e = env().await;
    let post = delivered(&e).await;
    // pull as the agent: its open posts.
    let r = e.ctx(Some("agent-1"));
    r.ctx.pull(vec!["--start".into()]).await.unwrap();
    let item: Value = serde_json::from_str(&r.lines()[0]).unwrap();
    assert_eq!(item["id"], post.as_str());
    assert_eq!(item["author"], "paz");
    assert_eq!(item["contextOnly"], false);
    assert_eq!(item["ledger"], Value::Null);
    assert_eq!(e.d().my_reacts(CHANNEL, &post), vec!["🤔"]);

    r.ctx.ack(None).unwrap();
    assert!(e.state()["ledger"][&post].get("open").is_none());
    // By hand, ack moves the cursor forward only.
    let hand = e.ctx(None);
    hand.ctx.ack(Some("1")).unwrap();
    assert_eq!(e.state()["cursor"], post.as_str());
    hand.ctx
        .mark(&post, "done", Some("by hand".into()))
        .unwrap();
    assert_eq!(e.state()["ledger"][&post]["note"], "by hand");
    assert!(hand.ctx.mark(&post, "nope", None).is_err());

    hand.ctx.status().unwrap();
    let st: Value = serde_json::from_str(&hand.lines()[0]).unwrap();
    assert_eq!(st["ledger"][&post]["status"], "done");
    let link = e.ctx(Some("agent-1"));
    link.ctx.println(link.ctx.session_link(None).unwrap());
    assert_eq!(
        link.lines()[0],
        "https://frogg.app/open/h/srv-test/agent/agent-1"
    );

    // close archives the thread and the (idle) agent.
    r.ctx
        .triage(args(&["done", "--plain", "ok"]))
        .await
        .unwrap();
    e.dm()
        .agents
        .iter_mut()
        .for_each(|a| a["status"] = json!("idle"));
    hand.ctx.close(&post).await.unwrap();
    assert!(e.d().channels[&post].archived);
    assert_eq!(e.state()["ledger"][&post]["closed"], true);
    assert!(!e.dm().get("agent-1").unwrap()["archivedAt"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn reply_in_thread_with_status_takes_over_the_react() {
    let e = env().await;
    let post = delivered(&e).await;
    let r = e.ctx(Some("agent-1"));
    r.ctx
        .triage(args(&["done", "--plain", "first answer"]))
        .await
        .unwrap();
    // A thread reply arrives and is delivered to the owner.
    let reply = e.d().say(&post, PAZ, "follow-up");
    e.dm()
        .agents
        .iter_mut()
        .for_each(|a| a["status"] = json!("idle"));
    e.ctx(None).ctx.dispatch(false).await.unwrap();
    assert_eq!(e.d().my_reacts(&post, &reply), vec!["🤔"]);
    r.ctx.triage(args(&["phase", "working"])).await.unwrap();
    assert_eq!(e.d().my_reacts(&post, &reply), vec!["🛠️"]);
    r.ctx
        .triage(args(&["say", "--plain", "on it"]))
        .await
        .unwrap();
    let interim = e.d().channels[&post].messages.last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(e.d().my_reacts(&post, &interim), vec!["🛠️"]);
    assert!(e.d().my_reacts(&post, &reply).is_empty());
    r.ctx
        .triage(args(&["done", "--plain", "fixed"]))
        .await
        .unwrap();
    assert!(e.d().my_reacts(&post, &interim).is_empty());
    assert!(e.d().my_reacts(&post, &reply).is_empty());
    assert!(e.state()["statusOn"].get(&reply).is_none());
    assert_eq!(e.state()["ledger"][&reply]["status"], "done");
}

#[tokio::test(flavor = "multi_thread")]
async fn config_shows_the_plugin_settings_file_in_use() {
    let e = env().await;
    let r = e.ctx(None);
    assert!(frogg_discord::cli::exec(&r.ctx, "config", vec![])
        .await
        .unwrap());
    let v: serde_json::Value = serde_json::from_str(&r.lines().join("\n")).unwrap();
    assert!(v.as_object().unwrap().contains_key("pluginSettings"));
    assert_eq!(v["botToken"], "set");
    assert!(v["repoRefresh"].is_null());
}

#[tokio::test(flavor = "multi_thread")]
async fn inline_image_paths_lift_unless_plain() {
    let e = env().await;
    let post = delivered(&e).await;
    let shot = e.dir.path().join("inline.png");
    std::fs::write(&shot, [137, 80, 78, 71]).unwrap();
    let p = shot.to_str().unwrap().to_owned();
    let r = e.ctx(Some("agent-1"));
    r.ctx
        .triage(args(&[
            "say",
            "--plain",
            "--card",
            "progress",
            &format!("See {p}"),
        ]))
        .await
        .unwrap();
    assert_eq!(e.d().uploads.len(), 0, "--plain keeps the path as text");
    let m = e.d().channels[&post].messages.last().unwrap().clone();
    assert!(m.to_string().contains("inline.png"));
    r.ctx
        .triage(args(&["done", &format!("See {p}")]))
        .await
        .unwrap();
    assert_eq!(e.d().uploads.len(), 1);
}

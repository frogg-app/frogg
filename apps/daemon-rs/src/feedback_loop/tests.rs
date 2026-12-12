//! Store conformance against the vendored Python tools, RPC routing/gating, needsCancel and
//! the server_info patch.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use frogg_protocol::feedback_loop::{self as fl, msg};
use serde_json::{json, Value};

use super::node_link::fake::FakeNode;
use super::rpc::{self, Conn};
use super::store::{Actor, ItemOp, Store};
use super::*;
use crate::auth::Role;

fn tmp() -> PathBuf {
    let d = std::env::temp_dir().join(format!("fl-t-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn python() -> bool {
    Command::new("python3")
        .arg("-c")
        .arg("1")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Python side: vendored tools in `dir/tools`, data in `dir/site`.
struct Py {
    tools: PathBuf,
    site: PathBuf,
}

impl Py {
    fn new(dir: &Path) -> Self {
        let tools = dir.join("tools");
        let site = dir.join("site");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::create_dir_all(&site).unwrap();
        for (rel, body) in ASSETS {
            if rel.ends_with(".py") {
                std::fs::write(
                    tools.join(rel),
                    body.replace("@VFL_ROOT@", &dir.display().to_string()),
                )
                .unwrap();
            }
        }
        Self { tools, site }
    }
    fn run(&self, script: &str, args: &[&str], reviewer: bool, stdin: Option<&str>) {
        use std::io::Write;
        let mut c = Command::new("python3");
        c.arg(self.tools.join(script))
            .args(args)
            .env("ITEMS_JSON", self.site.join("items.json"))
            .env("FEEDBACK_JSON", self.site.join("feedback.json"))
            .env_remove("FB_ACTOR")
            .env_remove("FB_META")
            .env_remove("FB_ACTOR_EMAIL")
            .env_remove("FROGG_AGENT_ID")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if reviewer {
            c.env("FB_ACTOR", "reviewer")
                .env("FB_ACTOR_EMAIL", "alice")
                .env(
                    "FB_META",
                    json!({"origin": "user", "author": "alice", "authorId": "alice", "via": "app"})
                        .to_string(),
                );
        }
        let mut ch = c.spawn().unwrap();
        if let Some(s) = stdin {
            ch.stdin.take().unwrap().write_all(s.as_bytes()).unwrap();
        } else {
            drop(ch.stdin.take());
        }
        let o = ch.wait_with_output().unwrap();
        assert!(
            o.status.success(),
            "{script} {args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    fn fid(&self) -> String {
        let v: Value =
            serde_json::from_slice(&std::fs::read(self.site.join("feedback.json")).unwrap())
                .unwrap();
        v["feedback"].as_array().unwrap().last().unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

/// Timestamps and random ids differ between runs; everything else must match byte for byte.
fn norm(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b).into_owned();
    let mut out = String::new();
    let mut rest = s.as_str();
    // ISO seconds timestamps → T
    while let Some(i) = rest.find("\"20") {
        out.push_str(&rest[..i]);
        let cand = &rest[i + 1..];
        if cand.len() >= 21
            && cand.as_bytes()[4] == b'-'
            && cand.as_bytes()[10] == b'T'
            && &cand[19..21] == "Z\""
        {
            out.push_str("\"T\"");
            rest = &cand[21..];
        } else {
            out.push('"');
            rest = cand;
        }
    }
    out.push_str(rest);
    // thread ids
    let mut o2 = String::new();
    let mut r = out.as_str();
    while let Some(i) = r.find("\"f") {
        o2.push_str(&r[..i]);
        let c = &r[i + 1..];
        if c.len() >= 10
            && c[1..9].bytes().all(|b| b.is_ascii_hexdigit())
            && c.as_bytes()[9] == b'"'
        {
            o2.push_str("\"FID\"");
            r = &c[10..];
        } else {
            o2.push('"');
            r = c;
        }
    }
    o2.push_str(r);
    o2
}

fn same(py: &Py, rs: &Store, step: &str) {
    for f in ["items.json", "feedback.json", "archive.json"] {
        let a = std::fs::read(py.site.join(f)).unwrap_or_default();
        let b = std::fs::read(rs.site.join(f)).unwrap_or_default();
        assert_eq!(norm(&a), norm(&b), "{f} differs after {step}");
    }
}

#[test]
fn store_matches_python_tools() {
    if !python() {
        eprintln!("python3 missing; skipping conformance");
        return;
    }
    let dp = tmp();
    let py = Py::new(&dp);
    let dr = tmp();
    let rs = Store::new(dr.join("site"));
    std::fs::create_dir_all(&rs.site).unwrap();
    let seed = "{\n \"appName\": \"X\",\n \"items\": [\n  {\n   \"id\": \"5\",\n   \"title\": \"Five\",\n   \"status\": \"open\",\n   \"custom\": [1, 2]\n  },\n  {\n   \"id\": \"6\",\n   \"title\": \"Six\",\n   \"status\": \"done\"\n  }\n ]\n}\n";
    for d in [&py.site, &rs.site] {
        std::fs::write(d.join("items.json"), seed).unwrap();
    }
    let agent = Actor::agent();
    let user = Actor::user("alice", "alice");

    py.run("items.py", &["status", "5", "todo", "triaged"], false, None);
    rs.item_op(
        "5",
        ItemOp::Status {
            status: "todo".into(),
            note: "triaged".into(),
        },
        &agent,
    )
    .unwrap();
    same(&py, &rs, "status todo");

    py.run("items.py", &["status", "5", "done"], false, None);
    rs.item_op(
        "5",
        ItemOp::Status {
            status: "done".into(),
            note: "".into(),
        },
        &agent,
    )
    .unwrap();
    same(&py, &rs, "agent done → in-review");

    py.run(
        "items.py",
        &["assign", "5", r#"["a"," b ","a"]"#],
        false,
        None,
    );
    rs.item_op(
        "5",
        ItemOp::Assign(vec!["a".into(), " b ".into(), "a".into()]),
        &agent,
    )
    .unwrap();
    same(&py, &rs, "assign");

    py.run("items.py", &["order", "5", "2.5"], false, None);
    rs.item_op("5", ItemOp::Order(2.5), &agent).unwrap();
    same(&py, &rs, "order");

    py.run(
        "feedback.py",
        &["add"],
        true,
        Some(r#"{"itemId":"5","text":"hello","author":"alice"}"#),
    );
    rs.add_thread("5", "hello", "alice", &[], &user).unwrap();
    same(&py, &rs, "add");
    let (pf, rf) = (
        py.fid(),
        rs.threads().last().unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string(),
    );

    py.run(
        "feedback.py",
        &[
            "state",
            &pf,
            "in-progress",
            "--agent",
            "ag1",
            "--agent-name",
            "Bot",
        ],
        false,
        None,
    );
    rs.set_state(
        &rf,
        "state",
        Some("in-progress"),
        None,
        Some("ag1"),
        Some("Bot"),
        false,
        &agent,
    )
    .unwrap();
    same(&py, &rs, "in-progress");

    py.run(
        "feedback.py",
        &["msg", &pf, "agent", "Bot", "done it"],
        false,
        None,
    );
    rs.msg(&rf, "agent", "Bot", "done it", &[], &agent).unwrap();
    same(&py, &rs, "agent msg");

    py.run(
        "feedback.py",
        &["review", &pf, "summary", "--renders"],
        false,
        None,
    );
    rs.set_state(
        &rf,
        "review",
        None,
        Some("summary"),
        None,
        None,
        true,
        &agent,
    )
    .unwrap();
    same(&py, &rs, "review");

    py.run(
        "feedback.py",
        &["msg", &pf, "reviewer", "alice", "more please"],
        true,
        None,
    );
    rs.msg(&rf, "reviewer", "alice", "more please", &[], &user)
        .unwrap();
    same(&py, &rs, "changes requested");

    py.run("feedback.py", &["forwarded", &pf], false, None);
    rs.forwarded(&rf).unwrap();
    py.run("feedback.py", &["ack", &pf, "Working"], false, None);
    rs.ack(&rf, "Working").unwrap();
    py.run("feedback.py", &["state", &pf, "waiting"], false, None);
    rs.set_state(
        &rf,
        "state",
        Some("waiting"),
        None,
        None,
        None,
        false,
        &agent,
    )
    .unwrap();
    same(&py, &rs, "forwarded/ack/waiting");

    py.run("feedback.py", &["addressed", &pf], false, None);
    rs.set_state(&rf, "addressed", None, None, None, None, false, &agent)
        .unwrap();
    same(&py, &rs, "agent addressed → in-review");

    py.run("feedback.py", &["approve", &pf], true, None);
    rs.set_state(&rf, "approve", None, None, None, None, false, &user)
        .unwrap();
    py.run(
        "items.py",
        &["status", "5", "done", "approved by alice"],
        true,
        None,
    );
    rs.item_op(
        "5",
        ItemOp::Status {
            status: "done".into(),
            note: "approved by alice".into(),
        },
        &user,
    )
    .unwrap();
    same(&py, &rs, "approve");

    py.run(
        "feedback.py",
        &["moved", "5", "Moved to Done by alice"],
        true,
        None,
    );
    rs.moved("5", "Moved to Done by alice", &user).unwrap();
    py.run(
        "feedback.py",
        &["moved", "6", "Moved to Done by alice"],
        true,
        None,
    );
    rs.moved("6", "Moved to Done by alice", &user).unwrap();
    same(&py, &rs, "moved chips");

    py.run(
        "feedback.py",
        &["add"],
        true,
        Some(r#"{"itemId":"6","text":"x","author":"alice"}"#),
    );
    rs.add_thread("6", "x", "alice", &[], &user).unwrap();
    let (pf, rf) = (
        py.fid(),
        rs.threads().last().unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string(),
    );
    py.run(
        "feedback.py",
        &["state", &pf, "in-progress", "--agent", "ag2"],
        false,
        None,
    );
    rs.set_state(
        &rf,
        "state",
        Some("in-progress"),
        None,
        Some("ag2"),
        None,
        false,
        &agent,
    )
    .unwrap();
    py.run("feedback.py", &["cancelled", &pf, "alice"], true, None);
    rs.cancelled(&rf, "alice", &user).unwrap();
    same(&py, &rs, "cancelled");

    py.run("items.py", &["archive", "5"], true, None);
    rs.archive("5", &user).unwrap();
    same(&py, &rs, "archive");
    py.run("items.py", &["restore", "5"], true, None);
    rs.restore("5").unwrap();
    same(&py, &rs, "restore");
    py.run("items.py", &["archive-done"], true, None);
    rs.archive_done(0.0, &user).unwrap();
    same(&py, &rs, "archive-done");
}

#[test]
fn decide_matches_python() {
    if !python() {
        return;
    }
    let dp = tmp();
    let py = Py::new(&dp);
    let dr = tmp();
    let rs = Store::new(dr.join("site"));
    std::fs::create_dir_all(&rs.site).unwrap();
    let seed = json!({"feedback": [{"id": "f00000001", "itemId": "lead", "text": "", "author": "", "createdAt": "2026-01-01T00:00:00Z", "state": "waiting", "history": [],
        "messages": [{"role": "agent", "author": "Chat", "text": "", "at": "2026-01-01T00:00:00Z", "action": {"id": "a00000001", "title": "Merge", "details": "d", "items": ["5"], "state": "proposed", "proposedAt": "2026-01-01T00:00:00Z"}}]}]});
    for d in [&py.site, &rs.site] {
        store::write_atomic(&d.join("feedback.json"), &seed).unwrap();
    }
    py.run(
        "feedback.py",
        &["decide", "a00000001", "confirmed"],
        true,
        None,
    );
    rs.decide("a00000001", "confirmed", &Actor::user("alice", "alice"))
        .unwrap();
    same(&py, &rs, "decide");
    assert!(
        rs.decide("a00000001", "cancelled", &Actor::user("alice", "alice"))
            .is_err(),
        "decided twice"
    );
    assert!(
        rs.decide("a00000001", "confirmed", &Actor::agent())
            .is_err(),
        "reviewer only"
    );
}

fn svc() -> (Arc<FeedbackLoop<FakeNode>>, Arc<FakeNode>) {
    let node = Arc::new(FakeNode::default());
    let s = FeedbackLoop::open(
        tmp().join("feedback-loop"),
        node.clone(),
        "srv".into(),
        "localhost:1".into(),
    )
    .unwrap();
    (s, node)
}

fn req(kind: &str, fields: Value) -> Value {
    let mut m = fields;
    m["type"] = msg::request(kind).into();
    m["requestId"] = "r1".into();
    m
}

#[tokio::test]
async fn rpc_routing_and_role_gating() {
    let (s, _) = svc();
    s.store
        .item_op(
            "5",
            ItemOp::Set {
                field: "title".into(),
                value: "Five".into(),
            },
            &Actor::agent(),
        )
        .unwrap();
    let mut conn = Conn::default();
    let r = rpc::handle(&s, &req(msg::SNAPSHOT, json!({})), Role::Viewer, &mut conn).await;
    assert_eq!(r["message"]["type"], "feedback_loop.snapshot.response");
    assert_eq!(r["message"]["payload"]["requestId"], "r1");
    assert_eq!(r["message"]["payload"]["ok"], true);
    assert_eq!(r["message"]["payload"]["items"]["items"][0]["id"], "5");

    let r = rpc::handle(
        &s,
        &req(msg::THREAD_POST, json!({"itemId": "5", "text": "hi"})),
        Role::Viewer,
        &mut conn,
    )
    .await;
    assert_eq!(r["message"]["payload"]["ok"], false);
    assert_eq!(r["message"]["payload"]["error"]["code"], "forbidden");
    assert!(s.store.threads().is_empty());

    let r = rpc::handle(&s, &req(msg::SUBSCRIBE, json!({})), Role::Viewer, &mut conn).await;
    assert_eq!(r["message"]["payload"]["subscribed"], true);
    let mut sub = conn.sub.take().unwrap();
    conn.principal = Some("pid-1".into());
    let r = rpc::handle(
        &s,
        &req(msg::THREAD_POST, json!({"itemId": "5", "text": "hi"})),
        Role::Operator,
        &mut conn,
    )
    .await;
    assert_eq!(r["message"]["payload"]["ok"], true, "{r}");
    let t = &s.store.threads()[0];
    assert_eq!(t["messages"][0]["authorId"], "pid-1");
    assert_eq!(t["messages"][0]["origin"], "user");
    let ch = sub.try_recv().unwrap();
    assert_eq!(ch.store, fl::StoreName::Items);
    let ch = sub.try_recv().unwrap();
    assert_eq!(ch.store, fl::StoreName::Feedback);
    assert_eq!(rpc::change_frame(&ch)["message"]["type"], msg::CHANGED);

    let r = rpc::handle(
        &s,
        &req(msg::THREAD_POST, json!({"itemId": "999", "text": "hi"})),
        Role::Owner,
        &mut conn,
    )
    .await;
    assert_eq!(r["message"]["payload"]["ok"], false);
    let r = rpc::handle(
        &s,
        &req("feedback_loop.nope", json!({})),
        Role::Owner,
        &mut conn,
    )
    .await;
    assert_eq!(r["message"]["payload"]["ok"], false);
}

#[tokio::test]
async fn move_out_of_in_progress_needs_cancel() {
    let (s, node) = svc();
    let a = Actor::agent();
    s.store
        .item_op(
            "5",
            ItemOp::Set {
                field: "title".into(),
                value: "Five".into(),
            },
            &a,
        )
        .unwrap();
    let t = s
        .store
        .add_thread("5", "fix", "alice", &[], &Actor::user("alice", "alice"))
        .unwrap();
    let fid = t["id"].as_str().unwrap();
    s.store
        .set_state(
            fid,
            "state",
            Some("in-progress"),
            None,
            Some("ag1"),
            None,
            false,
            &a,
        )
        .unwrap();
    assert_eq!(s.store.item("5").unwrap()["status"], "iterating");
    let mut conn = Conn::default();

    let r = rpc::handle(
        &s,
        &req(msg::ITEM_MOVE, json!({"itemId": "5", "to": "todo"})),
        Role::Operator,
        &mut conn,
    )
    .await;
    let p = &r["message"]["payload"];
    assert_eq!(p["needsCancel"], true, "{r}");
    assert_eq!(p["agentId"], "ag1");
    assert_eq!(s.store.item("5").unwrap()["status"], "iterating");
    assert!(!node.kinds().contains(&"cancel_agent_request".to_string()));

    let r = rpc::handle(
        &s,
        &req(
            msg::ITEM_MOVE,
            json!({"itemId": "5", "to": "todo", "cancel": true}),
        ),
        Role::Operator,
        &mut conn,
    )
    .await;
    assert_eq!(r["message"]["payload"]["ok"], true, "{r}");
    assert!(node.kinds().contains(&"cancel_agent_request".to_string()));
    assert_eq!(s.store.item("5").unwrap()["status"], "todo");
    let t = s.store.thread(fid).unwrap();
    assert_eq!(t["state"], "failed");
    let texts: Vec<String> = t["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].as_str().unwrap_or("").to_string())
        .collect();
    assert!(texts.iter().any(|x| x.starts_with("Task cancelled by")));
    assert!(texts.iter().any(|x| x.starts_with("Moved to To do by")));

    let r = rpc::handle(
        &s,
        &req(
            msg::ITEM_MOVE,
            json!({"itemId": "5", "to": "in-progress-nope"}),
        ),
        Role::Operator,
        &mut conn,
    )
    .await;
    assert_eq!(r["message"]["payload"]["ok"], false);
}

#[tokio::test]
async fn done_on_in_review_approves_thread() {
    let (s, _) = svc();
    let a = Actor::agent();
    s.store
        .item_op(
            "5",
            ItemOp::Set {
                field: "title".into(),
                value: "Five".into(),
            },
            &a,
        )
        .unwrap();
    let t = s
        .store
        .add_thread("5", "fix", "alice", &[], &Actor::user("alice", "alice"))
        .unwrap();
    let fid = t["id"].as_str().unwrap();
    s.store
        .set_state(fid, "review", None, Some("ok"), None, None, false, &a)
        .unwrap();
    let mut conn = Conn::default();
    let r = rpc::handle(
        &s,
        &req(msg::ITEM_MOVE, json!({"itemId": "5", "to": "done"})),
        Role::Operator,
        &mut conn,
    )
    .await;
    assert_eq!(r["message"]["payload"]["ok"], true, "{r}");
    assert_eq!(s.store.thread(fid).unwrap()["state"], "addressed");
    assert_eq!(s.store.item("5").unwrap()["status"], "done");
}

#[tokio::test]
async fn upload_chunks_and_attachments() {
    use base64::Engine;
    let (s, _) = svc();
    let mut conn = Conn::default();
    let b = |d: &[u8]| base64::engine::general_purpose::STANDARD.encode(d);
    let r = rpc::handle(&s, &req(msg::UPLOAD, json!({"uploadId": "u1", "name": "../shot 1.png", "scope": "5", "offset": 0, "dataBase64": b(b"ab")})), Role::Operator, &mut conn).await;
    assert_eq!(r["message"]["payload"]["received"], 2, "{r}");
    let r = rpc::handle(&s, &req(msg::UPLOAD, json!({"uploadId": "u1", "name": "x", "offset": 2, "dataBase64": b(b"cd"), "final": true})), Role::Operator, &mut conn).await;
    let att = r["message"]["payload"]["attachment"].clone();
    assert_eq!(att["type"], "image/png", "{r}");
    assert!(att["url"].as_str().unwrap().starts_with("uploads/5/"));
    assert!(att["url"].as_str().unwrap().ends_with("-shot_1.png"));
    let a: fl::Attachment = serde_json::from_value(att).unwrap();
    assert_eq!(s.check_atts(std::slice::from_ref(&a)).len(), 1);
    let bad = fl::Attachment {
        url: Some("uploads/../config.json".into()),
        ..a
    };
    assert!(s.check_atts(&[bad]).is_empty());
}

#[test]
fn server_info_gains_feature() {
    let t = r#"{"type":"session","message":{"type":"status","payload":{"status":"server_info","serverId":"s","callerPrincipalId":"p1","features":{"plugins":true}}}}"#;
    let (out, p) = patch_server_info(t).unwrap();
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["message"]["payload"]["features"]["feedbackLoop"], true);
    assert_eq!(v["message"]["payload"]["features"]["plugins"], true);
    assert_eq!(p.as_deref(), Some("p1"));
    let t = r#"{"type":"session","message":{"type":"status","payload":{"status":"server_info","serverId":"s"}}}"#;
    let v: Value = serde_json::from_str(&patch_server_info(t).unwrap().0).unwrap();
    assert_eq!(v["message"]["payload"]["features"]["feedbackLoop"], true);
    assert!(patch_server_info(
        r#"{"type":"session","message":{"type":"agent_update","payload":{"x":"server_info"}}}"#
    )
    .is_none());
}

#[test]
fn vendored_tools_have_no_placeholders() {
    let (s, _) = svc();
    for (rel, _) in ASSETS {
        let p = if ["index.html", "tokens.css"].contains(rel) {
            s.site.join(rel)
        } else {
            s.tools.join(rel)
        };
        let body = std::fs::read_to_string(&p).unwrap();
        assert!(!body.contains("@VFL_ROOT@"), "{rel}");
        assert!(!body.contains("@HOME@"), "{rel}");
    }
    assert!(s.tools.join("fork-session.mjs").exists());
}

//! `?preview=theme`: the app itself on sample data, for the theme studio's frame
//! (`views::settings::studio`). It connects to nothing, saves nothing (`state::storage` keeps its
//! values in memory) and never reaches the desktop shell, so a half-made theme can be looked at
//! and clicked through without touching the running app.
//!
//! The studio posts a [`Show`]; the frame applies it and posts back what it found ([`Report`]).

use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use wasm_bindgen::{closure::Closure, JsCast, JsValue};

use super::{AppState, Conn, Host, Link, Session, Tool};
use crate::theme::ThemeSpec;

/// Studio to frame: show this theme.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Show {
    #[serde(rename = "froggShowTheme")]
    pub theme: ThemeSpec,
}

/// One thing a theme and its layout must keep: whether they do, and what to say when not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Found {
    pub ok: bool,
    pub text: String,
}

/// Frame to studio: what the page looks like now. Sent once without findings when it is ready.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    #[serde(rename = "froggThemeReport")]
    pub found: Vec<Found>,
}

/// Whether this page is a preview.
pub fn on() -> bool {
    thread_local! {
        static ON: bool = asked();
    }
    ON.with(|o| *o)
}

#[cfg(target_arch = "wasm32")]
fn asked() -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .and_then(|s| web_sys::UrlSearchParams::new_with_str(&s).ok())
        .and_then(|p| p.get("preview"))
        .as_deref()
        == Some("theme")
}

#[cfg(not(target_arch = "wasm32"))]
fn asked() -> bool {
    false
}

const HOST: &str = "preview";

pub fn start(app: AppState) {
    seed(app);
    listen(app);
}

fn ago(minutes: f64) -> String {
    let t = js_sys::Date::new(&JsValue::from_f64(js_sys::Date::now() - minutes * 60_000.0));
    String::from(t.to_iso_string())
}

/// (id, title, project, provider, model, status, minutes ago)
const SESSIONS: &[(&str, &str, &str, &str, &str, &str, f64)] = &[
    (
        "s1",
        "Add rate limits to the public API",
        "orchard",
        "claude",
        "opus",
        "running",
        1.0,
    ),
    (
        "s2",
        "Fix flaky checkout test",
        "orchard",
        "codex",
        "gpt",
        "needs",
        6.0,
    ),
    (
        "s3",
        "Write the 2.0 migration guide",
        "handbook",
        "claude",
        "sonnet",
        "review",
        18.0,
    ),
    (
        "s4",
        "Dark mode for the invoice page",
        "orchard",
        "claude",
        "opus",
        "idle",
        95.0,
    ),
    (
        "s5",
        "Find the memory leak in the worker",
        "pipeline",
        "codex",
        "gpt",
        "failed",
        140.0,
    ),
    (
        "s6",
        "Upgrade to Postgres 17",
        "pipeline",
        "claude",
        "opus",
        "idle",
        1500.0,
    ),
    (
        "s7",
        "Tidy the onboarding copy",
        "handbook",
        "gemini",
        "pro",
        "idle",
        2900.0,
    ),
];

fn session(
    (id, title, project, provider, model, state, age): &(&str, &str, &str, &str, &str, &str, f64),
) -> Option<Session> {
    let dir = format!("/home/you/{project}");
    let mut agent = json!({
        "id": id, "title": title, "provider": provider, "model": model, "cwd": dir,
        "status": match *state { "running" => "running", "failed" => "error", _ => "idle" },
        "createdAt": ago(age + 30.0), "updatedAt": ago(*age), "capabilities": {},
        "pendingPermissions": [], "workspaceId": format!("w-{project}"),
    });
    match *state {
        "needs" => {
            agent["pendingPermissions"] = json!([{ "id": "p1", "name": "Bash", "kind": "tool",
                "title": "Run npm test", "input": { "command": "npm test -- checkout" } }]);
        }
        "review" => {
            agent["requiresAttention"] = json!(true);
            agent["attentionReason"] = json!("finished");
        }
        "failed" => {
            agent["requiresAttention"] = json!(true);
            agent["attentionReason"] = json!("error");
            agent["lastError"] = json!("The process exited with code 1");
        }
        _ => {}
    }
    let placed = json!({ "projectKey": project, "projectName": project, "workspaceName": "main",
        "checkout": { "cwd": dir, "isGit": true, "currentBranch": "main" } });
    Session::from_entry(&agent, Some(&placed))
}

fn conversation() -> Value {
    let tool = |id: &str, name: &str, detail: Value| json!({ "type": "tool_call", "callId": id, "name": name, "status": "completed", "detail": detail });
    let items = [
        json!({ "type": "user_message", "messageId": "m1",
            "text": "Add rate limits to the public API. 100 requests a minute per key, and tell the caller when to retry." }),
        json!({ "type": "reasoning", "text": "The gateway already knows the key. A sliding window in Redis keeps the limit the same across instances." }),
        tool(
            "t1",
            "Read",
            json!({ "type": "read", "filePath": "src/gateway/auth.ts" }),
        ),
        tool(
            "t2",
            "Edit",
            json!({ "type": "edit", "filePath": "src/gateway/limit.ts",
            "oldString": "export const limit = null;",
            "newString": "export const limit = slidingWindow({ max: 100, windowMs: 60_000 });" }),
        ),
        tool(
            "t3",
            "Bash",
            json!({ "type": "shell", "command": "npm test -- gateway",
            "output": "24 passed", "exitCode": 0 }),
        ),
        json!({ "type": "assistant_message", "text": "Every key now gets **100 requests a minute**. Past that the API answers `429` with a `Retry-After` header.\n\n- The window slides, so a burst at the turn of a minute can't double the limit.\n- Counts live in Redis, shared by every instance.\n\n```ts\nexport const limit = slidingWindow({\n  max: 100, // per key\n  windowMs: 60_000,\n});\n```\n\n| Plan | Limit |\n| --- | --- |\n| Free | 100 / min |\n| Team | 1,000 / min |\n\nShall I make the limit [configurable per plan](https://example.com)?" }),
        json!({ "type": "user_message", "messageId": "m2", "text": "Yes, read it from the plan." }),
        json!({ "type": "assistant_message", "text": "On it. I'll load the plan with the key so it costs no extra lookup." }),
    ];
    let entries: Vec<Value> = items
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            json!({ "item": item, "seq": i + 1, "timestamp": ago(12.0 - i as f64),
                "turnId": if i < 6 { "1" } else { "2" } })
        })
        .collect();
    json!({ "epoch": "preview", "entries": entries, "hasOlder": false })
}

fn seed(app: AppState) {
    let mut host = Host::new("workshop", "preview:0");
    host.id = HOST.to_owned();
    app.hosts.hosts.set(vec![host]);
    app.hosts.active_id.set(Some(HOST.to_owned()));
    let link = Link {
        conn: Conn::Online,
        server_name: Some("workshop".into()),
        server_id: Some(HOST.into()),
        ..Link::default()
    };
    app.conn.links.update(|l| {
        l.insert(HOST.into(), link);
    });
    let d = super::projects::get();
    let projects = ["orchard", "handbook", "pipeline"];
    d.projects.set(
        projects
            .iter()
            .filter_map(|p| {
                serde_json::from_value(json!({ "projectId": p, "projectKey": p,
                    "projectDisplayName": p, "projectRootPath": format!("/home/you/{p}"),
                    "projectKind": "git" }))
                .ok()
            })
            .collect(),
    );
    d.workspaces.set(
        projects
            .iter()
            .filter_map(|p| {
                let w = serde_json::from_value::<super::projects::Workspace>(json!({
                    "id": format!("w-{p}"), "projectId": p, "name": "main",
                    "workspaceDirectory": format!("/home/you/{p}"), "workspaceKind": "local_checkout",
                    "diffStat": { "additions": 42, "deletions": 7 } }))
                .ok()?;
                Some((w.id.clone(), w))
            })
            .collect(),
    );
    d.loaded.set(true);
    let sessions = SESSIONS
        .iter()
        .filter_map(session)
        .map(|s| (s.agent.id.clone(), s))
        .collect();
    app.agents.by_host.update(|m| {
        m.insert(HOST.into(), sessions);
    });
    for (id, ..) in SESSIONS {
        super::timeline::get(HOST, id).reset_with(&conversation());
    }
    app.ui.tool.set(Tool::Sessions);
    app.ui.select(Some("s1".into()));
    changes();
}

/// The changes beside or under the conversation, in layouts that have that pane.
fn changes() {
    let line = |kind: &str, content: &str| json!({ "type": kind, "content": content });
    let files = json!([
        { "path": "src/gateway/limit.ts", "additions": 5, "deletions": 1, "hunks": [{
            "oldStart": 1, "oldCount": 3, "newStart": 1, "newCount": 7, "lines": [
                line("context", "import { redis } from \"../redis\";"),
                line("context", ""),
                line("remove", "export const limit = null;"),
                line("add", "export const limit = slidingWindow({"),
                line("add", "  store: redis,"),
                line("add", "  max: 100, // per key"),
                line("add", "  windowMs: 60_000,"),
                line("add", "});"),
            ] }] },
        { "path": "src/gateway/auth.ts", "additions": 2, "deletions": 1, "hunks": [{
            "oldStart": 18, "oldCount": 3, "newStart": 18, "newCount": 4, "lines": [
                line("context", "  const key = await findKey(req);"),
                line("remove", "  return next();"),
                line("add", "  const wait = await limit.take(key.id);"),
                line("add", "  return wait ? tooMany(wait) : next();"),
                line("context", "}"),
            ] }] },
        { "path": "test/gateway/limit.test.ts", "isNew": true, "additions": 4, "deletions": 0, "hunks": [{
            "oldStart": 0, "oldCount": 0, "newStart": 1, "newCount": 4, "lines": [
                line("add", "test(\"the 101st request waits\", async () => {"),
                line("add", "  await send(100);"),
                line("add", "  expect((await send(1)).status).toBe(429);"),
                line("add", "});"),
            ] }] },
    ]);
    let s = super::scm::store();
    s.cwd.set(Some("/home/you/orchard".into()));
    s.status.set(
        serde_json::from_value(json!({ "isGit": true, "currentBranch": "main", "isDirty": true }))
            .ok(),
    );
    s.files.set(serde_json::from_value(files).ok());
}

fn post(report: &Report) {
    let Some(w) = web_sys::window() else { return };
    let (Ok(Some(parent)), Ok(origin), Ok(text)) = (
        w.parent(),
        w.location().origin(),
        serde_json::to_string(report),
    ) else {
        return;
    };
    let _ = parent.post_message(&text.into(), &origin);
}

/// A theme that extends its own id is that built-in one as it is, so what Settings says about it
/// holds here too. Any other is a draft.
fn display(app: AppState, theme: ThemeSpec) {
    let Some(def) = crate::theme::THEMES
        .iter()
        .find(|t| t.id == theme.id && theme.extends.as_deref() == Some(t.id))
    else {
        let _ = app.theme.save_user_theme(theme);
        return;
    };
    app.theme.pick(def.id);
    app.theme
        .set_layout(theme.layouts.first().map(String::as_str));
}

fn listen(app: AppState) {
    let Some(w) = web_sys::window() else { return };
    let parent = w.parent().ok().flatten();
    let on_message =
        Closure::<dyn Fn(web_sys::MessageEvent)>::new(move |e: web_sys::MessageEvent| {
            // Only the page this frame is in.
            if e.source().map(JsValue::from) != parent.clone().map(JsValue::from) {
                return;
            }
            let show = e
                .data()
                .as_string()
                .and_then(|t| serde_json::from_str::<Show>(&t).ok());
            let Some(show) = show else { return };
            display(app, show.theme);
            // Once it is laid out.
            set_timeout(
                || post(&Report { found: inspect() }),
                std::time::Duration::from_millis(250),
            );
        });
    let _ = w.add_event_listener_with_callback("message", on_message.as_ref().unchecked_ref());
    on_message.forget();
    post(&Report { found: Vec::new() });
}

/// Whether at least `w` by `h` of something matching `selector` is on screen.
fn seen(selector: &str, w: f64, h: f64) -> bool {
    let d = document();
    let Ok(all) = d.query_selector_all(selector) else {
        return false;
    };
    let (vw, vh) = (
        f64::from(d.document_element().map_or(0, |e| e.client_width())),
        f64::from(d.document_element().map_or(0, |e| e.client_height())),
    );
    (0..all.length())
        .filter_map(|i| all.item(i)?.dyn_into::<web_sys::Element>().ok())
        .any(|e| {
            let r = e.get_bounding_client_rect();
            r.right().min(vw) - r.left().max(0.0) >= w && r.bottom().min(vh) - r.top().max(0.0) >= h
        })
}

/// What the page must offer under any theme and layout.
fn inspect() -> Vec<Found> {
    let d = document();
    let fits = d
        .document_element()
        .is_some_and(|e| e.scroll_width() <= e.client_width());
    let phone = d.query_selector(".root.phone").ok().flatten().is_some();
    let tools =
        ".rail, .nv-top, .nv-dock, .snav, .nv-switch-btn, .drawer-toggle, .tabs, .chat-head";
    let sessions =
        ".rail [data-tool=sessions], .nv-top [data-tool=sessions], .nv-dock [data-tool=sessions], \
        .snav-row, .nv-switch-btn, .st-all, .drawer-toggle, .tabs .tab, .chat-head .icon-btn";
    let found = |ok: bool, text: &str| Found {
        ok,
        text: text.to_owned(),
    };
    vec![
        found(seen(tools, 20.0, 20.0), "The tools can't be reached"),
        found(
            seen(sessions, 12.0, 12.0),
            "There is no way to the sessions",
        ),
        found(
            seen(".composer-box", if phone { 280.0 } else { 360.0 }, 40.0),
            "The message box is cut off",
        ),
        found(
            seen(".chat-body", if phone { 300.0 } else { 400.0 }, 200.0),
            "The conversation is too small",
        ),
        found(fits, "Something runs off the side"),
    ]
}

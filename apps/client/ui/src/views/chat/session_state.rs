//! Session-level state for the open chat (ui-next `chat/sessionOps.ts`, `chat/cutQueue.ts`,
//! `chat/cleanCut.ts`, `chat/title.ts`, `chat/SessionState.tsx`):
//!
//! - one conversation-rewriting operation (move to another account, clean cut) per session at a
//!   time, with a sticky progress toast;
//! - the message held back while that operation runs, sent once it finishes;
//! - the durable end-of-timeline state cards (offline, waiting on background work, finished,
//!   ready to review, signed out, failed).
//!
//! The composer (slice 7b) should call [`busy`] before sending and [`queue_message`] instead of
//! sending while it returns true.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::composer::Att;
use super::people::{Person, Pick};
use super::subwork::SubWork;
use crate::components::{Button, ButtonKind, StatusGlyph};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::timeline::{with_settled, Entry, Row};
use crate::state::{turn_bucket, Agent, Bucket, Session};

// ----- operations ---------------------------------------------------------------------------

/// The running operation on a session.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionOp {
    /// Present-tense progress line, e.g. "Moving the conversation to work".
    pub label: String,
    /// When it started (ms since the epoch), for the elapsed clock.
    pub started_at: f64,
}

/// What an operation says while it runs and when it ends.
#[derive(Debug, Clone)]
pub struct OpText {
    pub label: String,
    pub done: String,
    pub done_detail: Option<String>,
    pub failed: String,
}

/// The plain clean cut (same account), from the session menu or the cold-cache notice.
pub fn cut_text() -> OpText {
    OpText {
        label: "Clean cut: summarising the conversation".into(),
        done: "Clean cut done".into(),
        done_detail: Some("The next message starts from the summary".into()),
        failed: "Clean cut failed".into(),
    }
}

/// A message held until the session's operation finishes.
#[derive(Debug, Clone, PartialEq)]
pub struct Queued {
    pub text: String,
    pub atts: Vec<Att>,
    /// The people named in it, told once it is sent.
    pub people: Vec<(Person, Pick)>,
    /// The operation it waited on failed, so it was not sent.
    pub failed: bool,
}

#[derive(Clone, Copy)]
struct Store {
    ops: RwSignal<HashMap<String, SessionOp>>,
    /// Clean cuts the host reports: its own automatic ones, and those of other devices.
    host_cuts: RwSignal<HashMap<String, SessionOp>>,
    queue: RwSignal<HashMap<String, Queued>>,
}

thread_local! {
    static STORE: Cell<Option<Store>> = const { Cell::new(None) };
}

fn store() -> Store {
    STORE.with(|c| {
        c.get().unwrap_or_else(|| {
            // A root of its own, kept forever, so the store outlives any one chat.
            let owner = crate::state::app_root();
            let s = owner.with(|| Store {
                ops: RwSignal::new(HashMap::new()),
                host_cuts: RwSignal::new(HashMap::new()),
                queue: RwSignal::new(HashMap::new()),
            });
            owner.with(|| Effect::new(move |_| follow_host_cuts(s)));
            std::mem::forget(owner);
            c.set(Some(s));
            s
        })
    })
}

/// The session's running operation (reactive).
pub fn op_of(agent_id: &str) -> Option<SessionOp> {
    let s = store();
    s.ops
        .with(|m| m.get(agent_id).cloned())
        .or_else(|| s.host_cuts.with(|m| m.get(agent_id).cloned()))
}

/// The clean cuts running now, given those known before: `cuts` holds every session the host
/// lists and when its cut started, if one runs. Also returns the sessions whose cut has ended.
/// One that is not listed (the host is away) keeps its state.
fn host_cuts(
    before: &HashMap<String, SessionOp>,
    cuts: &[(String, Option<f64>)],
) -> (HashMap<String, SessionOp>, Vec<String>) {
    let (mut now, mut ended) = (before.clone(), Vec::new());
    for (id, started) in cuts {
        match started {
            Some(at) => {
                now.entry(id.clone()).or_insert_with(|| SessionOp {
                    label: cut_text().label,
                    started_at: *at,
                });
            }
            None => {
                if now.remove(id).is_some() {
                    ended.push(id.clone());
                }
            }
        }
    }
    (now, ended)
}

/// Keeps `host_cuts` in step with the sessions, and sends what waited for a cut that ended.
fn follow_host_cuts(s: Store) {
    let cuts: Vec<_> = crate::state::get()
        .sessions()
        .into_iter()
        .map(|x| {
            let run = x.agent.raw.get("cleanCutRunning").filter(|c| !c.is_null());
            let at = run.map(|c| {
                let at = c.get("startedAt").and_then(Value::as_str);
                at.and_then(super::notices::parse_ms)
                    .unwrap_or_else(js_sys::Date::now)
            });
            (x.agent.id, at)
        })
        .collect();
    let (now, ended) = s.host_cuts.with_untracked(|m| host_cuts(m, &cuts));
    if s.host_cuts.with_untracked(|m| *m != now) {
        s.host_cuts.set(now);
    }
    for id in ended {
        // This device's own operation sends it when that ends.
        if !s.ops.with_untracked(|m| m.contains_key(&id)) {
            settle_queue(id, true);
        }
    }
}

/// Whether an operation runs on the session now (untracked): the composer queues instead.
pub fn busy(agent_id: &str) -> bool {
    untrack(|| op_of(agent_id)).is_some()
}

/// The held message for a session (reactive).
pub fn queued_of(agent_id: &str) -> Option<Queued> {
    store().queue.with(|m| m.get(agent_id).cloned())
}

/// Joins `text` onto what already waits, so nothing typed is lost.
pub fn join_queued(
    cur: Option<&Queued>,
    text: &str,
    atts: Vec<Att>,
    people: Vec<(Person, Pick)>,
) -> Queued {
    let text = match cur.map(|q| q.text.as_str()) {
        Some(c) if !c.is_empty() && !text.is_empty() => format!("{c}\n\n{text}"),
        Some(c) if !c.is_empty() => c.to_owned(),
        _ => text.to_owned(),
    };
    let mut all = cur.map(|q| q.atts.clone()).unwrap_or_default();
    all.extend(atts);
    let mut named = cur.map(|q| q.people.clone()).unwrap_or_default();
    named.extend(people);
    Queued {
        text,
        atts: all,
        people: named,
        failed: false,
    }
}

/// Holds a message until the session's running operation finishes.
pub fn queue_message(agent_id: &str, text: &str, atts: Vec<Att>, people: Vec<(Person, Pick)>) {
    store().queue.update(|m| {
        let q = join_queued(m.get(agent_id), text, atts, people);
        m.insert(agent_id.to_owned(), q);
    });
}

pub fn drop_queued(agent_id: &str) {
    store().queue.update(|m| {
        m.remove(agent_id);
    });
}

/// Sends the held message now; a failure keeps it as failed.
pub async fn send_queued(agent_id: String) -> Result<(), String> {
    let Some(q) = store().queue.with_untracked(|m| m.get(&agent_id).cloned()) else {
        return Ok(());
    };
    drop_queued(&agent_id);
    let client = crate::state::config::need();
    let res = super::composer::send(&agent_id, &q.text, &q.atts, &q.people).await;
    match (&res, client) {
        (Err(_), _) => store().queue.update(|m| {
            m.insert(agent_id.clone(), Queued { failed: true, ..q });
        }),
        (Ok(()), Ok(c)) => super::people::notify(c, agent_id, q.text, q.people),
        (Ok(()), Err(_)) => {}
    }
    res
}

/// The operation finished: send what waited, or keep it after a failure.
fn settle_queue(agent_id: String, ok: bool) {
    let waiting = store()
        .queue
        .with_untracked(|m| m.get(&agent_id).is_some_and(|q| !q.failed));
    if !waiting {
        return;
    }
    if !ok {
        store().queue.update(|m| {
            if let Some(q) = m.get_mut(&agent_id) {
                q.failed = true;
            }
        });
        return;
    }
    spawn_local(async move {
        if let Err(e) = send_queued(agent_id).await {
            super::toast_err("Message not sent", e);
        }
    });
}

/// Runs `fut` as the session's only operation: a sticky progress toast while it runs, then a
/// success or failure toast. Returns false without running when another one is in flight.
pub fn run_session_op<F>(agent_id: &str, text: OpText, fut: F) -> bool
where
    F: std::future::Future<Output = Result<(), String>> + 'static,
{
    let app = crate::state::get();
    if let Some(cur) = untrack(|| op_of(agent_id)) {
        app.toasts.push(
            Toast::new(ToastKind::Needs, "Another operation is still running").detail(cur.label),
        );
        return false;
    }
    let id = agent_id.to_owned();
    store().ops.update(|m| {
        m.insert(
            id.clone(),
            SessionOp {
                label: text.label.clone(),
                started_at: js_sys::Date::now(),
            },
        );
    });
    let progress = app
        .toasts
        .push(Toast::new(ToastKind::Info, format!("{}…", text.label)).sticky());
    spawn_local(async move {
        let res = fut.await;
        app.toasts.dismiss(progress);
        store().ops.update(|m| {
            m.remove(&id);
        });
        match res {
            Ok(()) => {
                settle_queue(id, true);
                let mut t = Toast::new(ToastKind::Done, text.done);
                if let Some(d) = text.done_detail {
                    t = t.detail(d);
                }
                app.toasts.push(t);
            }
            Err(e) => {
                settle_queue(id, false);
                super::toast_err(&text.failed, e);
            }
        }
    });
    true
}

/// A clean cut, optionally onto another account or provider (`target` fields go on the request).
pub async fn clean_cut(
    agent_id: String,
    target: serde_json::Map<String, Value>,
) -> Result<(), String> {
    let c = crate::state::get()
        .conn
        .client()
        .ok_or("Not connected to a host")?;
    c.clean_cut_agent(&agent_id, target)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// `server_info.features.<name>` on the active host (reactive on the link).
pub fn has_feature(name: &str) -> bool {
    crate::state::config::feature(name).unwrap_or(false)
}

// ----- timeline helpers ---------------------------------------------------------------------

/// True when the timeline ends at a clean cut with no user message after it: that cut's summary
/// still stands, so moving again carries it over and the daemon runs no summariser.
pub fn ends_at_clean_cut(entries: &[&Entry]) -> bool {
    for e in entries.iter().rev() {
        match e.kind() {
            "user_message" => return false,
            "compaction" if e.item.get("cleanCut").is_some_and(|c| !c.is_null()) => return true,
            _ => {}
        }
    }
    false
}

/// Whether the last message already says `error`, as `[System Error] ...` or in the CLI's words.
fn ends_with_error(entries: &[&Entry], error: &str) -> bool {
    let error = error.trim();
    let last = entries.last().filter(|e| e.kind() == "assistant_message");
    let text = last
        .and_then(|e| e.item.get("text"))
        .and_then(Value::as_str);
    !error.is_empty() && text.is_some_and(|t| t.contains(error))
}

/// Files the timeline's edit and write tool calls touched.
pub fn edited_files<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> usize {
    let mut files = HashSet::new();
    for e in entries {
        if e.kind() != "tool_call" {
            continue;
        }
        let d = e.item.get("detail");
        let t = d.and_then(|d| d.get("type")).and_then(Value::as_str);
        if matches!(t, Some("edit" | "write")) {
            let key = d
                .and_then(|d| d.get("filePath"))
                .and_then(Value::as_str)
                .or_else(|| e.str("callId"))
                .unwrap_or_default();
            files.insert(key.to_owned());
        }
    }
    files.len()
}

/// Longest title the daemon accepts (protocol MAX_EXPLICIT_AGENT_TITLE_CHARS).
const MAX_TITLE: usize = 200;

/// Until a session is named, the daemon titles it with the first 60 characters of the first
/// prompt line, cut mid-word. When the title is such a prefix, show the whole line instead.
pub fn header_title(title: &str, first_user_text: Option<&str>) -> String {
    let t = title.trim();
    let Some(text) = first_user_text.filter(|_| !t.is_empty()) else {
        return title.to_owned();
    };
    let Some(line) = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
    else {
        return title.to_owned();
    };
    if line.chars().count() <= t.chars().count() || !line.starts_with(t) {
        return title.to_owned();
    }
    if line.chars().count() > MAX_TITLE {
        format!("{}…", line.chars().take(MAX_TITLE).collect::<String>())
    } else {
        line
    }
}

/// "m:ss" or "h:mm:ss".
pub fn clock(ms: f64) -> String {
    let sec = (ms / 1000.0).floor().max(0.0) as u64;
    let (h, m, s) = (sec / 3600, (sec % 3600) / 60, sec % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

// ----- state cards --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Review,
    Waiting,
    Failed,
}

impl Kind {
    fn id(self) -> &'static str {
        match self {
            Kind::Review => "review",
            Kind::Waiting => "waiting",
            Kind::Failed => "failed",
        }
    }
    fn tag(self) -> &'static str {
        match self {
            Kind::Review => "READY",
            Kind::Waiting => "WAITING",
            Kind::Failed => "FAILED",
        }
    }
    fn glyph(self) -> Bucket {
        match self {
            Kind::Review => Bucket::Review,
            Kind::Waiting => Bucket::Working,
            Kind::Failed => Bucket::Failed,
        }
    }
}

/// What a card's button does.
#[derive(Debug, Clone, PartialEq)]
enum Act {
    SignIn(crate::state::signin::SignInTarget),
}

/// What the card shows; compared so an unrelated agent update does not replay its entry.
#[derive(Debug, Clone, PartialEq)]
struct Card {
    kind: Kind,
    title: String,
    detail: String,
    mono: bool,
    action: Option<(String, Act)>,
}

fn run(act: Act) {
    match act {
        Act::SignIn(t) => crate::state::signin::open_sign_in(t),
    }
}

fn frame(card: Card, variant: String) -> AnyView {
    let k = card.kind;
    view! {
        <div class=format!("st-wrap st-{} st-v-{variant}", k.id())>
            <div class="st-card">
                <div class="st-flash"></div>
                <div class="st-trim"></div>
                <div class="st-body">
                    <div class="st-head">
                        <StatusGlyph bucket=k.glyph() size=9.0 />
                        <span class="t-mono st-tag">{k.tag()}</span>
                    </div>
                    <div class="st-row">
                        <div class="st-text">
                            <span class="st-title">{card.title}</span>
                            <span class=if card.mono { "st-detail t-mono mono" } else { "st-detail" }>{card.detail}</span>
                        </div>
                        {card.action.map(|(label, act)| view! {
                            <Button label=label kind=ButtonKind::Primary on_press=Callback::new(move |_| run(act.clone())) />
                        })}
                    </div>
                </div>
            </div>
        </div>
    }
    .into_any()
}

/// Durable turn outcomes at the end of the conversation, independent of transient toasts.
#[component]
pub fn SessionState(
    session: Memo<Option<Session>>,
    // A Memo from the chat view, not `Signal` via `into`: the conversion's wrapper would belong to
    // the `<Show>` around this card and be disposed while its effects still run when a send hides
    // it (#157).
    online: Memo<bool>,
    rows: Signal<Vec<Row>>,
    work: SubWork,
) -> impl IntoView {
    let app = crate::state::get();
    let scm = crate::state::scm::store();
    let bucket = Memo::new(move |_| session.get().map(|s| turn_bucket(&s.agent)));
    // The review button counts the checkout's live diff once loaded, else files this session edited.
    Effect::new(move |_| {
        if online.get() && bucket.get() == Some(Bucket::Review) {
            if let Some(cwd) = session.with_untracked(|s| s.as_ref().map(|s| s.agent.cwd.clone())) {
                scm.watch(cwd);
            }
        }
    });
    // Running subagents and background commands the agent waits on.
    let pending = Memo::new(move |_| {
        work.items
            .with(|items| super::subwork::model::pending_background(items))
    });
    let card = Memo::new(move |_| {
        let s = session.get()?;
        let a: Agent = s.agent;
        if !online.get() {
            // The strip under the header says so (`sync_strip`).
            return None;
        }
        let b = bucket.get()?;
        if b == Bucket::Review {
            let n = pending.get();
            if n > 0 {
                let (what, when) = if n == 1 {
                    ("1 background task".to_owned(), "it finishes")
                } else {
                    (format!("{n} background tasks"), "they finish")
                };
                return Some(Card {
                    kind: Kind::Waiting,
                    title: "Waiting on background work".into(),
                    detail: format!("{what} still running. The agent picks up when {when}."),
                    mono: false,
                    action: None,
                });
            }
            // The session list's unread dot covers a finished turn; no end-of-turn card.
            return None;
        }
        // An older daemon keeps the error a clean cut moved past; the cut marker is the latest word.
        if b != Bucket::Failed || rows.with(|r| with_settled(r, ends_at_clean_cut)) {
            return None;
        }
        let err = a
            .raw
            .get("lastError")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some((_, account)) = err.as_deref().and_then(crate::state::signin::auth_problem) {
            let provider = a.provider.clone();
            let account_id = a
                .raw
                .get("providerAccountId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let sign_in = Act::SignIn(crate::state::signin::SignInTarget {
                host_id: app.hosts.active_id.get_untracked(),
                provider,
                account_id,
                account_name: account,
                install_first: false,
            });
            return Some(Card {
                kind: Kind::Failed,
                title: "Signed out of the provider".into(),
                detail: err.unwrap_or_default(),
                mono: true,
                action: crate::state::guest::may_sign_in(&a.provider)
                    .then(|| ("Sign in again".into(), sign_in)),
            });
        }
        // The chat's last message is the error itself: once is enough.
        let err = err.filter(|e| !rows.with(|r| with_settled(r, |r| ends_with_error(r, e))));
        Some(Card {
            kind: Kind::Failed,
            title: "Session failed".into(),
            mono: err.is_some(),
            detail: err.unwrap_or_else(|| {
                "The agent stopped with an error. Send a message below to continue.".into()
            }),
            action: None,
        })
    });
    move || card.get().map(|c| frame(c, app.prefs.text("stateStyle")))
}

/// The real state card around fixed sample copy (Settings → Design options preview);
/// `failed` picks the failure sample, else "ready to review". Remount to replay its entry.
#[component]
pub fn StatePreview(#[prop(optional)] failed: bool) -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let card = if failed {
        Card {
            kind: Kind::Failed,
            title: "Session failed".into(),
            detail: "Error: provider exited with code 1".into(),
            mono: true,
            action: None,
        }
    } else {
        Card {
            kind: Kind::Review,
            title: "Ready to review".into(),
            detail: "Review the changes or send a follow-up below.".into(),
            mono: false,
            action: None,
        }
    };
    move || frame(card.clone(), prefs.text("stateStyle"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(item: Value) -> Entry {
        Entry {
            seq_start: 0,
            seq_end: 0,
            turn_id: None,
            timestamp: None,
            item,
        }
    }

    #[test]
    fn title_expands_a_cut_prefix() {
        let t = header_title(
            "Fix the login",
            Some("\n  Fix the login  bug on   android\nmore"),
        );
        assert_eq!(t, "Fix the login bug on android");
        assert_eq!(header_title("Named", Some("Something else")), "Named");
        assert_eq!(header_title("Fix", None), "Fix");
        let long = "a".repeat(300);
        assert_eq!(
            header_title("aaa", Some(&long)).chars().count(),
            MAX_TITLE + 1
        );
    }

    #[test]
    fn host_cuts_start_and_end() {
        let s = |id: &str, at| (id.to_owned(), at);
        let (now, ended) = host_cuts(&HashMap::new(), &[s("a", Some(5.0)), s("b", None)]);
        assert_eq!(now.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!(now["a"].started_at, 5.0);
        assert!(ended.is_empty());
        // Not listed: still running as far as we know.
        assert_eq!(host_cuts(&now, &[s("b", None)]), (now.clone(), vec![]));
        let after = host_cuts(&now, &[s("a", None)]);
        assert_eq!(after, (HashMap::new(), vec!["a".to_owned()]));
    }

    #[test]
    fn an_error_the_chat_already_says_is_found() {
        let user = entry(json!({"type":"user_message","text":"No such model."}));
        let own = entry(json!({"type":"assistant_message","text":"No such model.\n"}));
        let system = entry(
            json!({"type":"assistant_message","text":"[System Error] No such model.\n\ncode: 3"}),
        );
        for last in [&own, &system] {
            assert!(ends_with_error(&[&user, last], "No such model."));
        }
        assert!(!ends_with_error(&[&own, &user], "No such model."));
        assert!(!ends_with_error(&[&own], "Something else") && !ends_with_error(&[&own], ""));
        assert!(!ends_with_error(&[], "No such model."));
    }

    #[test]
    fn clean_cut_tail() {
        let cut = entry(json!({"type":"compaction","cleanCut":{}}));
        let user = entry(json!({"type":"user_message","text":"hi"}));
        let reply = entry(json!({"type":"assistant_message","text":"ok"}));
        assert!(ends_at_clean_cut(&[&user, &cut, &reply]));
        assert!(!ends_at_clean_cut(&[&cut, &user]));
        assert!(!ends_at_clean_cut(&[]));
    }

    #[test]
    fn edited_counts_unique_paths() {
        let e = |p: &str| {
            entry(json!({"type":"tool_call","callId":"c","detail":{"type":"edit","filePath":p}}))
        };
        assert_eq!(edited_files([e("a"), e("a"), e("b")].iter()), 2);
    }

    #[test]
    fn queue_joins_text() {
        let named = |id: &str| {
            let p = Person::of(&json!({ "userId": id, "displayName": id })).unwrap();
            vec![(p, Pick::Mention)]
        };
        let q = join_queued(None, "one @ada", vec![], named("ada"));
        let q = join_queued(Some(&q), "two @bo", vec![], named("bo"));
        assert_eq!(q.text, "one @ada\n\ntwo @bo");
        // Everyone named in either part is told when the joined message goes.
        let told = super::super::people::still_named(&q.text, &q.people);
        assert_eq!(
            told,
            vec![super::super::people::Named {
                kind: Pick::Mention,
                users: vec!["ada".to_owned(), "bo".to_owned()],
                devices: Vec::new(),
            }]
        );
        assert!(!q.failed);
    }

    #[test]
    fn clock_formats() {
        assert_eq!(clock(65_000.0), "1:05");
        assert_eq!(clock(3_725_000.0), "1:02:05");
        assert_eq!(clock(-5.0), "0:00");
    }
}

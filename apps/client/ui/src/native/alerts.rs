//! OS notifications for session events, raised locally from the live host connections (no push
//! service). It watches every connected host's sessions and raises one alert per transition into
//! "needs you", "failed" or "finished", deduplicated so a reconnect never repeats one.
//!
//! Desktop honours the `desktop` channel of `deliver[kind]` and stays quiet while the window is
//! focused (a focused window has toasts and the Inbox). Android and iOS honour the agent
//! notification toggles (`notifyEnabled`, `notifyFinished`, `notifyPermission`, `notifyError`,
//! state/notify.rs) and stay quiet only while that very session is open in the foreground.
//! Everywhere: per-session mute (`notifyMuted`), sessions that plugins started
//! (`notifyPluginSessions`), the `sound` channel with `playSound`, and quiet
//! hours (`quietFrom`–`quietTo`).

use std::collections::{HashMap, HashSet, VecDeque};

use leptos::prelude::*;
use serde_json::Value;

use crate::state::agents::{turn_bucket, Bucket};

/// The notification kind (a `deliver` key) a bucket change raises, if any.
pub fn transition(prev: Bucket, next: Bucket) -> Option<&'static str> {
    if prev == next {
        return None;
    }
    match next {
        Bucket::Needs => Some("needsYou"),
        Bucket::Failed => Some("failed"),
        Bucket::Review | Bucket::Idle if prev == Bucket::Working => Some("finished"),
        _ => None,
    }
}

/// Minutes since midnight of an `HH:MM` string.
fn minutes(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m) = (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Whether `now` (minutes since local midnight) falls in quiet hours `from`–`to`, which may wrap
/// past midnight. Unparsable or equal bounds mean no quiet hours.
pub fn in_quiet_hours(from: &str, to: &str, now: u32) -> bool {
    match (minutes(from), minutes(to)) {
        (Some(f), Some(t)) if f < t => now >= f && now < t,
        (Some(f), Some(t)) if f > t => now >= f || now < t,
        _ => false,
    }
}

fn now_minutes() -> u32 {
    let d = js_sys::Date::new_0();
    d.get_hours() * 60 + d.get_minutes()
}

fn window_focused() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.has_focus().ok())
        .unwrap_or(true)
}

fn channel(prefs: &serde_json::Map<String, Value>, kind: &str, ch: &str) -> bool {
    prefs
        .get("deliver")
        .and_then(|d| d.get(kind))
        .and_then(|r| r.get(ch))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The mobile toggle that gates a notification kind.
fn mobile_toggle(kind: &str) -> &'static str {
    match kind {
        "needsYou" => "notifyPermission",
        "failed" => "notifyError",
        _ => "notifyFinished",
    }
}

/// Where the user is when an alert comes due.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Focus {
    /// The app is in the foreground (desktop: the window has focus; mobile: it's visible).
    pub foreground: bool,
    /// The alert's session is the one open on screen.
    pub viewing: bool,
}

/// Whether the alerts of a session may show, given whether a plugin started it.
fn wants_plugin_sessions(prefs: &serde_json::Map<String, Value>, from_plugin: bool) -> bool {
    let on = prefs.get("notifyPluginSessions").and_then(Value::as_bool);
    !from_plugin || on.unwrap_or(true)
}

/// What an alert of `kind` about `agent_id` should do now: `None` to stay silent, else whether
/// to play sound.
pub fn decide(
    prefs: &serde_json::Map<String, Value>,
    kind: &str,
    agent_id: &str,
    mobile: bool,
    focus: Focus,
    now: u32,
) -> Option<bool> {
    let flag = |k: &str, default: bool| prefs.get(k).and_then(Value::as_bool).unwrap_or(default);
    let muted = prefs
        .get("notifyMuted")
        .and_then(Value::as_array)
        .is_some_and(|m| m.iter().any(|a| a.as_str() == Some(agent_id)));
    if muted {
        return None;
    }
    if mobile {
        if !flag("notifyEnabled", true) || !flag(mobile_toggle(kind), true) {
            return None;
        }
        if focus.foreground && focus.viewing {
            return None;
        }
    } else if focus.foreground || !channel(prefs, kind, "desktop") {
        return None;
    }
    let text = |k: &str| {
        prefs
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    if in_quiet_hours(&text("quietFrom"), &text("quietTo"), now) {
        return None;
    }
    Some(flag("playSound", true) && channel(prefs, kind, "sound"))
}

/// As [`decide`], for a mention of the user or a task assigned to them. The host has already
/// applied the channels and quiet hours of their profile (Settings › Mentions).
pub fn decide_mention(
    prefs: &serde_json::Map<String, Value>,
    agent_id: &str,
    mobile: bool,
    foreground: bool,
    now: u32,
) -> Option<bool> {
    let flag = |k: &str| prefs.get(k).and_then(Value::as_bool).unwrap_or(true);
    let text = |k: &str| prefs.get(k).and_then(Value::as_str).unwrap_or("");
    let muted = prefs
        .get("notifyMuted")
        .and_then(Value::as_array)
        .is_some_and(|m| m.iter().any(|a| a.as_str() == Some(agent_id)));
    if foreground
        || muted
        || (mobile && !flag("notifyEnabled"))
        || in_quiet_hours(text("quietFrom"), text("quietTo"), now)
    {
        return None;
    }
    Some(flag("playSound"))
}

/// The host's `mention.new`: a toast, and an OS notification when the app is not in front.
pub fn mention(host_id: &str, payload: &Value) {
    use crate::shell::toast::{Toast, ToastKind};
    let app = crate::state::get();
    let text = |k: &str| payload.get(k).and_then(Value::as_str).unwrap_or("");
    let title = if text("kind") == "assign" {
        "You were assigned a task"
    } else {
        "You were mentioned"
    };
    let (excerpt, agent) = (text("excerpt"), text("sessionId"));
    let host = app.hosts.find_untracked(host_id);
    let host_name = host.as_ref().map(|h| h.name.clone()).unwrap_or_default();
    let elsewhere = app.hosts.active_id.get_untracked().as_deref() != Some(host_id);

    let mut lines = vec![excerpt];
    if elsewhere {
        lines.push(&host_name);
    }
    lines.retain(|l| !l.is_empty());
    let mut toast = Toast::new(ToastKind::Info, title);
    if !lines.is_empty() {
        toast = toast.detail(lines.join(" · "));
    }
    if !agent.is_empty() {
        let (host, agent) = (host_id.to_owned(), agent.to_owned());
        toast = toast.action("Open", move || {
            let app = crate::state::get();
            if app.hosts.active_id.get_untracked().as_deref() != Some(host.as_str()) {
                app.conn.activate(&host);
            }
            app.ui.open_chat(agent.clone());
        });
    }
    app.toasts.push(toast);

    let mobile = crate::state::notify::mobile();
    let foreground = if mobile {
        app_visible()
    } else {
        window_focused()
    };
    let prefs = app.prefs.all.get_untracked();
    let Some(sound) = decide_mention(&prefs, agent, mobile, foreground, now_minutes()) else {
        return;
    };
    let (body, sub) = if excerpt.is_empty() {
        (host_name.as_str(), "")
    } else {
        (excerpt, host_name.as_str())
    };
    let body = Some(body).filter(|b| !b.is_empty());
    if agent.is_empty() {
        crate::native::notify_with(title, body, sound);
        return;
    }
    let server_id = host.as_ref().and_then(|h| h.server_id.as_deref());
    let sub = Some(sub).filter(|s| !s.is_empty());
    crate::native::notify_agent(title, body, sound, agent, server_id, sub);
}

/// One session's state in a snapshot, as the tracker needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Snap {
    pub agent: String,
    pub bucket: Bucket,
    /// Identifies the occurrence (attention timestamp, pending permission ids, …) so the same
    /// event seen again after a reconnect is recognised.
    pub stamp: String,
    pub title: String,
    /// What the notification body previews (see [`preview_of`]); may be empty.
    pub preview: String,
}

/// An alert that came due.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub host: String,
    pub agent: String,
    pub kind: &'static str,
    pub title: String,
    pub preview: String,
}

const FIRED_CAP: usize = 512;

/// Turns successive session snapshots into alerts. Remembers every session's last bucket across
/// disconnects, so a host coming back reports only what changed while it was away, and every
/// alert it has raised, so one event is one notification however often it is seen.
#[derive(Debug, Default)]
pub struct Tracker {
    last: HashMap<(String, String), Bucket>,
    hosts: HashSet<String>,
    fired: HashSet<String>,
    order: VecDeque<String>,
}

impl Tracker {
    /// Feeds the sessions of the hosts in view; hosts absent from `hosts` keep their memory.
    pub fn observe<'a>(
        &mut self,
        hosts: impl IntoIterator<Item = (&'a str, Vec<Snap>)>,
    ) -> Vec<Event> {
        let mut out = Vec::new();
        for (host, snaps) in hosts {
            // A host's first snapshot ever only records.
            let known = !self.hosts.insert(host.to_owned());
            for s in snaps {
                let key = (host.to_owned(), s.agent.clone());
                // A new session on a known host counts as coming from Idle.
                let prev = self.last.insert(key, s.bucket).unwrap_or(Bucket::Idle);
                if !known {
                    continue;
                }
                let Some(kind) = transition(prev, s.bucket) else {
                    continue;
                };
                let id = format!("{host}\u{1f}{}\u{1f}{kind}\u{1f}{}", s.agent, s.stamp);
                if !self.fired.insert(id.clone()) {
                    continue;
                }
                self.order.push_back(id);
                if self.order.len() > FIRED_CAP {
                    if let Some(old) = self.order.pop_front() {
                        self.fired.remove(&old);
                    }
                }
                out.push(Event {
                    host: host.to_owned(),
                    agent: s.agent,
                    kind,
                    title: s.title,
                    preview: s.preview,
                });
            }
        }
        out
    }
}

/// The occurrence stamp of a session's current state (see [`Snap::stamp`]).
fn stamp_of(a: &crate::state::agents::Agent, bucket: Bucket) -> String {
    if bucket == Bucket::Needs {
        let ids: Vec<&str> = a
            .pending_permissions
            .iter()
            .filter_map(|p| p.get("id").and_then(Value::as_str))
            .collect();
        if !ids.is_empty() {
            return ids.join(",");
        }
    }
    a.raw
        .get("attentionTimestamp")
        .and_then(Value::as_str)
        .unwrap_or(&a.updated_at)
        .to_owned()
}

/// The text a notification body previews for a session in `bucket`: the pending question or
/// permission when it needs you, the error when it failed, else the daemon's
/// `lastReplyPreview` of the agent's last reply. Empty when there is nothing to show.
fn preview_of(a: &crate::state::agents::Agent, bucket: Bucket) -> String {
    let s = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    let text = match bucket {
        Bucket::Needs => a.pending_permissions.first().and_then(|p| {
            p.get("input")
                .and_then(|i| i.get("questions"))
                .and_then(|q| q.get(0))
                .and_then(|q| s(q, "question"))
                .or_else(|| {
                    (p.get("kind").and_then(Value::as_str) == Some("plan"))
                        .then(|| s(p, "title").unwrap_or_else(|| "Plan ready for review".into()))
                })
                .or_else(|| Some(crate::state::explain::request(p).headline()))
        }),
        Bucket::Failed => s(&a.raw, "lastError"),
        _ => None,
    };
    text.or_else(|| s(&a.raw, "lastReplyPreview"))
        .map(|t| t.split_whitespace().collect::<Vec<_>>().join(" "))
        .unwrap_or_default()
}

/// A notification's title, body and sub-text. With a preview the body is the preview and the
/// host moves to the sub-text; without one the body is the host name.
fn copy(kind: &str, title: &str, host: &str, preview: &str) -> (String, String, String) {
    let head = match kind {
        "needsYou" => "Needs you",
        "failed" => "Failed",
        _ => "Finished",
    };
    let t = format!("{head}: {title}");
    if preview.is_empty() {
        (t, host.to_owned(), String::new())
    } else {
        (t, preview.to_owned(), host.to_owned())
    }
}

fn app_visible() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .map(|d| !d.hidden())
        .unwrap_or(true)
}

/// Starts the watcher; call once from the app root after the stores exist.
pub fn install() {
    let app = crate::state::get();
    let tracker = StoredValue::new_local(Tracker::default());
    let mobile = crate::state::notify::mobile();
    Effect::new(move |_| {
        let fire = app.agents.by_host.with(|hosts| {
            let snaps = hosts.iter().map(|(host, sessions)| {
                let list = sessions
                    .iter()
                    .filter(|(_, s)| s.agent.archived_at.is_none())
                    .map(|(id, s)| {
                        let bucket = turn_bucket(&s.agent);
                        Snap {
                            agent: id.clone(),
                            bucket,
                            stamp: stamp_of(&s.agent, bucket),
                            title: s.agent.title_or_untitled(),
                            preview: preview_of(&s.agent, bucket),
                        }
                    })
                    .collect();
                (host.as_str(), list)
            });
            tracker
                .try_update_value(|t| t.observe(snaps))
                .unwrap_or_default()
        });
        if fire.is_empty() {
            return;
        }
        let prefs = app.prefs.all.get_untracked();
        let now = now_minutes();
        let foreground = if mobile {
            app_visible()
        } else {
            window_focused()
        };
        let active_host = app.hosts.active_id.get_untracked();
        let selected = app.ui.selected.get_untracked();
        for ev in fire {
            let from_plugin =
                untrack(|| crate::state::plugin_sessions::owner(&ev.host, &ev.agent)).is_some();
            if !wants_plugin_sessions(&prefs, from_plugin) {
                continue;
            }
            let focus = Focus {
                foreground,
                viewing: active_host.as_deref() == Some(ev.host.as_str())
                    && selected.as_deref() == Some(ev.agent.as_str()),
            };
            let Some(sound) = decide(&prefs, ev.kind, &ev.agent, mobile, focus, now) else {
                continue;
            };
            let host = app.hosts.find_untracked(&ev.host);
            let host_name = host.as_ref().map(|h| h.name.clone()).unwrap_or_default();
            let server_id = host.and_then(|h| h.server_id);
            let (t, body, sub) = copy(ev.kind, &ev.title, &host_name, &ev.preview);
            crate::native::notify_agent(
                &t,
                Some(body.as_str()).filter(|b| !b.is_empty()),
                sound,
                &ev.agent,
                server_id.as_deref(),
                Some(sub.as_str()).filter(|s| !s.is_empty()),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn transitions() {
        assert_eq!(transition(Bucket::Working, Bucket::Needs), Some("needsYou"));
        assert_eq!(
            transition(Bucket::Working, Bucket::Review),
            Some("finished")
        );
        assert_eq!(transition(Bucket::Working, Bucket::Idle), Some("finished"));
        assert_eq!(transition(Bucket::Idle, Bucket::Failed), Some("failed"));
        assert_eq!(transition(Bucket::Idle, Bucket::Working), None);
        assert_eq!(transition(Bucket::Needs, Bucket::Needs), None);
        assert_eq!(transition(Bucket::Idle, Bucket::Review), None);
    }

    #[test]
    fn quiet_hours() {
        assert!(in_quiet_hours("22:00", "07:30", 23 * 60));
        assert!(in_quiet_hours("22:00", "07:30", 60));
        assert!(!in_quiet_hours("22:00", "07:30", 12 * 60));
        assert!(in_quiet_hours("09:00", "17:00", 10 * 60));
        assert!(!in_quiet_hours("09:00", "17:00", 17 * 60));
        assert!(!in_quiet_hours("", "07:30", 60));
        assert!(!in_quiet_hours("8:00", "8:00", 8 * 60));
    }

    const NOON: u32 = 12 * 60;
    const AWAY: Focus = Focus {
        foreground: false,
        viewing: false,
    };

    fn p(v: Value) -> serde_json::Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn desktop_decides_by_deliver_matrix() {
        let prefs = p(json!({
            "deliver": { "finished": { "desktop": true, "sound": true }, "failed": { "inbox": true } },
            "playSound": true, "quietFrom": "22:00", "quietTo": "07:00"
        }));
        assert_eq!(
            decide(&prefs, "finished", "a", false, AWAY, NOON),
            Some(true)
        );
        assert_eq!(decide(&prefs, "finished", "a", false, AWAY, 23 * 60), None);
        assert_eq!(decide(&prefs, "failed", "a", false, AWAY, NOON), None);
        let mut quiet = prefs.clone();
        quiet.insert("playSound".into(), json!(false));
        assert_eq!(
            decide(&quiet, "finished", "a", false, AWAY, NOON),
            Some(false)
        );
    }

    #[test]
    fn desktop_stays_quiet_while_focused() {
        let prefs = p(json!({ "deliver": { "finished": { "desktop": true } } }));
        let focused = Focus {
            foreground: true,
            viewing: false,
        };
        assert_eq!(decide(&prefs, "finished", "a", false, focused, NOON), None);
    }

    #[test]
    fn a_mention_alerts_when_the_app_is_not_in_front() {
        let mention = |prefs: Value, mobile, foreground| {
            decide_mention(&p(prefs), "a", mobile, foreground, NOON)
        };
        assert_eq!(mention(json!({}), false, false), Some(true));
        assert_eq!(mention(json!({}), true, false), Some(true));
        assert_eq!(mention(json!({}), false, true), None);
        let quiet = json!({ "playSound": false });
        assert_eq!(mention(quiet, false, false), Some(false));
        for off in [
            json!({ "notifyMuted": ["a"] }),
            json!({ "notifyEnabled": false }),
            json!({ "quietFrom": "11:00", "quietTo": "13:00" }),
        ] {
            assert_eq!(mention(off, true, false), None);
        }
    }

    #[test]
    fn mobile_follows_master_and_kind_toggles() {
        let on = p(json!({ "notifyEnabled": true }));
        for kind in ["finished", "needsYou", "failed"] {
            assert_eq!(
                decide(&on, kind, "a", true, AWAY, NOON),
                Some(false),
                "{kind}"
            );
        }
        let off = p(json!({ "notifyEnabled": false }));
        assert_eq!(decide(&off, "needsYou", "a", true, AWAY, NOON), None);
        let no_finished = p(json!({ "notifyFinished": false }));
        assert_eq!(
            decide(&no_finished, "finished", "a", true, AWAY, NOON),
            None
        );
        assert!(decide(&no_finished, "failed", "a", true, AWAY, NOON).is_some());
        let no_perm = p(json!({ "notifyPermission": false }));
        assert_eq!(decide(&no_perm, "needsYou", "a", true, AWAY, NOON), None);
        let no_err = p(json!({ "notifyError": false }));
        assert_eq!(decide(&no_err, "failed", "a", true, AWAY, NOON), None);
        let sound = p(json!({ "deliver": { "needsYou": { "sound": true } } }));
        assert_eq!(
            decide(&sound, "needsYou", "a", true, AWAY, NOON),
            Some(true)
        );
        let quiet = p(json!({ "quietFrom": "22:00", "quietTo": "07:00" }));
        assert_eq!(decide(&quiet, "finished", "a", true, AWAY, 23 * 60), None);
    }

    #[test]
    fn muted_sessions_never_notify() {
        let prefs = p(json!({
            "notifyMuted": ["a"],
            "deliver": { "finished": { "desktop": true } }
        }));
        assert_eq!(decide(&prefs, "finished", "a", true, AWAY, NOON), None);
        assert_eq!(decide(&prefs, "finished", "a", false, AWAY, NOON), None);
        assert!(decide(&prefs, "finished", "b", true, AWAY, NOON).is_some());
        assert!(decide(&prefs, "finished", "b", false, AWAY, NOON).is_some());
    }

    #[test]
    fn plugin_sessions_notify_unless_turned_off() {
        let off = p(json!({ "notifyPluginSessions": false }));
        assert!(wants_plugin_sessions(&p(json!({})), true));
        assert!(!wants_plugin_sessions(&off, true));
        assert!(wants_plugin_sessions(&off, false));
    }

    #[test]
    fn mobile_suppresses_only_the_session_on_screen() {
        let prefs = p(json!({}));
        let viewing = Focus {
            foreground: true,
            viewing: true,
        };
        let elsewhere = Focus {
            foreground: true,
            viewing: false,
        };
        let backgrounded = Focus {
            foreground: false,
            viewing: true,
        };
        assert_eq!(decide(&prefs, "finished", "a", true, viewing, NOON), None);
        assert!(decide(&prefs, "finished", "a", true, elsewhere, NOON).is_some());
        assert!(decide(&prefs, "finished", "a", true, backgrounded, NOON).is_some());
    }

    fn snap(agent: &str, bucket: Bucket, stamp: &str) -> Snap {
        Snap {
            agent: agent.into(),
            bucket,
            stamp: stamp.into(),
            title: agent.into(),
            preview: String::new(),
        }
    }

    fn agent(v: Value) -> crate::state::agents::Agent {
        crate::state::agents::Agent::from_value(&v).expect("agent")
    }

    #[test]
    fn copy_previews_reply_and_moves_host_to_subtext() {
        assert_eq!(
            copy("finished", "Fix bug", "box", "All tests pass."),
            (
                "Finished: Fix bug".into(),
                "All tests pass.".into(),
                "box".into()
            )
        );
        assert_eq!(
            copy("finished", "Fix bug", "box", ""),
            ("Finished: Fix bug".into(), "box".into(), String::new())
        );
    }

    #[test]
    fn preview_picks_reply_question_or_error() {
        let base = json!({
            "id": "a", "provider": "claude", "cwd": "/", "status": "idle",
            "createdAt": "t", "updatedAt": "t", "pendingPermissions": [],
            "lastReplyPreview": "Done.  Shipped   it."
        });
        assert_eq!(
            preview_of(&agent(base.clone()), Bucket::Review),
            "Done. Shipped it."
        );
        let mut q = base.clone();
        q["pendingPermissions"] = json!([{ "id": "p", "kind": "question", "name": "AskUserQuestion",
            "input": { "questions": [{ "question": "Which db?" }] } }]);
        assert_eq!(preview_of(&agent(q), Bucket::Needs), "Which db?");
        let mut perm = base.clone();
        perm["pendingPermissions"] = json!([{ "id": "p", "kind": "tool", "name": "Bash" }]);
        assert_eq!(preview_of(&agent(perm), Bucket::Needs), "Use Bash");
        let mut err = base.clone();
        err["lastError"] = json!("boom");
        assert_eq!(preview_of(&agent(err), Bucket::Failed), "boom");
        let mut none = base;
        none.as_object_mut().unwrap().remove("lastReplyPreview");
        assert_eq!(preview_of(&agent(none), Bucket::Review), "");
    }

    fn kinds(evs: Vec<Event>) -> Vec<(String, &'static str)> {
        evs.into_iter().map(|e| (e.agent, e.kind)).collect()
    }

    #[test]
    fn tracker_records_a_hosts_first_snapshot() {
        let mut t = Tracker::default();
        assert!(t
            .observe([("h", vec![snap("a", Bucket::Needs, "p1")])])
            .is_empty());
        assert_eq!(
            kinds(t.observe([(
                "h",
                vec![
                    snap("a", Bucket::Needs, "p1"),
                    snap("b", Bucket::Failed, "t")
                ]
            )])),
            vec![("b".into(), "failed")],
            "a new session on a known host counts from Idle"
        );
    }

    #[test]
    fn tracker_fires_once_per_event_across_reconnects() {
        let mut t = Tracker::default();
        t.observe([("h", vec![snap("a", Bucket::Working, "t0")])]);
        assert_eq!(
            kinds(t.observe([("h", vec![snap("a", Bucket::Review, "t1")])])),
            vec![("a".into(), "finished")]
        );
        // Disconnect: the host drops out of view, then comes back empty and refills.
        assert!(t.observe(std::iter::empty()).is_empty());
        assert!(t.observe([("h", vec![])]).is_empty());
        assert!(t
            .observe([("h", vec![snap("a", Bucket::Review, "t1")])])
            .is_empty());
        // A stale replay of the same occurrence (Working, then Review again) stays silent.
        t.observe([("h", vec![snap("a", Bucket::Working, "t0")])]);
        assert!(t
            .observe([("h", vec![snap("a", Bucket::Review, "t1")])])
            .is_empty());
        // A new occurrence does fire.
        t.observe([("h", vec![snap("a", Bucket::Working, "t2")])]);
        assert_eq!(
            kinds(t.observe([("h", vec![snap("a", Bucket::Review, "t3")])])),
            vec![("a".into(), "finished")]
        );
    }

    #[test]
    fn tracker_reports_what_changed_while_away() {
        let mut t = Tracker::default();
        t.observe([("h", vec![snap("a", Bucket::Working, "t0")])]);
        t.observe(std::iter::empty());
        assert_eq!(
            kinds(t.observe([("h", vec![snap("a", Bucket::Needs, "p1")])])),
            vec![("a".into(), "needsYou")]
        );
    }

    #[test]
    fn tracker_keeps_hosts_apart() {
        let mut t = Tracker::default();
        t.observe([("h1", vec![snap("a", Bucket::Working, "t")])]);
        assert!(t
            .observe([("h2", vec![snap("a", Bucket::Failed, "t")])])
            .is_empty());
        assert_eq!(
            kinds(t.observe([("h1", vec![snap("a", Bucket::Failed, "t")])])),
            vec![("a".into(), "failed")]
        );
    }
}

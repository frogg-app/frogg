//! OS notifications for session events, raised locally from the live host connections (no push
//! service). It watches every connected host's sessions and raises one alert per transition into
//! "needs you", "failed" or "finished", deduplicated so a reconnect never repeats one.
//!
//! Desktop honours the `desktop` channel of `deliver[kind]` and stays quiet while the window is
//! focused (a focused window has toasts and the Inbox). Android and iOS honour the agent
//! notification toggles (`notifyEnabled`, `notifyFinished`, `notifyPermission`, `notifyError`,
//! state/notify.rs) and stay quiet only while that very session is open in the foreground.
//! Everywhere: per-session mute (`notifyMuted`), the `sound` channel with `playSound`, and quiet
//! hours (`quietFrom`–`quietTo`).

use std::collections::{HashMap, HashSet, VecDeque};

use leptos::prelude::*;
use serde_json::Value;

use crate::state::agents::{bucket_of, Bucket};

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

/// One session's state in a snapshot, as the tracker needs it.
#[derive(Debug, Clone, PartialEq)]
pub struct Snap {
    pub agent: String,
    pub bucket: Bucket,
    /// Identifies the occurrence (attention timestamp, pending permission ids, …) so the same
    /// event seen again after a reconnect is recognised.
    pub stamp: String,
    pub title: String,
}

/// An alert that came due.
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub host: String,
    pub agent: String,
    pub kind: &'static str,
    pub title: String,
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

fn copy(kind: &str, title: &str, host: &str) -> (String, String) {
    let head = match kind {
        "needsYou" => "Needs you",
        "failed" => "Failed",
        _ => "Finished",
    };
    (format!("{head}: {title}"), host.to_owned())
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
                        let bucket = bucket_of(&s.agent);
                        Snap {
                            agent: id.clone(),
                            bucket,
                            stamp: stamp_of(&s.agent, bucket),
                            title: s.agent.title_or_untitled(),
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
            let (t, body) = copy(ev.kind, &ev.title, &host_name);
            crate::native::notify_agent(
                &t,
                Some(body.as_str()).filter(|b| !b.is_empty()),
                sound,
                &ev.agent,
                server_id.as_deref(),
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
        }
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

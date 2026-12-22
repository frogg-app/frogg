//! Settings › Mentions (user-profiles phase 3): where @mentions and assignments reach you
//! (push to your live devices, a Discord tag when your Discord is verified), quiet hours
//! in your local time, and the inbox. Preferences follow your profile, so they need a
//! name first; the page still shows, with a note, when there is none.

use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::Button;
use crate::state::config::{self, ago_ms, need, ns, s, Action};
use crate::views::settings::kit::*;

/// The browser's offset in minutes east of UTC.
pub fn local_offset_minutes() -> i64 {
    -(js_sys::Date::new_0().get_timezone_offset() as i64)
}

pub fn wants(prefs: &Value, kind: &str, channel: &str) -> bool {
    prefs
        .get("channels")
        .and_then(|c| c.get(kind))
        .and_then(Value::as_array)
        .is_some_and(|a| a.iter().any(|c| c == channel))
}

/// The channels map with one channel switched for one kind.
pub fn toggled(prefs: &Value, kind: &str, channel: &str, on: bool) -> Value {
    let mut channels = prefs.get("channels").cloned().unwrap_or_else(|| json!({}));
    let mut list: Vec<String> = channels
        .get(kind)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    list.retain(|c| c != channel);
    if on {
        list.push(channel.to_owned());
    }
    channels[kind] = json!(list);
    channels
}

pub fn mention_line(m: &Value, now_ms: f64) -> String {
    let verb = if s(m, "kind") == "assign" {
        "Assigned to you"
    } else {
        "Mentioned you"
    };
    let mut parts = vec![verb.to_owned()];
    if let Some(t) = m.get("createdAt").and_then(Value::as_f64) {
        parts.push(ago_ms(now_ms - t));
    }
    if m.get("held") == Some(&Value::Bool(true)) {
        parts.push("held in quiet hours".to_owned());
    }
    parts.join(" · ")
}

#[component]
pub fn Mentions() -> impl IntoView {
    if config::feature_untracked("userProfilesV3") != Some(true) {
        return view! { <Note>"This daemon does not route mentions yet. Update it to set notifications here."</Note> }.into_any();
    }
    let prefs = config::use_rpc(
        |c| async move { ns(&c, "notify.prefs.get.request", json!({})).await },
        Signal::derive(|| true),
        None,
    );
    let inbox = config::use_rpc(
        |c| async move { ns(&c, "mention.list.request", json!({})).await },
        Signal::derive(|| true),
        Some(30_000),
    );
    let act = Action::new();
    let save = move |patch: Value| {
        let mut patch = patch;
        patch["tzOffsetMinutes"] = json!(local_offset_minutes());
        if let Ok(tz) =
            js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new())
                .resolved_options()
                .dyn_into_tz()
        {
            patch["tz"] = json!(tz);
        }
        act.run(
            "prefs",
            async move { ns(&need()?, "notify.prefs.set.request", patch).await },
            move |_| prefs.reload(),
        );
    };
    let has_user = Signal::derive(move || {
        prefs
            .data
            .get()
            .is_some_and(|p| p.get("userId").is_some_and(Value::is_string))
    });
    let channel_toggle = move |kind: &'static str, channel: &'static str| {
        view! {
            <Toggle
                value=Signal::derive(move || prefs.data.get().is_some_and(|p| wants(&p, kind, channel)))
                disabled=Signal::derive(move || !has_user.get() || act.busy())
                on_change=Callback::new(move |on: bool| {
                    let p = prefs.data.get_untracked().unwrap_or_default();
                    save(json!({ "channels": toggled(&p, kind, channel, on) }));
                })
            />
        }
    };
    let quiet = move |key: &'static str| {
        view! {
            <TextField
                value=Signal::derive(move || prefs.data.get().map(|p| s(&p, key)).unwrap_or_default())
                placeholder="HH:MM"
                width=72.0
                mono=true
                disabled=Signal::derive(move || !has_user.get())
                on_change=Callback::new(move |v: String| save(json!({ key: v })))
            />
        }
    };
    let ack_all = Callback::new(move |_| {
        act.run(
            "ack",
            async move { ns(&need()?, "mention.ack.request", json!({})).await },
            move |_| inbox.reload(),
        );
    });
    view! {
        <Lede>"Where @mentions and task assignments reach you. Unverified accounts are never pinged."</Lede>
        {move || (!has_user.get() && prefs.data.get().is_some()).then(|| view! {
            <Note>"Set a name in Settings › Profile to get mentions. Everything else keeps working without one."</Note>
        })}
        <Section title="Mentions">
            <Row label="Push to my devices" hint="Open Frogg apps signed in as you, and phones registered for notifications while the app is closed">{channel_toggle("mention", "push")}</Row>
            <Row label="Tag me on Discord" hint="Only with a verified Discord account (Settings › Profile)">{channel_toggle("mention", "discord")}</Row>
        </Section>
        <Section title="Assignments">
            <Row label="Push to my devices">{channel_toggle("assign", "push")}</Row>
            <Row label="Tag me on Discord">{channel_toggle("assign", "discord")}</Row>
        </Section>
        <Section title="Quiet hours">
            <Row label="From" hint="In quiet hours mentions only land in your inbox">{quiet("quietFrom")}</Row>
            <Row label="To" hint=Signal::derive(move || {
                if prefs.data.get().is_some_and(|p| p.get("quietNow") == Some(&Value::Bool(true))) {
                    "Quiet now".to_owned()
                } else {
                    "Leave both empty for none".to_owned()
                }
            })>{quiet("quietTo")}</Row>
            <ErrorLine text=act.error />
        </Section>
        <Section title="Inbox">
            <RpcStatus rpc=inbox what="mentions">
                {move || {
                    let list = inbox.data.get().and_then(|d| d.get("mentions").and_then(Value::as_array).cloned()).unwrap_or_default();
                    let now = js_sys::Date::now();
                    if list.is_empty() {
                        return view! { <Note>"No mentions yet."</Note> }.into_any();
                    }
                    let unread = list.iter().any(|m| m.get("ackedAt").is_none_or(Value::is_null));
                    view! {
                        {list.into_iter().map(|m| {
                            let excerpt = s(&m, "excerpt");
                            let title = if excerpt.is_empty() { s(&m, "sessionId") } else { excerpt };
                            let session = s(&m, "sessionId");
                            view! {
                                <Item title=title sub=mention_line(&m, now)>
                                    {(!session.is_empty()).then(|| view! {
                                        <Button label="Open" on_press=Callback::new(move |_| {
                                            crate::state::get().ui.open_chat(session.clone());
                                        }) />
                                    })}
                                </Item>
                            }
                        }).collect_view()}
                        {unread.then(|| view! { <Acts><Button label="Mark all read" on_press=ack_all /></Acts> })}
                    }.into_any()
                }}
            </RpcStatus>
        </Section>
    }
    .into_any()
}

/// `resolvedOptions().timeZone`, when the platform reports one.
trait TzName {
    fn dyn_into_tz(self) -> Result<String, ()>;
}

impl TzName for js_sys::Object {
    fn dyn_into_tz(self) -> Result<String, ()> {
        js_sys::Reflect::get(&self, &"timeZone".into())
            .ok()
            .and_then(|v| v.as_string())
            .ok_or(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_a_channel_keeps_the_rest() {
        let p = json!({ "channels": { "mention": ["push", "discord"], "assign": ["push"] } });
        let c = toggled(&p, "mention", "discord", false);
        assert_eq!(c["mention"], json!(["push"]));
        assert_eq!(c["assign"], json!(["push"]));
        assert!(wants(&json!({ "channels": c }), "assign", "push"));
        let c = toggled(&p, "assign", "discord", true);
        assert_eq!(c["assign"], json!(["push", "discord"]));
    }

    #[test]
    fn inbox_lines() {
        let m = json!({ "kind": "assign", "createdAt": 0.0, "held": true });
        assert_eq!(
            mention_line(&m, 60_000.0),
            "Assigned to you · 1m ago · held in quiet hours"
        );
    }
}

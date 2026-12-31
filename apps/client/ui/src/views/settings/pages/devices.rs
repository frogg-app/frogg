//! Settings › Devices (user-profiles phase 1): every device this one may see on the host,
//! with its level, user and signing key. Owners lower, raise and revoke any device; any
//! device can revoke itself; "Revoke all" signs out every other device. Needs
//! `server_info.features.userProfiles`.
//!
//! Phase 3: a device asks for a higher level (`device.request_raise`); another device of
//! the same user (or any owner) signs a grant with this install's Ed25519 key and sends
//! it as `device.raise`, capped at its own level.
//!
//! A device asks to join a person's profile (`device.request_join`); an owner or any device
//! already in that profile answers.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Select, SelectOption};
use crate::state::config::{self, ago_ms, need, ns, s, Action};
use crate::views::settings::kit::*;
use crate::views::settings::pages::host::device_icon;

pub const LEVELS: &[(&str, &str)] = &[
    ("viewer", "Viewer"),
    ("developer", "Developer"),
    ("owner", "Owner"),
];

/// "Developer" for either wire name (old daemons send `operator`).
pub fn level_label(level: &str) -> &'static str {
    match level {
        "owner" => "Owner",
        "developer" | "operator" => "Developer",
        _ => "Viewer",
    }
}

pub fn level_rank(level: &str) -> u8 {
    match level {
        "owner" => 2,
        "developer" | "operator" => 1,
        _ => 0,
    }
}

/// Levels strictly above `from` and at most `cap`.
pub fn levels_between(from: &str, cap: &str) -> Vec<(&'static str, &'static str)> {
    LEVELS
        .iter()
        .copied()
        .filter(|(v, _)| level_rank(v) > level_rank(from) && level_rank(v) <= level_rank(cap))
        .collect()
}

/// Whether this device (`me`: id, level, user) may sign a grant for `d`.
pub fn may_sign_for(me: &Me, d: &Value) -> bool {
    let target_user = d.get("userId").and_then(Value::as_str);
    d.get("current") != Some(&Value::Bool(true))
        && s(d, "pairedVia") != "local"
        && (me.level == "owner" || (me.user_id.is_some() && me.user_id.as_deref() == target_user))
        && !levels_between(&s(d, "level"), &me.level).is_empty()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Me {
    pub id: String,
    pub level: String,
    pub user_id: Option<String>,
}

fn person(name: &str) -> &str {
    match name.trim() {
        "" => "an unnamed person",
        name => name,
    }
}

/// The people a device can ask to join: everyone in a `users.directory` answer but its own.
pub fn joinable(directory: &Value, mine: Option<&str>) -> Vec<(String, String)> {
    let users = directory.get("users").and_then(Value::as_array);
    users
        .into_iter()
        .flatten()
        .map(|u| (s(u, "userId"), person(&s(u, "displayName")).to_owned()))
        .filter(|(id, _)| !id.is_empty() && Some(id.as_str()) != mine)
        .collect()
}

/// Whether this device (`me`) may answer `d`'s request to join a profile.
pub fn may_answer_join(me: &Me, d: &Value) -> bool {
    let user = d.get("joinUserId").and_then(Value::as_str);
    user.is_some()
        && d.get("current") != Some(&Value::Bool(true))
        && (me.level == "owner" || me.user_id.as_deref() == user)
}

fn level_tint(level: &str) -> &'static str {
    match level {
        "owner" => "amber",
        "developer" | "operator" => "cyan2",
        _ => "muted",
    }
}

/// The device's sub-line: platform-free facts the daemon has.
pub fn device_sub(d: &Value, now_ms: f64) -> String {
    let mut parts = Vec::new();
    if d.get("current") == Some(&Value::Bool(true)) {
        parts.push("this device".to_owned());
    }
    if let Some(r) = d.get("requestedLevel").and_then(Value::as_str) {
        parts.push(format!("asks for {}", level_label(r).to_lowercase()));
    }
    if d.get("joinUserId").is_some_and(Value::is_string) {
        parts.push(format!("asks to join {}", person(&s(d, "joinUserName"))));
    }
    if d.get("connected") == Some(&Value::Bool(true)) {
        parts.push("active now".to_owned());
    } else if let Some(t) = d.get("lastSeenAt").and_then(Value::as_f64) {
        parts.push(ago_ms(now_ms - t));
    }
    match d.get("userName").and_then(Value::as_str) {
        Some(u) if !u.is_empty() => parts.push(u.to_owned()),
        _ => parts.push("unassigned".to_owned()),
    }
    if d.get("pairedVia").and_then(Value::as_str) == Some("local") {
        parts.push("local token · loopback only".to_owned());
    } else if d.get("hasKey") == Some(&Value::Bool(true)) {
        parts.push(format!(
            "key epoch {}",
            d.get("keyEpoch").and_then(Value::as_u64).unwrap_or(0)
        ));
    } else {
        parts.push("no signing key yet".to_owned());
    }
    parts.join(" · ")
}

pub fn list_rpc() -> config::Rpc {
    let supported = config::feature_untracked("userProfiles") == Some(true);
    config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "device.list.request", json!({})).await },
        Signal::derive(move || supported),
        Some(15_000),
    )
}

#[component]
pub fn Devices() -> impl IntoView {
    if config::feature_untracked("userProfiles") != Some(true) {
        return view! {
            <Note>"This daemon does not list devices per user yet. Update it to manage devices here."</Note>
            <crate::views::guests::SandboxesSection />
        }
        .into_any();
    }
    let devices = list_rpc();
    let v5 = config::feature_untracked("userProfilesV5") == Some(true);
    let people = config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "users.directory.request", json!({})).await },
        Signal::derive(move || v5),
        None,
    );
    let all = Action::new();
    let caller_level = Signal::derive(move || {
        devices
            .data
            .get()
            .map(|d| s(&d, "callerLevel"))
            .unwrap_or_default()
    });
    let revoke_all = Callback::new(move |_| {
        all.run(
            "all",
            async move { ns(&need()?, "device.revoke_all.request", json!({})).await },
            move |_| devices.reload(),
        );
    });
    view! {
        <Lede>"Each device holds its own key. Revoking a device signs it out and rotates its key."</Lede>
        <Section title="Devices">
            <RpcStatus rpc=devices what="devices">
                {move || {
                    let list = devices.data.get().and_then(|d| d.get("devices").and_then(Value::as_array).cloned()).unwrap_or_default();
                    let owner = caller_level.get() == "owner";
                    let me = list.iter().find(|d| d.get("current") == Some(&Value::Bool(true))).map(|d| Me {
                        id: s(d, "id"),
                        level: caller_level.get(),
                        user_id: d.get("userId").and_then(Value::as_str).map(str::to_owned),
                    }).unwrap_or_default();
                    list.into_iter().map(|d| view! {
                        <DeviceLine device=d owner=owner me=me.clone() people=people.data on_change=Callback::new(move |_| devices.reload()) />
                    }).collect_view()
                }}
            </RpcStatus>
        </Section>
        <crate::views::guests::SandboxesSection />
        <Section title="Sign out everywhere">
            <Row label="Revoke all other devices" hint="Signs out every other device you may manage and rotates their keys">
                <Confirm label="Revoke all" confirm="Revoke all others" on_confirm=revoke_all pending=Signal::derive(move || all.busy()) />
            </Row>
            <ErrorLine text=all.error />
        </Section>
    }
    .into_any()
}

#[component]
fn DeviceLine(
    device: Value,
    owner: bool,
    me: Me,
    people: RwSignal<Option<Value>>,
    on_change: Callback<()>,
) -> impl IntoView {
    let act = Action::new();
    let id = StoredValue::new(s(&device, "id"));
    let name = s(&device, "name");
    let level = s(&device, "level");
    let current = device.get("current") == Some(&Value::Bool(true));
    let local = s(&device, "pairedVia") == "local";
    let sel = RwSignal::new(level.clone());
    let sub_text = device_sub(&device, js_sys::Date::now());
    let fp = s(&device, "keyFingerprint");
    let sub = Signal::derive(move || act.error.get().unwrap_or_else(|| sub_text.clone()));
    let set_level = Callback::new(move |l: String| {
        sel.set(l.clone());
        act.run(
            "level",
            async move {
                ns(
                    &need()?,
                    "device.set_level.request",
                    json!({ "deviceId": id.get_value(), "level": l }),
                )
                .await
            },
            move |_| on_change.run(()),
        );
    });
    let revoke = Callback::new(move |_| {
        act.run(
            "revoke",
            async move {
                ns(
                    &need()?,
                    "device.revoke.request",
                    json!({ "deviceId": id.get_value() }),
                )
                .await
            },
            move |_| on_change.run(()),
        );
    });
    // Phase 3: signed raises and requests.
    let requested = device
        .get("requestedLevel")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let epoch = device.get("keyEpoch").and_then(Value::as_u64).unwrap_or(0) as u32;
    let v3 = config::feature_untracked("userProfilesV3") == Some(true);
    let can_sign = v3 && !me.id.is_empty() && may_sign_for(&me, &device);
    let raise_to: Vec<SelectOption> = levels_between(&level, &me.level)
        .into_iter()
        .map(|(v, l)| SelectOption::new(v, l))
        .collect();
    let raise_sel = RwSignal::new(
        requested
            .clone()
            .filter(|r| {
                levels_between(&level, &me.level)
                    .iter()
                    .any(|(v, _)| v == r)
            })
            .or_else(|| raise_to.first().map(|o| o.value.clone()))
            .unwrap_or_default(),
    );
    let signer = StoredValue::new(me.id.clone());
    let sign_raise = Callback::new(move |_| {
        let level = raise_sel.get_untracked();
        act.run(
            "raise",
            async move {
                let key = crate::state::connection::signing_key()
                    .ok_or("This app has no device signing key")?;
                let expires = js_sys::Date::now() as i64 + 5 * 60 * 1000;
                let mut body =
                    key.sign_grant(&id.get_value(), &level, epoch, expires, &signer.get_value());
                body["type"] = json!("device.raise.request");
                ns(&need()?, "device.raise.request", body).await
            },
            move |_| on_change.run(()),
        );
    });
    let deny = Callback::new(move |_| {
        act.run(
            "deny",
            async move {
                ns(
                    &need()?,
                    "device.deny_raise.request",
                    json!({ "deviceId": id.get_value() }),
                )
                .await
            },
            move |_| on_change.run(()),
        );
    });
    let ask_options: Vec<SelectOption> = levels_between(&level, "owner")
        .into_iter()
        .map(|(v, l)| SelectOption::new(v, l))
        .collect();
    let ask_sel = RwSignal::new(requested.clone().unwrap_or_default());
    let ask = Callback::new(move |l: String| {
        ask_sel.set(l.clone());
        act.run(
            "ask",
            async move {
                ns(
                    &need()?,
                    "device.request_raise.request",
                    json!({ "level": l }),
                )
                .await
            },
            move |_| on_change.run(()),
        );
    });
    let cancel_ask = Callback::new(move |_| {
        act.run(
            "ask",
            async move {
                ns(
                    &need()?,
                    "device.request_raise.request",
                    json!({ "level": "" }),
                )
                .await
            },
            move |_| on_change.run(()),
        );
    });
    // Joining a person's profile: this device asks, an owner or that person's device answers.
    let joining = StoredValue::new(s(&device, "joinUserId"));
    let asks_join = !joining.with_value(String::is_empty);
    let answers_join = may_answer_join(&me, &device);
    let my_user = StoredValue::new(me.user_id.clone());
    let send_join = move |kind: &'static str, fields: Value| {
        act.run(
            "join",
            async move { ns(&need()?, kind, fields).await },
            move |_| on_change.run(()),
        );
    };
    let join_sel = RwSignal::new(String::new());
    // Not on picking a name: an owner joins at once, and a profile left empty is gone.
    let join_ask = Callback::new(move |_| {
        let user = join_sel.get_untracked();
        send_join("device.request_join.request", json!({ "userId": user }));
    });
    let join_cancel = Callback::new(move |_| {
        send_join("device.request_join.request", json!({ "userId": "" }));
    });
    let join_allow = Callback::new(move |_| {
        send_join(
            "device.approve_join.request",
            json!({ "deviceId": id.get_value(), "userId": joining.get_value() }),
        );
    });
    let join_deny = Callback::new(move |_| {
        send_join(
            "device.deny_join.request",
            json!({ "deviceId": id.get_value() }),
        );
    });
    let join_row = move || {
        if !current || local {
            return None;
        }
        if asks_join {
            return Some(view! { <Button label="Cancel join request" on_press=join_cancel disabled=Signal::derive(move || act.busy()) /> }.into_any());
        }
        let options: Vec<SelectOption> = people
            .get()
            .map(|d| joinable(&d, my_user.get_value().as_deref()))
            .unwrap_or_default()
            .into_iter()
            .map(|(id, name)| SelectOption::new(id, name))
            .collect();
        (!options.is_empty()).then(|| view! {
            <Select options=options value=join_sel on_change=Callback::new(move |u: String| join_sel.set(u)) chip=true placeholder="Join a person…" />
            {move || (!join_sel.with(String::is_empty)).then(|| view! {
                <Confirm
                    label=if owner { "Join" } else { "Ask to join" }
                    confirm=if my_user.with_value(Option::is_some) { "Leave my profile and join" } else { "Use this person's profile" }
                    on_confirm=join_ask
                    pending=Signal::derive(move || act.busy())
                />
            })}
        }.into_any())
    };
    // Phase 4 handoff: send the open session to another live device of yours.
    let handoff = config::feature_untracked("userProfilesV4") == Some(true)
        && !current
        && !local
        && device.get("connected") == Some(&Value::Bool(true))
        && (owner
            || (me.user_id.is_some()
                && device.get("userId").and_then(Value::as_str) == me.user_id.as_deref()));
    let send_handoff = Callback::new(move |_| {
        let Some(agent) = crate::state::get().ui.selected.get_untracked() else {
            return;
        };
        act.run(
            "handoff",
            async move {
                ns(
                    &need()?,
                    "handoff.send.request",
                    json!({ "deviceId": id.get_value(), "agentId": agent }),
                )
                .await
            },
            |_| {},
        );
    });
    let title = if current {
        format!("{name} · this device")
    } else {
        name.clone()
    };
    view! {
        <Item ico=device_icon(&name) title=title sub=sub>
            {(!fp.is_empty()).then(|| view! { <span class="set-row-hint t-mono" title="Device signing key">{fp.clone()}</span> })}
            {(v3 && current && !owner && !local && !ask_options.is_empty()).then(|| if requested.is_some() {
                view! { <Button label="Cancel request" on_press=cancel_ask disabled=Signal::derive(move || act.busy()) /> }.into_any()
            } else {
                view! { <Select options=ask_options.clone() value=ask_sel on_change=ask chip=true placeholder="Ask for…" /> }.into_any()
            })}
            {join_row}
            {answers_join.then(|| view! {
                <Button kind=ButtonKind::Primary label="Allow to join" on_press=join_allow busy=Signal::derive(move || act.busy()) />
                <Button label="Refuse" on_press=join_deny disabled=Signal::derive(move || act.busy()) />
            })}
            {can_sign.then(|| view! {
                {(!owner).then(|| view! { <Select options=raise_to.clone() value=raise_sel on_change=Callback::new(move |l: String| raise_sel.set(l)) chip=true /> })}
                {(!owner || requested.is_some()).then(|| view! {
                    <Button kind=ButtonKind::Primary label="Sign & raise" on_press=sign_raise busy=Signal::derive(move || act.busy()) />
                })}
                {requested.is_some().then(|| view! { <Button label="Deny" on_press=deny disabled=Signal::derive(move || act.busy()) /> })}
            })}
            {if owner && !local {
                let options: Vec<SelectOption> = LEVELS.iter().map(|(v, l)| SelectOption::new(*v, *l)).collect();
                view! { <Select options=options value=sel on_change=set_level chip=true /> }.into_any()
            } else {
                view! { <Pill text=level_label(&level).to_owned() tint=level_tint(&level).to_owned() /> }.into_any()
            }}
            {handoff.then(|| view! {
                <Button label=format!("Continue on {name}") on_press=send_handoff disabled=Signal::derive(move || act.busy() || crate::state::get().ui.selected.get().is_none()) />
            })}
            {(!local && (owner || current)).then(|| view! {
                <Confirm
                    label=if current { "Sign out" } else { "Revoke" }
                    confirm=if current { "Revoke this device" } else { "Revoke access" }
                    on_confirm=revoke
                    pending=Signal::derive(move || act.busy())
                />
            })}
        </Item>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_rules_mirror_the_daemon() {
        let me = Me {
            id: "crd_d".into(),
            level: "developer".into(),
            user_id: Some("u1".into()),
        };
        let mine = json!({ "id": "crd_v", "level": "viewer", "userId": "u1" });
        let theirs = json!({ "id": "crd_x", "level": "viewer", "userId": "u2" });
        assert!(may_sign_for(&me, &mine));
        assert!(!may_sign_for(&me, &theirs));
        assert!(!may_sign_for(
            &me,
            &json!({ "level": "developer", "userId": "u1" })
        ));
        assert!(!may_sign_for(
            &me,
            &json!({ "level": "viewer", "userId": "u1", "current": true })
        ));
        let owner = Me {
            id: "crd_o".into(),
            level: "owner".into(),
            user_id: None,
        };
        assert!(may_sign_for(&owner, &theirs));
        assert_eq!(
            levels_between("viewer", "developer"),
            vec![("developer", "Developer")]
        );
        assert_eq!(
            levels_between("operator", "owner"),
            vec![("owner", "Owner")]
        );
    }

    #[test]
    fn joining_is_answered_by_an_owner_or_that_person() {
        let me = |level: &str, user: Option<&str>| Me {
            id: "x".into(),
            level: level.into(),
            user_id: user.map(str::to_owned),
        };
        let asks = json!({ "id": "crd_n", "joinUserId": "u1", "joinUserName": "Ada" });
        assert!(may_answer_join(&me("owner", None), &asks));
        assert!(may_answer_join(&me("viewer", Some("u1")), &asks));
        assert!(!may_answer_join(&me("developer", Some("u2")), &asks));
        assert!(!may_answer_join(
            &me("viewer", None),
            &json!({ "joinUserId": null })
        ));
        assert!(device_sub(&asks, 0.0).starts_with("asks to join Ada · "));
        let dir = json!({ "users": [{ "userId": "u1", "displayName": "Ada" }, { "userId": "u2", "displayName": " " }] });
        assert_eq!(
            joinable(&dir, Some("u1")),
            [("u2".to_owned(), "an unnamed person".to_owned())]
        );
    }

    #[test]
    fn levels_read_both_wire_names() {
        assert_eq!(level_label("operator"), "Developer");
        assert_eq!(level_label("developer"), "Developer");
        assert_eq!(level_label("owner"), "Owner");
        assert_eq!(level_label("viewer"), "Viewer");
    }

    #[test]
    fn sub_line_says_unassigned_and_key_state() {
        let d = json!({ "current": true, "connected": true, "hasKey": true, "keyEpoch": 3 });
        assert_eq!(
            device_sub(&d, 0.0),
            "this device · active now · unassigned · key epoch 3"
        );
        let d = json!({ "lastSeenAt": 0.0, "userName": "Ada", "hasKey": false });
        assert_eq!(
            device_sub(&d, 120_000.0),
            "2m ago · Ada · no signing key yet"
        );
        let d = json!({ "pairedVia": "local", "userName": null });
        assert_eq!(
            device_sub(&d, 0.0),
            "unassigned · local token · loopback only"
        );
    }
}

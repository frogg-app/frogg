//! Settings › Devices (user-profiles phase 1): every device this one may see on the host,
//! with its level, user and signing key. Owners lower, raise and revoke any device; any
//! device can revoke itself; "Revoke all" signs out every other device. Needs
//! `server_info.features.userProfiles`.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Select, SelectOption};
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
        return view! { <Note>"This daemon does not list devices per user yet. Update it to manage devices here."</Note> }.into_any();
    }
    let devices = list_rpc();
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
                    list.into_iter().map(|d| view! {
                        <DeviceLine device=d owner=owner on_change=Callback::new(move |_| devices.reload()) />
                    }).collect_view()
                }}
            </RpcStatus>
        </Section>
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
fn DeviceLine(device: Value, owner: bool, on_change: Callback<()>) -> impl IntoView {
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
    let title = if current {
        format!("{name} · this device")
    } else {
        name.clone()
    };
    view! {
        <Item ico=device_icon(&name) title=title sub=sub>
            {(!fp.is_empty()).then(|| view! { <span class="set-row-hint t-mono" title="Device signing key">{fp.clone()}</span> })}
            {if owner && !local {
                let options: Vec<SelectOption> = LEVELS.iter().map(|(v, l)| SelectOption::new(*v, *l)).collect();
                view! { <Select options=options value=sel on_change=set_level chip=true /> }.into_any()
            } else {
                view! { <Pill text=level_label(&level).to_owned() tint=level_tint(&level).to_owned() /> }.into_any()
            }}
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

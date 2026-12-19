//! Settings › Profile (user-profiles phase 1). Shown always, even with one user and an
//! empty profile: this device's name on the host, its level, the user it belongs to
//! (unassigned until phase 2 profiles land) and its signing key. Nothing here is required.

use leptos::prelude::*;
use serde_json::Value;

use crate::components::Ico;
use crate::state::config::{self, s};
use crate::views::settings::kit::*;
use crate::views::settings::pages::devices::{level_label, list_rpc};

/// The `current` device out of a `device.list` answer.
pub fn this_device(data: &Value) -> Option<Value> {
    data.get("devices")?
        .as_array()?
        .iter()
        .find(|d| d.get("current") == Some(&Value::Bool(true)))
        .cloned()
}

#[component]
pub fn Profile() -> impl IntoView {
    let key = crate::state::connection::signing_key()
        .map(|k| k.fingerprint())
        .unwrap_or_else(|| "—".to_owned());
    let supported = config::feature_untracked("userProfiles") == Some(true);
    let local_name = crate::native::device_label();
    view! {
        <Lede>"Sent to this host when you pair or edit. Each host gets it from your app; hosts never share it with each other. Everything here is optional."</Lede>
        <Section title="You">
            <Row label="Display name" hint="Shown on your messages and in @mentions. Editing arrives with profiles; until then your device name is used">
                <span class="set-row-hint">{local_name.clone()}</span>
            </Row>
            <Row label="Email" hint="Optional. Verification arrives with profiles">
                <span class="set-row-hint">"Not set"</span>
            </Row>
        </Section>
        <Section title="This device">
            <Item ico=Ico::KeyRound title="Signing key" sub="Created on this device; each host pins it the first time you connect" mono=true>
                <span class="set-row-hint t-mono">{key}</span>
            </Item>
            {if supported {
                let rpc = list_rpc();
                view! {
                    <RpcStatus rpc=rpc what="this device">
                        {move || {
                            let me = rpc.data.get().as_ref().and_then(this_device);
                            match me {
                                Some(d) => {
                                    let user = d.get("userName").and_then(Value::as_str).filter(|u| !u.is_empty()).map(str::to_owned);
                                    let name = s(&d, "name");
                                    let level = level_label(&s(&d, "level")).to_owned();
                                    view! {
                                        <Row label="Name on this host" hint="Shown on the device chip">
                                            <span class="set-row-hint">{name}</span>
                                        </Row>
                                        <Row label="Level" hint="What this device may do on this host">
                                            <Pill text=level />
                                        </Row>
                                        <Row label="User" hint="Devices start unassigned and work as before">
                                            <span class="set-row-hint">{user.unwrap_or_else(|| "Unassigned".to_owned())}</span>
                                        </Row>
                                    }.into_any()
                                }
                                None => view! { <Block><span class="set-row-hint">"This connection is not bound to a paired device."</span></Block> }.into_any(),
                            }
                        }}
                    </RpcStatus>
                }.into_any()
            } else {
                view! { <Block><span class="set-row-hint">"This host does not support user profiles yet. Update it to see your device here."</span></Block> }.into_any()
            }}
        </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_current_device() {
        let data = json!({ "devices": [{ "id": "a" }, { "id": "b", "current": true }] });
        assert_eq!(this_device(&data).unwrap()["id"], "b");
        assert!(this_device(&json!({ "devices": [] })).is_none());
    }
}

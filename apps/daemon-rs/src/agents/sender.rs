//! Who a prompt came from, stamped on its `user_message` row as `sender`
//! (`messageSender` in `server/session.ts`), and the provider's echo of a submitted
//! prompt (`reconcileSubmittedPromptEcho` in `agent-manager.ts`).

use std::collections::VecDeque;

use serde_json::{json, Map, Value};

use super::timeline::Row;

/// `OWNER_SENDER_PRINCIPAL`: every owner-role connection is the one owner.
const OWNER: &str = "owner";

/// The key a stamped sender travels under from `dispatch` to the row. `dispatch`
/// always overwrites it, so a client cannot set it.
pub const KEY: &str = "_sender";

/// What the front authenticated about a connection, plus its `hello`.
#[derive(Debug, Clone, Default)]
pub struct Identity {
    pub owner: bool,
    /// A non-owner's principal; None when the front does not know it.
    pub principal: Option<(String, String)>,
    /// `isTrustedBridge`: the local token over a direct loopback socket, no browser.
    pub bridge: bool,
    /// The plugin runtime's own connection: it relays for the plugin that asked, by manifest.
    pub plugins: bool,
    /// The registered device's name, which wins over the hello's.
    pub device_name: Option<String>,
    /// The bound device (`crd_…`), for its user (profiles phase 2).
    pub device_id: Option<String>,
    /// `$FROGG_HOME`, where the identity store lives; None leaves senders unattributed.
    pub home: Option<std::path::PathBuf>,
    client_key: Option<String>,
    client_type: Option<String>,
    hello_device_name: Option<String>,
    platform: Option<String>,
}

impl Identity {
    pub fn observe_hello(&mut self, hello: &Value) {
        let text = |key: &str| {
            hello
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        self.client_key = text("clientId").map(|id| crate::hostsvc::hello::client_key(&id));
        self.client_type = text("clientType");
        self.hello_device_name = text("deviceName");
        self.platform = text("platform");
    }

    /// The sender of a prompt on this connection; None when it has no known principal.
    pub fn sender(&self, on_behalf_of: Option<&Value>) -> Option<Value> {
        let client_key = match self.client_key.as_deref() {
            Some(key) => key,
            None if self.plugins => "plugins",
            None => return None,
        };
        let mut out = Map::new();
        out.insert("clientKey".into(), json!(client_key));
        if let Some(kind) = &self.client_type {
            out.insert("clientType".into(), json!(kind));
        }
        if let Some(relayed) = on_behalf_of.filter(|o| o.is_object()) {
            if self.plugins || (self.bridge && self.owner) {
                if let Some(relayed) = relayed_fields(relayed) {
                    out.extend(relayed);
                    self.attribute(&mut out);
                    return Some(Value::Object(out));
                }
            }
            tracing::warn!("Ignoring onBehalfOf: not a trusted bridge, or malformed");
        }
        if self.owner {
            out.insert("principalId".into(), json!(OWNER));
        } else {
            let (id, label) = self.principal.as_ref()?;
            out.insert("principalId".into(), json!(id));
            // An automatic label is no one's name; the device's name says more.
            if !crate::device_name::is_generic(label) {
                out.insert("displayName".into(), json!(label.trim()));
            }
        }
        let device = self
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .or(self.hello_device_name.as_deref());
        if let Some(name) = device {
            out.insert("deviceName".into(), json!(name));
        }
        if let Some(platform) = &self.platform {
            out.insert("platform".into(), json!(platform));
        }
        self.attribute(&mut out);
        Some(Value::Object(out))
    }

    /// Adds `userId`, `userName` and `verified` (user-profiles phase 2). A relayed
    /// sender maps to a user only through a verified identifier of that source; a
    /// paired device through the user it belongs to. Without a user nothing is added,
    /// so senders look exactly as before until someone opts in.
    fn attribute(&self, out: &mut Map<String, Value>) {
        let Some(store) = self
            .home
            .as_deref()
            .and_then(crate::identity::IdentityStore::shared)
        else {
            return;
        };
        let relayed = out
            .get("source")
            .and_then(Value::as_str)
            .zip(out.get("principalId").and_then(Value::as_str))
            .map(|(source, principal)| {
                let external = principal
                    .strip_prefix(source)
                    .and_then(|p| p.strip_prefix(':'))
                    .unwrap_or("");
                (source.to_owned(), external.to_owned())
            });
        let user = match relayed {
            Some((source, external)) => {
                let holder = crate::identity::identifiers::normalize(&source, &external)
                    .and_then(|v| store.verified_holder(&source, &v));
                if holder.is_none() {
                    out.insert("verified".into(), json!(false));
                }
                holder
            }
            None => self
                .device_id
                .as_deref()
                .and_then(|d| store.device(d))
                .and_then(|d| d.user_id)
                .and_then(|u| store.user(&u))
                .map(|u| (u.id, u.display_name)),
        };
        if let Some((id, name)) = user {
            out.insert("userId".into(), json!(id));
            // A profile started without a name took its device's.
            if !crate::device_name::is_generic(&name) {
                out.insert("userName".into(), json!(name));
            }
            out.insert("verified".into(), json!(true));
        }
    }
}

/// Re-stamps `user_message` rows whose sender is `principal` (e.g. `discord:1234`) to
/// `user_id` once that identifier is verified. Returns how many rows changed.
pub fn restamp(rows: &mut [Row], principal: &str, user_id: &str, user_name: &str) -> usize {
    let mut n = 0;
    for row in rows.iter_mut() {
        if row.item.get("type").and_then(Value::as_str) != Some("user_message") {
            continue;
        }
        let Some(sender) = row.item.get_mut("sender").and_then(Value::as_object_mut) else {
            continue;
        };
        if sender.get("principalId").and_then(Value::as_str) != Some(principal)
            || sender.get("userId").and_then(Value::as_str) == Some(user_id)
        {
            continue;
        }
        sender.insert("userId".into(), json!(user_id));
        if !user_name.trim().is_empty() {
            sender.insert("userName".into(), json!(user_name));
        }
        sender.insert("verified".into(), json!(true));
        n += 1;
    }
    n
}

/// `relayedSender`, checked with the protocol's own types.
fn relayed_fields(value: &Value) -> Option<Map<String, Value>> {
    let parsed: frogg_protocol::inbound::SendAgentMessageRequestOnBehalfOf =
        serde_json::from_value(value.clone()).ok()?;
    let value = serde_json::to_value(parsed).ok()?;
    let source = value.get("source")?.as_str()?;
    let external = value
        .get("externalId")?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let name = value.get("displayName")?.as_str()?.trim();
    let mut out = Map::new();
    if source == "plugin" {
        // Namespaced by plugin, so two plugins' people never share a principal.
        let plugin = plugin_fields(value.get("plugin")?)?;
        let id = plugin["id"].as_str()?;
        out.insert(
            "principalId".into(),
            json!(format!("plugin:{id}:{external}")),
        );
        out.insert("plugin".into(), plugin);
    } else {
        out.insert("principalId".into(), json!(format!("{source}:{external}")));
    }
    out.insert(
        "displayName".into(),
        json!(if name.is_empty() { external } else { name }),
    );
    out.insert("source".into(), json!(source));
    if let Some(items) = value
        .get("items")
        .filter(|i| i.as_array().is_some_and(|a| !a.is_empty() && a.len() <= 50))
    {
        out.insert("relayItems".into(), items.clone());
    }
    Some(out)
}

/// `sender.plugin`: id and name, and the icon when it is a small inline image.
fn plugin_fields(plugin: &Value) -> Option<Value> {
    let text = |key: &str| {
        plugin
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let mut out = json!({ "id": text("id")?, "name": text("name")? });
    if let Some(icon) = text("icon").filter(|i| {
        i.len() <= 8192
            && ["png", "webp", "svg+xml"]
                .iter()
                .any(|kind| i.starts_with(&format!("data:image/{kind};base64,")))
    }) {
        out["icon"] = json!(icon);
    }
    Some(out)
}

/// Folds a provider's echo of a submitted prompt into that prompt's row, keeping the
/// provider's id for rewind. False when the item is not such an echo. `prompts` holds the
/// full prompt of the messages whose row shows less than was sent (attachments), by client id.
pub fn reconcile_echo(
    rows: &mut [Row],
    item: &Value,
    prompts: &mut VecDeque<(String, String)>,
) -> bool {
    let text_of = |item: &Value, key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    if item.get("type").and_then(Value::as_str) != Some("user_message") {
        return false;
    }
    let client_id = text_of(item, "clientMessageId");
    let text = text_of(item, "text");
    let row = rows.iter_mut().find(|row| {
        let Some(submitted) = text_of(&row.item, "clientMessageId") else {
            return false;
        };
        match &client_id {
            Some(id) => *id == submitted,
            // A turn's echo has no client id. The prompt may carry a clean-cut summary
            // ahead of the text the user sent.
            None => {
                let full = prompts.iter().find(|(id, _)| *id == submitted);
                row.provider_message_id.is_none()
                    && full
                        .map(|(_, prompt)| prompt.trim().to_string())
                        .or_else(|| text_of(&row.item, "text"))
                        .zip(text.as_ref())
                        .is_some_and(|(sent, echo)| echo.ends_with(&sent))
            }
        }
    });
    let Some(row) = row else { return false };
    if let Some(id) = text_of(item, "messageId") {
        row.provider_message_id = Some(id);
    }
    if let Some(submitted) = text_of(&row.item, "clientMessageId") {
        prompts.retain(|(id, _)| *id != submitted);
    }
    true
}

/// The provider's id for a message a client names (`rewind` in agent-manager.ts).
pub fn provider_message_id(rows: &[Row], message_id: &str) -> Option<String> {
    rows.iter()
        .find(|r| r.item.get("clientMessageId").and_then(Value::as_str) == Some(message_id))
        .and_then(|r| r.provider_message_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(owner: bool, bridge: bool) -> Identity {
        let mut id = Identity {
            owner,
            bridge,
            ..Identity::default()
        };
        id.observe_hello(&json!({ "clientId": "c", "clientType": "cli",
            "deviceName": "Laptop", "platform": "linux" }));
        id
    }

    fn discord() -> Value {
        json!({ "source": "discord", "externalId": "7", "displayName": "st3v3",
                "items": [{ "kind": "post", "id": "1", "author": "st3v3", "text": "test" }] })
    }

    fn row(seq: i64, item: Value) -> Row {
        Row {
            seq,
            timestamp: "t".into(),
            item,
            turn_id: None,
            provider_message_id: None,
        }
    }

    #[test]
    fn a_trusted_bridge_stamps_the_relayed_author() {
        let sender = identity(true, true).sender(Some(&discord())).unwrap();
        assert_eq!(sender["principalId"], "discord:7");
        assert_eq!(sender["displayName"], "st3v3");
        assert_eq!(sender["source"], "discord");
        assert_eq!(sender["relayItems"][0]["text"], "test");
        assert!(sender.get("deviceName").is_none());
    }

    #[test]
    fn anyone_else_is_stamped_as_themselves() {
        let sender = identity(true, false).sender(Some(&discord())).unwrap();
        assert_eq!(sender["principalId"], "owner");
        assert_eq!(sender["deviceName"], "Laptop");
        assert!(sender.get("relayItems").is_none());
        // Bridge trust needs the owner role too; an unknown principal has no sender.
        assert!(identity(false, true).sender(Some(&discord())).is_none());
        let mut guest = identity(false, false);
        guest.principal = Some(("prn_1".into(), "Sam".into()));
        let sender = guest.sender(None).unwrap();
        assert_eq!(sender["principalId"], "prn_1");
        assert_eq!(sender["displayName"], "Sam");
        assert!(Identity::default().sender(None).is_none());
    }

    #[test]
    fn a_plugin_message_carries_the_plugin() {
        let mut relay = json!({ "source": "plugin", "externalId": "self", "displayName": "Proto",
            "plugin": { "id": "fx.proto", "name": "Proto", "icon": "data:image/png;base64,AA==" },
            "items": [{ "kind": "update", "label": "Update", "text": "Live", "files": ["a.txt"] }] });
        let host = Identity {
            plugins: true,
            ..Identity::default()
        };
        let sender = host.sender(Some(&relay)).unwrap();
        assert_eq!(sender["principalId"], "plugin:fx.proto:self");
        assert_eq!(sender["plugin"]["icon"], "data:image/png;base64,AA==");
        assert_eq!(sender["relayItems"][0]["label"], "Update");
        assert_eq!(sender["relayItems"][0]["files"][0], "a.txt");
        // Without a view a plugin's message stays unattributed.
        assert!(host.sender(None).is_none());
        // Only an inline image is an icon, and a plugin source must name its plugin.
        relay["plugin"]["icon"] = json!("https://example.com/a.png");
        assert!(host.sender(Some(&relay)).unwrap()["plugin"]
            .get("icon")
            .is_none());
        relay.as_object_mut().unwrap().remove("plugin");
        assert!(host.sender(Some(&relay)).is_none());
        // A client can't pass itself off as a plugin.
        let sender = identity(true, false).sender(Some(&relay)).unwrap();
        assert_eq!(sender["principalId"], "owner");
    }

    #[test]
    fn echoes_fold_into_the_submitted_row() {
        let mut rows = vec![
            // From provider history: same text, never submitted here.
            row(
                1,
                json!({ "type": "user_message", "text": "test", "messageId": "old" }),
            ),
            row(
                2,
                json!({ "type": "user_message", "text": "test",
                           "messageId": "m1", "clientMessageId": "m1" }),
            ),
        ];
        let echo = json!({ "type": "user_message", "text": "test", "messageId": "uuid" });
        let mut none = VecDeque::new();
        assert!(reconcile_echo(&mut rows, &echo, &mut none));
        assert_eq!(rows[0].provider_message_id, None);
        assert_eq!(provider_message_id(&rows, "m1").as_deref(), Some("uuid"));
        // Already acknowledged: a second message is a row of its own.
        assert!(!reconcile_echo(&mut rows, &echo, &mut none));
        assert!(!reconcile_echo(
            &mut rows,
            &json!({ "type": "assistant_message", "text": "test" }),
            &mut none
        ));
        // The echo of a prompt with an attachment holds more than its row shows.
        rows.push(row(
            3,
            json!({ "type": "user_message", "text": "", "messageId": "m2", "clientMessageId": "m2" }),
        ));
        let mut prompts = VecDeque::from([("m2".to_string(), "Uploaded file: a".to_string())]);
        let echo = json!({ "type": "user_message", "text": "Uploaded file: a", "messageId": "u2" });
        assert!(reconcile_echo(&mut rows, &echo, &mut prompts));
        assert_eq!(provider_message_id(&rows, "m2").as_deref(), Some("u2"));
        assert!(prompts.is_empty());
    }

    #[test]
    fn attributes_verified_users_and_restamps_history() {
        let home = std::env::temp_dir().join(format!("frogg-sender-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("principals.json"),
            r#"{"version":2,"principals":[{"id":"prn_1","credentials":[
                {"id":"crd_1","sha256":"aa","name":"Laptop","role":"operator","pairedVia":"code"}]}]}"#,
        )
        .unwrap();
        let store = crate::identity::IdentityStore::shared(&home).unwrap();
        let mut device = identity(false, false);
        device.principal = Some(("prn_1".into(), "".into()));
        device.device_id = Some("crd_1".into());
        device.home = Some(home.clone());
        // No user yet: nothing added.
        assert!(device.sender(None).unwrap().get("userId").is_none());
        let user = store.create_user("Ada").unwrap();
        store.assign("crd_1", Some(&user.id));
        let s = device.sender(None).unwrap();
        assert_eq!(
            (s["userId"].as_str(), s["verified"].as_bool()),
            (Some(user.id.as_str()), Some(true))
        );

        let mut bridge = identity(true, true);
        bridge.home = Some(home.clone());
        let relayed = json!({ "source": "discord", "externalId": "109312345678904412", "displayName": "ada" });
        let s = bridge.sender(Some(&relayed)).unwrap();
        assert_eq!(s["verified"], false);
        assert!(s.get("userId").is_none());
        let mut rows = vec![Row {
            seq: 1,
            timestamp: "t".into(),
            item: json!({ "type": "user_message", "sender": s }),
            turn_id: None,
            provider_message_id: None,
        }];

        let id = store
            .add_identifier(&user.id, "discord", "109312345678904412", None, None)
            .unwrap();
        store
            .mark_verified(&id.id, "frogg.discord", None, None, None)
            .unwrap();
        let s = bridge.sender(Some(&relayed)).unwrap();
        assert_eq!(
            (s["userId"].as_str(), s["userName"].as_str()),
            (Some(user.id.as_str()), Some("Ada"))
        );
        assert_eq!(
            restamp(&mut rows, "discord:109312345678904412", &user.id, "Ada"),
            1
        );
        assert_eq!(rows[0].item["sender"]["verified"], true);
        assert_eq!(
            restamp(&mut rows, "discord:109312345678904412", &user.id, "Ada"),
            0
        );
        std::fs::remove_dir_all(&home).ok();
    }
}

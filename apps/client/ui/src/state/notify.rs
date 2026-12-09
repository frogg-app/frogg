//! Push notifications from agents: keeps every connected host's `register_push_token` in step
//! with this device's token and the push prefs (`pushEnabled`, `pushFinished`,
//! `pushPermission`, `pushError`, `pushMuted`), and unregisters when push is switched off.
//! Only the mobile shells have a token (FCM on Android, APNs on iOS once wired).

use std::collections::HashMap;

use frogg_client_core::push::{PushPreferences, PushProvider};
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::connection::Conn;
use super::prefs::Prefs;
use super::AppState;
use crate::native::{self, Platform};

pub fn provider() -> Option<PushProvider> {
    match native::platform() {
        Platform::Android => Some(PushProvider::Fcm),
        Platform::Ios => Some(PushProvider::Apns),
        _ => None,
    }
}

/// The push preferences as saved on this device.
pub fn preferences(prefs: &Prefs) -> PushPreferences {
    PushPreferences {
        finished: prefs.get("pushFinished"),
        permission: prefs.get("pushPermission"),
        error: prefs.get("pushError"),
        muted_agent_ids: prefs.get("pushMuted"),
    }
}

pub fn is_muted(prefs: &Prefs, agent_id: &str) -> bool {
    prefs
        .get::<Vec<String>>("pushMuted")
        .iter()
        .any(|a| a == agent_id)
}

pub fn set_muted(prefs: &Prefs, agent_id: &str, muted: bool) {
    let mut list: Vec<String> = prefs.get_untracked("pushMuted");
    list.retain(|a| a != agent_id);
    if muted {
        list.push(agent_id.to_owned());
    }
    prefs.set("pushMuted", list);
}

/// What was last sent to a host on its current connection.
#[derive(Clone, PartialEq)]
enum Sent {
    Registered(String),
    Unregistered,
}

/// This device's push token; None until fetched or where there is none.
#[derive(Clone, Copy)]
pub struct PushToken(pub RwSignal<Option<String>>);

pub fn token() -> Option<RwSignal<Option<String>>> {
    use_context::<PushToken>().map(|t| t.0)
}

/// Starts the sync; call once from the app root.
pub fn install(app: AppState) {
    let Some(provider) = provider() else {
        return;
    };
    let token = RwSignal::new(None::<String>);
    provide_context(PushToken(token));
    spawn_local(async move {
        token.set(native::push_device_token().await);
    });
    let sent = StoredValue::new_local(HashMap::<String, Sent>::new());
    Effect::new(move |_| {
        let Some(tok) = token.get() else { return };
        let enabled = app.prefs.flag("pushEnabled");
        let prefs = preferences(&app.prefs);
        let online: Vec<String> = app.conn.links.with(|l| {
            l.iter()
                .filter(|(_, link)| link.conn == Conn::Online)
                .map(|(id, _)| id.clone())
                .collect()
        });
        // A dropped connection forgets what it was sent: the next one gets it again.
        sent.update_value(|s| s.retain(|h, _| online.contains(h)));
        for host in online {
            let Some(client) = app.conn.client_of(&host) else {
                continue;
            };
            let want = if enabled {
                let key = serde_json::to_string(&(
                    &tok,
                    prefs.finished,
                    prefs.permission,
                    prefs.error,
                    &prefs.muted_agent_ids,
                ))
                .unwrap_or_default();
                Sent::Registered(key)
            } else {
                Sent::Unregistered
            };
            if sent.with_value(|s| s.get(&host) == Some(&want)) {
                continue;
            }
            match &want {
                Sent::Registered(_) => {
                    if client.register_push_token(&tok, provider, &prefs).is_err() {
                        continue;
                    }
                }
                Sent::Unregistered => {
                    // Only a daemon we could have registered with holds our token.
                    if !client.supports_push_preferences() {
                        continue;
                    }
                    let t = tok.clone();
                    spawn_local(async move {
                        let _ = client.unregister_push_token(&t).await;
                    });
                }
            }
            sent.update_value(|s| {
                s.insert(host, want);
            });
        }
    });
}

/// `frogg-next://push?agentId=…[&serverId=…]` (a tapped push, see MainActivity.kt):
/// `(agent_id, server_id)`.
pub fn parse_link(url: &str) -> Option<(String, Option<String>)> {
    let rest = url
        .strip_prefix("frogg-next://push")
        .or_else(|| url.strip_prefix("frogg-next:push"))?;
    let query = rest.strip_prefix('/').unwrap_or(rest).strip_prefix('?')?;
    let get = |k: &str| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
            .map(native::percent_decode)
            .filter(|v| !v.is_empty())
    };
    Some((get("agentId")?, get("serverId")))
}

/// Opens the session a tapped push names: by server id when given, else whichever saved
/// host lists the agent.
pub fn open_link(app: AppState, agent_id: String, server_id: Option<String>) {
    let server_id = server_id.or_else(|| {
        let host = app.agents.by_host.with_untracked(|h| {
            h.iter()
                .find(|(_, s)| s.contains_key(&agent_id))
                .map(|(id, _)| id.clone())
        })?;
        app.hosts.find_untracked(&host)?.server_id
    });
    let server_id = server_id.or_else(|| {
        let id = app.hosts.active_id.get_untracked()?;
        app.hosts.find_untracked(&id)?.server_id
    });
    if let Some(server_id) = server_id {
        crate::shell::agent_link::open(
            app,
            crate::shell::agent_link::Target {
                server_id,
                agent_id,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_push_links() {
        assert_eq!(
            parse_link("frogg-next://push?agentId=a%201&serverId=s"),
            Some(("a 1".into(), Some("s".into())))
        );
        assert_eq!(
            parse_link("frogg-next://push?agentId=a"),
            Some(("a".into(), None))
        );
        assert_eq!(parse_link("frogg-next://push?serverId=s"), None);
        assert_eq!(parse_link("frogg-next://share?text=x"), None);
    }
}

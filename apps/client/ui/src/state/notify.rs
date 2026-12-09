//! Agent notifications on the phone: the prefs behind them (`notifyEnabled`, `notifyFinished`,
//! `notifyPermission`, `notifyError`, `notifyMuted`) and the deep link a tapped notification
//! opens. The notifications themselves are local, raised by native/alerts.rs from the live host
//! connections; nothing is sent through a push service.
//!
//! Android keeps the host sockets up in the background with a foreground service while
//! notifications are on (state/background.rs, KeepAliveService.kt). iOS has no background
//! socket, so there it only notifies while the app is running.

use leptos::prelude::*;

use super::prefs::Prefs;
use super::AppState;
use crate::native::{self, Platform};

/// Whether this device gets the mobile agent-notification settings (Android and iOS).
pub fn mobile() -> bool {
    matches!(native::platform(), Platform::Android | Platform::Ios)
}

pub fn is_muted(prefs: &Prefs, agent_id: &str) -> bool {
    prefs
        .get::<Vec<String>>("notifyMuted")
        .iter()
        .any(|a| a == agent_id)
}

pub fn set_muted(prefs: &Prefs, agent_id: &str, muted: bool) {
    let mut list: Vec<String> = prefs.get_untracked("notifyMuted");
    list.retain(|a| a != agent_id);
    if muted {
        list.push(agent_id.to_owned());
    }
    prefs.set("notifyMuted", list);
}

/// `frogg-next://notification?agentId=…[&serverId=…]` (a tapped notification, see
/// MainActivity.kt): `(agent_id, server_id)`.
pub fn parse_link(url: &str) -> Option<(String, Option<String>)> {
    let rest = url
        .strip_prefix("frogg-next://notification")
        .or_else(|| url.strip_prefix("frogg-next:notification"))?;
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

/// Opens the session a tapped notification names: by server id when given, else whichever
/// saved host lists the agent.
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
    fn parses_notification_links() {
        assert_eq!(
            parse_link("frogg-next://notification?agentId=a%201&serverId=s"),
            Some(("a 1".into(), Some("s".into())))
        );
        assert_eq!(
            parse_link("frogg-next://notification?agentId=a"),
            Some(("a".into(), None))
        );
        assert_eq!(parse_link("frogg-next://notification?serverId=s"), None);
        assert_eq!(parse_link("frogg-next://share?text=x"), None);
    }
}

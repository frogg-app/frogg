//! Session deep links (`frogg://h/<serverId>/agent/<agentId>`, or the site's
//! `https://frogg.app/open/h/…` form). The session opens only once its host answers with it; a
//! host this device hasn't paired, an agent it can't see, or a host that never connects leaves
//! the user where they were with a toast saying which.

use std::time::Duration;

use leptos::prelude::*;

use crate::i18n::{t, t_with};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::{AppState, Conn};

/// How long a saved host may take to connect and list its sessions.
const WAIT: Duration = Duration::from_secs(15);
const TICK: Duration = Duration::from_millis(200);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub server_id: String,
    pub agent_id: String,
}

/// What follows the host prefix of a link, in parts; None for any other url.
fn host_path(url: &str) -> Option<Vec<&str>> {
    let url = url.trim();
    let rest = ["frogg://h/", "frogg-next://h/", "https://frogg.app/open/h/"]
        .iter()
        .find_map(|p| url.strip_prefix(p))?;
    if rest.contains(['?', '#']) {
        return None;
    }
    Some(rest.split('/').filter(|s| !s.is_empty()).collect())
}

/// The daemon whose Performance section `…/h/<serverId>/performance` links to.
pub fn parse_performance(url: &str) -> Option<String> {
    let parts = host_path(url)?;
    let [server, "performance"] = parts.as_slice() else {
        return None;
    };
    decode(server).filter(|s| !s.is_empty())
}

/// Switches to that host and opens its page there; an unpaired one is offered for pairing.
pub fn open_performance(app: AppState, server_id: &str) {
    if crate::state::guest::on_untracked() {
        return;
    }
    let host = app.hosts.hosts.with_untracked(|hs| {
        hs.iter()
            .find(|h| h.server_id.as_deref() == Some(server_id))
            .map(|h| h.id.clone())
    });
    let Some(host) = host else {
        return unpaired(app);
    };
    if app.hosts.active_id.get_untracked().as_ref() != Some(&host) {
        app.conn.activate(&host);
    }
    crate::views::panels::hosts::usage::open(app);
}

fn unpaired(app: AppState) {
    app.toasts.push(
        Toast::new(ToastKind::Error, t("deeplink.unpaired.title"))
            .detail(lines(t("deeplink.unpaired.detail")))
            .action(t("deeplink.pair"), move || {
                app.ui.host_sheet_open.set(true);
            })
            .sticky(),
    );
}

/// The target of a session link; None for any other url.
pub fn parse(url: &str) -> Option<Target> {
    let parts = host_path(url)?;
    let [server, "agent", agent] = parts.as_slice() else {
        return None;
    };
    let server_id = decode(server)?;
    let agent_id = decode(agent)?;
    (!server_id.is_empty() && !agent_id.is_empty()).then_some(Target {
        server_id,
        agent_id,
    })
}

/// Locale values keep a multi-line detail on one line with `\\n`.
fn lines(s: &str) -> String {
    s.replace("\\n", "\n")
}

fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok().map(|s| s.trim().to_owned())
}

/// Opens the linked session, or warns and stays put. A "Locating session…" toast shows from
/// the moment the link arrives until the session opens or the attempt fails.
pub fn open(app: AppState, target: Target) {
    let host = app.hosts.hosts.with_untracked(|hs| {
        hs.iter()
            .find(|h| h.server_id.as_deref() == Some(target.server_id.as_str()))
            .map(|h| (h.id.clone(), h.name.clone()))
    });
    // A sandbox's own chats only: no other host, and no offer to pair one.
    if crate::state::guest::on_untracked()
        && host.as_ref().map(|h| &h.0) != app.hosts.active_id.get_untracked().as_ref()
    {
        return;
    }
    let Some((host_id, host_name)) = host else {
        return unpaired(app);
    };
    if app.conn.link_untracked(&host_id).paused {
        app.conn.retry_once(&host_id);
    }
    app.conn.ensure_dialed(&host_id);
    let tries = (WAIT.as_millis() / TICK.as_millis()) as u32;
    let toast = app.toasts.push(
        Toast::new(ToastKind::Info, t("deeplink.locating.title"))
            .detail(t_with(
                "deeplink.locating.connecting",
                &[("host", &host_name)],
            ))
            .sticky(),
    );
    let w = Wait {
        host_id,
        host_name,
        toast,
        online: false,
    };
    wait(app, w, target, tries);
}

struct Wait {
    host_id: String,
    host_name: String,
    toast: u64,
    online: bool,
}

fn wait(app: AppState, mut w: Wait, target: Target, tries: u32) {
    let host_id = w.host_id.clone();
    let online = app.conn.link_untracked(&host_id).conn == Conn::Online;
    if online && !w.online {
        w.online = true;
        app.toasts.update(
            w.toast,
            None,
            Some(Some(t_with(
                "deeplink.locating.searching",
                &[("host", &w.host_name)],
            ))),
        );
    }
    let ready = online && app.agents.loaded_untracked(&host_id);
    if ready || tries == 0 {
        app.toasts.dismiss(w.toast);
    }
    if ready {
        if app
            .agents
            .get_untracked(&host_id, &target.agent_id)
            .is_some()
        {
            app.conn.activate(&host_id);
            app.ui.open_chat(target.agent_id);
        } else {
            app.toasts.push(
                Toast::new(ToastKind::Error, t("deeplink.missing.title"))
                    .detail(lines(&t_with(
                        "deeplink.missing.detail",
                        &[("host", &w.host_name)],
                    )))
                    .sticky(),
            );
        }
        return;
    }
    if tries == 0 {
        app.toasts.push(
            Toast::new(ToastKind::Error, t("deeplink.offline.title"))
                .detail(lines(&t_with(
                    "deeplink.offline.detail",
                    &[("host", &w.host_name)],
                )))
                .action(t("deeplink.retry"), move || {
                    open(app, target.clone());
                })
                .sticky(),
        );
        return;
    }
    set_timeout(move || wait(app, w, target, tries - 1), TICK);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tg(s: &str, a: &str) -> Option<Target> {
        Some(Target {
            server_id: s.into(),
            agent_id: a.into(),
        })
    }

    #[test]
    fn parses_session_links() {
        assert_eq!(parse("frogg://h/srv/agent/ag1"), tg("srv", "ag1"));
        assert_eq!(
            parse("https://frogg.app/open/h/srv/agent/ag1"),
            tg("srv", "ag1")
        );
        assert_eq!(parse("frogg://h/s%20v/agent/a"), tg("s v", "a"));
    }

    #[test]
    fn parses_performance_links() {
        let srv = Some("srv".to_owned());
        assert_eq!(parse_performance("frogg://h/srv/performance"), srv);
        assert_eq!(parse_performance("frogg-next://h/srv/performance/"), srv);
        assert_eq!(parse_performance("frogg://h/srv/agent/a"), None);
        assert_eq!(parse("frogg://h/srv/performance"), None);
    }

    #[test]
    fn rejects_other_links() {
        assert_eq!(parse("frogg://pair#offer=x"), None);
        assert_eq!(parse("frogg://h/srv/agent/"), None);
        assert_eq!(parse("frogg://h/srv/x/ag"), None);
        assert_eq!(parse("frogg://h/srv/agent/a?x=1"), None);
    }
}

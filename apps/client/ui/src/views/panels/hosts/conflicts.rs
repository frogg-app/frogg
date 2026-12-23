//! Two daemons on one machine (classic `hosts/daemon-conflicts.ts`).
//!
//! Hosts are keyed on the daemon's `serverId`, so a second daemon on another port of the same
//! machine is a separate host. That is easy to create by accident (a hand-started daemon beside
//! the managed one, a dev build on another port) and confusing: agents and workspaces differ
//! depending on which one is active. A proxy in front of a daemon forwards its handshake, so it
//! reports the same serverId and is not a conflict.
//!
//! Detection is derived from the saved hosts, so it also catches a second daemon that appeared
//! after both were added. "Shut down other" goes through that host's own pooled connection and
//! is never offered for the connected (active) daemon.

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{Button, ButtonKind};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::hosts::Host;
use crate::state::Conn;

/// Loopback spellings all mean "this machine".
fn normalize_machine(host: &str) -> String {
    let h = host.trim().trim_start_matches('[').trim_end_matches(']');
    let h = h.to_lowercase();
    match h.as_str() {
        "127.0.0.1" | "::1" | "0.0.0.0" | "::" | "localhost" => "localhost".to_owned(),
        _ => h,
    }
}

/// The machine of a direct `host:port` endpoint.
fn endpoint_machine(endpoint: &str) -> Option<String> {
    let colon = endpoint.rfind(':')?;
    let host = &endpoint[..colon];
    (!host.is_empty()).then(|| normalize_machine(host))
}

/// Machines a host is reachable on directly. A relay endpoint names the relay, not the machine.
pub fn host_machines(h: &Host) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let primary = std::iter::once((h.endpoint.as_str(), h.relay.is_some()));
    let alts = h
        .routes
        .iter()
        .flatten()
        .map(|r| (r.endpoint.as_str(), r.relay.is_some()));
    for (endpoint, relay) in primary.chain(alts) {
        if relay {
            continue;
        }
        if let Some(m) = endpoint_machine(endpoint) {
            if !out.contains(&m) {
                out.push(m);
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConflictGroup {
    pub machine: String,
    /// Two or more distinct daemons reachable on that machine.
    pub hosts: Vec<Host>,
}

/// Every machine running more than one known daemon. Hosts without a serverId are skipped: an
/// address-only entry may be the very same daemon, and a false warning invites a wrong shutdown.
pub fn conflict_groups(hosts: &[Host]) -> Vec<ConflictGroup> {
    let mut groups: Vec<ConflictGroup> = Vec::new();
    for h in hosts {
        let Some(sid) = h.server_id.as_deref() else {
            continue;
        };
        for machine in host_machines(h) {
            match groups.iter_mut().find(|g| g.machine == machine) {
                Some(g) => {
                    if !g.hosts.iter().any(|o| o.server_id.as_deref() == Some(sid)) {
                        g.hosts.push(h.clone());
                    }
                }
                None => groups.push(ConflictGroup {
                    machine,
                    hosts: vec![h.clone()],
                }),
            }
        }
    }
    groups.retain(|g| g.hosts.len() > 1);
    groups
}

/// The conflict group the host `host_id` belongs to, if any.
pub fn group_for(hosts: &[Host], host_id: &str) -> Option<ConflictGroup> {
    conflict_groups(hosts)
        .into_iter()
        .find(|g| g.hosts.iter().any(|h| h.id == host_id))
}

/// Whether "Shut down" may be offered for `target` while `active` is the connected host: never
/// the active host itself, nor anything reporting the active daemon's serverId.
pub fn may_shut_down(target: &Host, active: &Host) -> bool {
    target.id != active.id && target.server_id.is_some() && target.server_id != active.server_id
}

/// Warning card for the active host's detail page; renders nothing without a conflict.
#[component]
pub fn DaemonConflictWarning(host_id: String) -> impl IntoView {
    let app = crate::state::get();
    let hid = StoredValue::new(host_id);
    let group = Memo::new(move |_| app.hosts.hosts.with(|hs| group_for(hs, &hid.get_value())));
    move || {
        let g = group.get()?;
        let active = g.hosts.iter().find(|h| h.id == hid.get_value())?.clone();
        let active = StoredValue::new(active);
        let count = g.hosts.len();
        let rows = g
            .hosts
            .into_iter()
            .map(|h| view! { <ConflictRow h=h active=active.get_value() /> })
            .collect_view();
        Some(view! {
            <div class="hd-banner warn hd-conflict">
                <div class="hd-banner-text">
                    <span class="hd-strong">"More than one daemon on this machine"</span>
                    <span class="muted">{format!(
                        "{count} daemons are running on {}. Each keeps its own agents and workspaces, so work can seem to vanish depending on which host is active.",
                        g.machine
                    )}</span>
                    <div class="hd-conflict-rows">{rows}</div>
                </div>
            </div>
        })
    }
}

#[component]
fn ConflictRow(h: Host, active: Host) -> impl IntoView {
    let app = crate::state::get();
    let is_active = h.id == active.id;
    let allowed = may_shut_down(&h, &active);
    let id = StoredValue::new(h.id.clone());
    let name = StoredValue::new(h.name.clone());
    let online = Memo::new(move |_| app.conn.link(&id.get_value()).conn == Conn::Online);
    let version = move || {
        online.get();
        app.conn
            .client_of(&id.get_value())
            .and_then(|c| c.server_info())
            .and_then(|i| i.version_str().map(|v| format!("v{v}")))
            .unwrap_or_else(|| "version unknown".to_owned())
    };
    let asking = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let shut_down = move || {
        // Re-check at the moment of acting: the active host may have changed since render.
        let current = app.hosts.active();
        let target = app.hosts.find_untracked(&id.get_value());
        let (Some(current), Some(target)) = (current, target) else {
            return;
        };
        if !may_shut_down(&target, &current) {
            return;
        }
        let Some(client) = app.conn.client_of(&target.id) else {
            return;
        };
        busy.set(true);
        spawn_local(async move {
            let res = client.shutdown_server().await;
            busy.set(false);
            match res {
                Ok(_) => app.toasts.push(Toast::new(
                    ToastKind::Info,
                    format!("Shutting down {}…", name.get_value()),
                )),
                Err(e) => app.toasts.push(
                    Toast::new(ToastKind::Error, "Couldn't shut down that daemon")
                        .detail(e.to_string()),
                ),
            };
        });
    };
    view! {
        <div class="hd-conflict-row">
            <div class="hd-conflict-text">
                <span class="hd-strong">
                    {if is_active { format!("{} (this one)", h.name) } else { h.name.clone() }}
                </span>
                <span class="t-mono faint">{format!("{} · ", h.endpoint)}{version}</span>
            </div>
            {allowed.then(|| move || {
                if busy.get() {
                    view! { <Button label="Shutting down…" disabled=true /> }.into_any()
                } else if asking.get() {
                    view! {
                        <span class="set-acts m-enter">
                            <Button label="Cancel" on_press=Callback::new(move |_| asking.set(false)) />
                            <Button
                                kind=ButtonKind::Danger
                                label=format!("Shut down {}", name.get_value())
                                on_press=Callback::new(move |_| {
                                    asking.set(false);
                                    shut_down();
                                })
                            />
                        </span>
                    }
                    .into_any()
                } else {
                    view! {
                        <Button
                            label="Shut down other…"
                            disabled=Signal::derive(move || !online.get())
                            on_press=Callback::new(move |_| asking.set(true))
                        />
                    }
                    .into_any()
                }
            })}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::hosts::{HostRoute, Relay};

    fn host(id: &str, sid: Option<&str>, endpoint: &str) -> Host {
        Host {
            id: id.into(),
            name: id.into(),
            endpoint: endpoint.into(),
            tls: None,
            password: None,
            appearance: None,
            ssh: None,
            restored: None,
            server_id: sid.map(Into::into),
            relay: None,
            fingerprint: None,
            role: None,
            last_online_at: None,
            routes: None,
        }
    }

    #[test]
    fn loopback_spellings_are_one_machine() {
        let hs = vec![
            host("a", Some("s1"), "127.0.0.1:9969"),
            host("b", Some("s2"), "localhost:6767"),
            host("c", Some("s3"), "[::1]:7000"),
        ];
        let g = conflict_groups(&hs);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].machine, "localhost");
        assert_eq!(g[0].hosts.len(), 3);
    }

    #[test]
    fn same_server_id_is_not_a_conflict() {
        // A proxy forwards the handshake: one daemon reachable two ways.
        let hs = vec![
            host("a", Some("s1"), "box:9969"),
            host("b", Some("s1"), "box:8080"),
        ];
        assert!(conflict_groups(&hs).is_empty());
    }

    #[test]
    fn different_machines_and_relays_do_not_conflict() {
        let mut relay = host("r", Some("s3"), "relay.example:443");
        relay.relay = Some(Relay {
            daemon_public_key_b64: "k".into(),
        });
        let hs = vec![
            host("a", Some("s1"), "box:9969"),
            host("b", Some("s2"), "other:9969"),
            relay,
            host("c", Some("s4"), "relay.example:6767"),
        ];
        assert!(conflict_groups(&hs).is_empty());
    }

    #[test]
    fn alternate_routes_count_and_hosts_without_ids_are_skipped() {
        let mut a = host("a", Some("s1"), "relay:443");
        a.relay = Some(Relay {
            daemon_public_key_b64: "k".into(),
        });
        a.routes = Some(vec![HostRoute {
            id: "r".into(),
            endpoint: "box:9969".into(),
            tls: None,
            relay: None,
        }]);
        let hs = vec![
            a,
            host("b", Some("s2"), "BOX:6767"),
            host("c", None, "box:7000"),
        ];
        let g = group_for(&hs, "b").expect("conflict");
        assert_eq!(
            g.hosts.iter().map(|h| h.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "b"]
        );
        assert!(group_for(&hs, "c").is_none());
    }

    #[test]
    fn never_offers_to_shut_down_the_connected_daemon() {
        let active = host("a", Some("s1"), "box:9969");
        let other = host("b", Some("s2"), "box:6767");
        let alias = host("c", Some("s1"), "box:8080");
        let unknown = host("d", None, "box:7000");
        assert!(may_shut_down(&other, &active));
        assert!(!may_shut_down(&active, &active));
        assert!(!may_shut_down(&alias, &active));
        assert!(!may_shut_down(&unknown, &active));
    }
}

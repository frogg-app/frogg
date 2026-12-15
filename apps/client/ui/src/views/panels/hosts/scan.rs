//! "Servers on your network" (classic `apps/ui/src/network-scan`). The daemon doesn't advertise
//! over mDNS; the shell sweeps this machine's /24 for `GET /api/identity` (`lan_scan` in
//! src-tauri/src/lan_scan.rs). Browsers can't open raw sockets and their fetches to LAN
//! addresses hit CORS and local-network rules, so on the web the section only explains that.
//! A scan runs only when asked and can be cancelled.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::json;

use crate::components::{Ico, Icon};
use crate::shell::panel_head::GroupHead;
use crate::shell::toast::{Toast, ToastKind};
use crate::state::hosts::Host;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Discovered {
    pub ip: String,
    pub port: u16,
    pub endpoint: String,
    pub hostname: Option<String>,
    pub version: Option<String>,
    pub server_id: Option<String>,
    pub pairing_required: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanResult {
    pub servers: Vec<Discovered>,
    pub scanned: usize,
    pub total: usize,
    pub subnets: Vec<String>,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Status {
    Idle,
    Scanning,
    Done(ScanResult),
    Failed(String),
}

/// What a discovered row offers.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Already saved under this name.
    Saved(String),
    /// The daemon lets this device in without pairing (loopback, trusted LAN, password).
    Connect,
    Pair,
}

/// Saved first (by endpoint or server id), then the daemon's own answer; unknown means pair.
pub fn action_for(d: &Discovered, saved: &[Host]) -> Action {
    let hit = saved.iter().find(|h| {
        !h.is_relay()
            && (h.endpoint.eq_ignore_ascii_case(&d.endpoint)
                || (d.server_id.is_some() && h.server_id == d.server_id))
    });
    match (hit, d.pairing_required) {
        (Some(h), _) => Action::Saved(h.name.clone()),
        (None, Some(false)) => Action::Connect,
        _ => Action::Pair,
    }
}

/// Saved direct hosts' endpoints: their subnets are good guesses when interfaces aren't enough.
fn hints(saved: &[Host]) -> Vec<String> {
    saved
        .iter()
        .filter(|h| !h.is_relay())
        .map(|h| h.endpoint.clone())
        .collect()
}

pub fn summary(r: &ScanResult) -> String {
    let nets = r
        .subnets
        .iter()
        .map(|s| format!("{s}.0/24"))
        .collect::<Vec<_>>()
        .join(", ");
    match (r.cancelled, r.servers.len()) {
        (true, _) => format!("Stopped after {} of {} addresses", r.scanned, r.total),
        (false, 0) => format!("No servers found on {nets}"),
        (false, 1) => format!("1 server on {nets}"),
        (false, n) => format!("{n} servers on {nets}"),
    }
}

/// A daemon that only admits registered devices: add it by address (connect only) and show its
/// page, which asks for a pairing code to authorize this app.
fn pair(d: &Discovered) {
    connect(d);
    let app = crate::state::get();
    if let Some(h) = app
        .hosts
        .hosts
        .get_untracked()
        .into_iter()
        .find(|h| h.endpoint == d.endpoint)
    {
        crate::state::hostview::get().view(Some(h.id), true);
    }
}

fn connect(d: &Discovered) {
    let app = crate::state::get();
    let name = d.hostname.clone().unwrap_or_else(|| d.ip.clone());
    let mut host = Host::new(name, d.endpoint.clone());
    host.server_id = d.server_id.clone();
    let host = app.hosts.upsert(host);
    app.conn.activate(&host.id);
    app.toasts.push(
        Toast::new(ToastKind::Info, format!("Connecting to {}", host.name)).detail(host.endpoint),
    );
}

#[component]
pub fn NetworkScan() -> impl IntoView {
    if !crate::native::is_tauri() {
        return view! {
            <GroupHead label="Servers on your network" />
            <span class="hosts-empty">
                "Scanning needs the desktop or Android app: browsers can't probe the local network. Add a host by address instead."
            </span>
        }
        .into_any();
    }
    let app = crate::state::get();
    let status = RwSignal::new(Status::Idle);
    // A scan left running when the panel closes is stopped.
    on_cleanup(move || {
        if status.try_get_untracked() == Some(Status::Scanning) {
            spawn_local(async {
                let _ = crate::native::invoke::<()>("lan_scan_cancel", ()).await;
            });
        }
    });
    let start = move || {
        status.set(Status::Scanning);
        let hints = hints(&app.hosts.hosts.get_untracked());
        spawn_local(async move {
            let r = crate::native::invoke::<ScanResult>(
                "lan_scan",
                json!({ "args": { "hints": hints } }),
            )
            .await;
            let _ = status.try_set(match r {
                Ok(r) => Status::Done(r),
                Err(e) => Status::Failed(e),
            });
        });
    };
    let cancel = move || {
        spawn_local(async {
            let _ = crate::native::invoke::<()>("lan_scan_cancel", ()).await;
        });
    };
    let scanning = move || status.get() == Status::Scanning;
    let servers = move || match status.get() {
        Status::Done(r) => r.servers,
        _ => Vec::new(),
    };
    view! {
        <div class="scan-head">
            <GroupHead label="Servers on your network" />
            <button
                class="icon-btn scan-btn"
                aria-label=move || if scanning() { "Stop scanning" } else { "Scan the network" }
                on:click=move |_| if scanning() { cancel() } else { start() }
            >
                {move || if scanning() {
                    view! { <Icon ico=Ico::X size=14.0 /> }.into_any()
                } else {
                    view! { <Icon ico=Ico::RefreshCw size=13.0 /> }.into_any()
                }}
            </button>
        </div>
        {move || match status.get() {
            Status::Idle => view! {
                <button class="hosts-add" on:click=move |_| start()>
                    <Icon ico=Ico::Wifi size=14.0 class="cyan2" />
                    <span class="hosts-add-text">
                        <span class="hosts-add-t">"Scan the network"</span>
                        <span class="hosts-sub">"Look for Frogg daemons on this machine's local network"</span>
                    </span>
                </button>
            }.into_any(),
            Status::Scanning => view! {
                <span class="hosts-empty scan-busy">
                    <Icon ico=Ico::Loader size=12.0 class="scan-spin" />
                    "Scanning the local network…"
                </span>
            }.into_any(),
            Status::Done(r) => view! { <span class="hosts-empty">{summary(&r)}</span> }.into_any(),
            Status::Failed(e) => view! { <span class="hosts-empty hrow-err">{format!("Scan failed: {e}")}</span> }.into_any(),
        }}
        <For
            each=servers
            key=|d| (d.endpoint.clone(), d.server_id.clone())
            children=move |d: Discovered| view! { <ScanRow d=d /> }
        />
    }
    .into_any()
}

#[component]
fn ScanRow(d: Discovered) -> impl IntoView {
    let app = crate::state::get();
    let d = StoredValue::new(d);
    let action = Memo::new(move |_| d.with_value(|d| action_for(d, &app.hosts.hosts.get())));
    let name = d.with_value(|d| d.hostname.clone().unwrap_or_else(|| d.ip.clone()));
    let endpoint = d.with_value(|d| d.endpoint.clone());
    let version = d.with_value(|d| d.version.clone());
    view! {
        <div class="host-item scan-item">
            <div class="hrow scan-row">
                <span class="hrow-line">
                    <span class="hrow-name">{name}</span>
                    {version.map(|v| view! { <span class="hrow-badge t-mono">{v}</span> })}
                </span>
                <span class="hrow-line">
                    <span class="t-mono hrow-endpoint">{endpoint}</span>
                </span>
            </div>
            <span class="scan-act">
                {move || match action.get() {
                    Action::Saved(n) => view! { <span class="t-mono hosts-sub">{format!("saved as {n}")}</span> }.into_any(),
                    Action::Connect => view! {
                        <button class="scan-cta" on:click=move |_| d.with_value(connect)>"Connect"</button>
                    }.into_any(),
                    Action::Pair => view! {
                        <button class="scan-cta" on:click=move |_| d.with_value(pair)>"Add"</button>
                    }.into_any(),
                }}
            </span>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(ep: &str, sid: Option<&str>, pairing: Option<bool>) -> Discovered {
        Discovered {
            ip: ep.split(':').next().unwrap().into(),
            port: 9969,
            endpoint: ep.into(),
            hostname: None,
            version: None,
            server_id: sid.map(Into::into),
            pairing_required: pairing,
        }
    }

    fn saved(name: &str, ep: &str, sid: Option<&str>) -> Host {
        serde_json::from_value(
            serde_json::json!({"id": name, "name": name, "endpoint": ep, "serverId": sid}),
        )
        .unwrap()
    }

    #[test]
    fn actions() {
        let hosts = vec![saved("box", "192.168.1.2:9969", Some("s1"))];
        assert_eq!(
            action_for(&found("192.168.1.2:9969", None, Some(true)), &hosts),
            Action::Saved("box".into())
        );
        // Same daemon reached on another interface.
        assert_eq!(
            action_for(&found("10.0.0.2:9969", Some("s1"), Some(true)), &hosts),
            Action::Saved("box".into())
        );
        assert_eq!(
            action_for(&found("192.168.1.9:9969", None, Some(false)), &hosts),
            Action::Connect
        );
        assert_eq!(
            action_for(&found("192.168.1.9:9969", None, Some(true)), &hosts),
            Action::Pair
        );
        assert_eq!(
            action_for(&found("192.168.1.9:9969", None, None), &hosts),
            Action::Pair
        );
    }

    #[test]
    fn summaries() {
        let mut r = ScanResult {
            servers: vec![],
            scanned: 254,
            total: 254,
            subnets: vec!["192.168.1".into()],
            cancelled: false,
        };
        assert_eq!(summary(&r), "No servers found on 192.168.1.0/24");
        r.servers.push(found("192.168.1.2:9969", None, None));
        assert_eq!(summary(&r), "1 server on 192.168.1.0/24");
        r.cancelled = true;
        r.scanned = 40;
        assert_eq!(summary(&r), "Stopped after 40 of 254 addresses");
    }
}

//! Add / switch host (ui-next `hosts/AddHost.tsx` and the host switcher): the saved hosts with
//! their link state, and the add-host chooser (views/panels/hosts/deploy.rs):
//! - Address: connect only, no authorization. A daemon that wants a registered device then asks
//!   for a pairing code on the host's page ("Authorize with pairing code").
//! - Pairing link (ui-next `PairSheet`): parse, verify the daemon's key, redeem, save, connect.
//! - Deploy to host (desktop): the wizard in views/panels/hosts/deploy.rs.

use leptos::prelude::*;

use super::toast::{Toast, ToastKind};
use crate::components::{Button, ButtonKind, Field, Ico, Icon, Sheet, TextInput};
use crate::state::hosts::{parse_host_address, Host};
use crate::state::pairing::{self, Verify};
use crate::state::Conn;
use leptos::task::spawn_local;

#[component]
pub fn HostSheet() -> impl IntoView {
    let app = crate::state::get();
    let open = app.ui.host_sheet_open;
    let close = Callback::new(move |_| open.set(false));
    view! {
        <Sheet open=open on_close=close title="Hosts".to_string() width=520.0>
            {move || (!crate::state::fleet::on()).then(|| view! { <HostList /> })}
            <AddHost />
        </Sheet>
    }
}

#[component]
fn HostList() -> impl IntoView {
    let app = crate::state::get();
    view! {
        <div class="host-list">
            <For
                each=move || app.hosts.hosts.get()
                key=|h| (h.id.clone(), h.name.clone(), h.endpoint.clone())
                children=move |h: Host| {
                    let id = h.id.clone();
                    let id_pick = id.clone();
                    let id_rm = id.clone();
                    let id_on = id.clone();
                    let link = Memo::new(move |_| app.conn.link(&id));
                    let active = Memo::new(move |_| app.hosts.active_id.get().as_deref() == Some(id_on.as_str()));
                    view! {
                        <div class="host-row cut" class:on=move || active.get()>
                            <button
                                class="host-main"
                                on:click=move |_| {
                                    app.conn.activate(&id_pick);
                                    app.ui.host_sheet_open.set(false);
                                }
                            >
                                <span class=move || format!("dot {}", link.get().conn.id())></span>
                                <span class="host-text">
                                    <span class="host-name">{h.name.clone()}</span>
                                    <span class="t-mono host-addr">
                                        {h.endpoint.clone()}
                                        {move || {
                                            let l = link.get();
                                            match l.conn {
                                                Conn::Online => l.version.map(|v| format!(" · v{v}")).unwrap_or_default(),
                                                Conn::Connecting if l.attempt > 0 => format!(" · retry {}", l.attempt),
                                                Conn::Connecting => " · connecting".into(),
                                                Conn::Offline if l.paused => " · stopped retrying, tap to retry".into(),
                                                Conn::Offline => l.error.map(|e| format!(" · {e}")).unwrap_or_else(|| " · offline".into()),
                                            }
                                        }}
                                    </span>
                                </span>
                                {move || active.get().then(|| view! { <span class="t-label host-active">"active"</span> })}
                            </button>
                            <button
                                class="icon-btn"
                                aria-label="Forget host"
                                on:click=move |_| app.hosts.remove(&id_rm)
                            >
                                <Icon ico=Ico::Trash2 size=14.0 />
                            </button>
                        </div>
                    }
                }
            />
            <Show when=move || app.hosts.hosts.with(Vec::is_empty)>
                <span class="t-label host-empty">"no saved hosts"</span>
            </Show>
        </div>
    }
}

#[component]
fn AddHost() -> impl IntoView {
    let app = crate::state::get();
    // "" is the chooser; "direct" and "pair" are its forms.
    let method = RwSignal::new(String::new());
    let address = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    // A pairing link arriving (deep link, launch) opens the pairing form.
    Effect::new(move |_| {
        if app.ui.pair_link.get().is_some() {
            method.set("pair".into());
        }
    });
    Effect::new(move |_| {
        if !app.ui.host_sheet_open.get() && app.ui.pair_link.get_untracked().is_none() {
            method.set(String::new());
        }
    });
    let submit = Callback::new(move |_| {
        let Some((endpoint, name)) = parse_host_address(&address.get_untracked()) else {
            error.set(Some("Enter host:port, e.g. 192.168.1.20:6767".into()));
            return;
        };
        error.set(None);
        let host = app.hosts.upsert(Host::new(name, endpoint));
        app.conn.activate(&host.id);
        address.set(String::new());
        app.ui.host_sheet_open.set(false);
        app.toasts.push(
            Toast::new(ToastKind::Info, format!("Connecting to {}", host.name))
                .detail(host.endpoint),
        );
    });
    let back = Callback::new(move |_| {
        app.ui.pair_link.set(None);
        method.set(String::new());
    });
    view! {
        <div class="add-host">
            <span class="t-label">"Add a host"</span>
            {move || match method.get().as_str() {
                "direct" => view! {
                    <div class="add-form">
                        <Field label="Address" error=Signal::derive(move || error.get()) hint=Signal::derive(|| Some("Connects only. If the daemon wants this app authorized, its page asks for a pairing code.".to_string()))>
                            <TextInput value=address placeholder="192.168.1.20:6767" mono=true autofocus=true on_enter=submit />
                        </Field>
                        <div class="add-actions">
                            <Button label="Back" icon=Ico::ArrowLeft on_press=back />
                            <Button label="Connect" kind=ButtonKind::Primary icon=Ico::Plus on_press=submit />
                        </div>
                    </div>
                }.into_any(),
                "pair" => view! { <PairForm back=back /> }.into_any(),
                _ => view! { <crate::views::panels::hosts::deploy::Chooser method=method /> }.into_any(),
            }}
        </div>
    }
}

#[component]
fn PairForm(back: Callback<()>) -> impl IntoView {
    let app = crate::state::get();
    let input = RwSignal::new(app.ui.pair_link.get_untracked().unwrap_or_default());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let verify = RwSignal::new(None::<Verify>);
    // Bumped by "Add and scan another" to reopen the camera once a host is added.
    let rescan = RwSignal::new(0u32);
    Effect::new(move |_| {
        if let Some(link) = app.ui.pair_link.get() {
            input.set(link);
        }
    });
    // Links only: a bare pairing code authorizes a host that is already added (its page asks).
    let parsed = Memo::new(move |_| pairing::parse(&input.get(), None, false));
    let is_code = move || {
        matches!(
            parsed.get(),
            Some(frogg_client_core::pairing::PairTarget::Code { .. })
        )
    };
    let target = Memo::new(move |_| {
        parsed
            .get()
            .filter(|t| !matches!(t, frogg_client_core::pairing::PairTarget::Code { .. }))
    });
    // Check the daemon's key whenever the target changes; a stale answer is dropped.
    Effect::new(move |_| {
        let Some(t) = target.get() else {
            verify.set(None);
            return;
        };
        verify.set(None);
        spawn_local(async move {
            let v = pairing::verify(app.hosts, &t).await;
            if target.get_untracked().as_ref() == Some(&t) {
                verify.set(Some(v));
            }
        });
    });
    let run = move |as_owner: bool, again: bool| {
        let Some(t) = target.get_untracked() else {
            error.set(Some(if is_code() {
                "That's a pairing code. Add the host by address first; its page then asks for the code.".into()
            } else {
                "Paste a pairing link".into()
            }));
            return;
        };
        let verified = match verify.get_untracked() {
            Some(Verify::Refused(m)) => {
                error.set(Some(m));
                return;
            }
            Some(Verify::Verified(v)) => v,
            _ => None,
        };
        error.set(None);
        busy.set(true);
        spawn_local(async move {
            let result = pairing::pair(app.hosts, &t, as_owner, verified).await;
            busy.set(false);
            match result {
                Ok(host) => {
                    app.ui.pair_link.set(None);
                    input.set(String::new());
                    if again {
                        rescan.update(|n| *n += 1);
                    } else {
                        app.conn.activate(&host.id);
                        app.ui.host_sheet_open.set(false);
                    }
                    app.toasts.push(
                        Toast::new(ToastKind::Ok, format!("Paired with {}", host.name))
                            .detail(host.endpoint),
                    );
                }
                Err(e) => error.set(Some(e)),
            }
        });
    };
    let details = move || target.get().map(|t| pairing::describe_pair_target(&t));
    // A one-second tick for the offer countdown.
    let (now, set_now) = signal(js_sys::Date::now());
    if let Ok(h) = set_interval_with_handle(
        move || {
            let _ = set_now.try_set(js_sys::Date::now());
        },
        std::time::Duration::from_secs(1),
    ) {
        on_cleanup(move || h.clear());
    }
    let expired = move || {
        details()
            .and_then(|d| d.expires_at)
            .and_then(|iso| countdown(&iso, now.get()))
            .is_some_and(|e| e == "expired")
    };
    view! {
        <div class="add-form">
            <Field
                label="Pairing link"
                error=Signal::derive(move || error.get())
                hint=Signal::derive(move || Some(if is_code() {
                    "That's a pairing code: add the host by address, then authorize it with the code".to_string()
                } else {
                    "Adds the host and authorizes this app in one step".to_string()
                }))
            >
                <TextInput value=input placeholder="frogg-next://pair…" mono=true autofocus=true on_enter=Callback::new(move |_| run(false, false)) />
            </Field>
            <ScanRow input=input error=error rescan=rescan />
            // ui-next `PairConfirm`: the confirm step every pairing route ends in.
            {move || {
                let raw = input.get();
                let raw = raw.trim();
                (target.get().is_none() && looks_like_link(raw)).then(|| view! {
                    <div class="pair-confirm">
                        <span class="pair-title">"Not a pairing link"</span>
                        <span class="pair-note">
                            "This link does not carry a Frogg pairing offer. Ask the host for a fresh link or code."
                        </span>
                    </div>
                })
            }}
            {move || details().map(|d| {
                let v = verify.get();
                let fp = match &v {
                    Some(Verify::Verified(Some(id))) => Some(id.fingerprint.clone()),
                    _ => d.fingerprint.clone(),
                };
                let fp_text = if fp.is_some() {
                    format!("SHA256:{}", pairing::short_fingerprint(fp.as_deref(), 4))
                } else {
                    "shown after connecting".into()
                };
                let (pill, tint) = match &v {
                    Some(Verify::Verified(_)) => ("verified", "mint"),
                    Some(Verify::Refused(_)) => ("mismatch", "coral"),
                    None => ("checking", "amber"),
                    Some(Verify::Unverified(_)) => ("unverified", "amber"),
                };
                let role = if d.claim {
                    "Owner (claiming this host)".to_string()
                } else {
                    match d.role.as_deref() {
                        Some(r) => format!("{} (set by the host)", role_label(r)),
                        None => "Set by the host".into(),
                    }
                };
                let expires_at = d.expires_at.clone();
                let expires = move || expires_at.as_deref().and_then(|iso| countdown(iso, now.get()));
                let expires_line = expires.clone();
                view! {
                    <div class="pair-confirm">
                        <span class="pair-title">{format!("Pair with {}?", d.name)}</span>
                        <div class="pair-line"><span class="pair-k">"Address"</span><span class="pair-v">{d.address.clone()}</span></div>
                        <div class="pair-line">
                            <span class="pair-k">"Host key"</span>
                            <span class="pair-fp">
                                <span class="t-mono pair-fp-t">{fp_text}</span>
                                <span class="pill t-mono" style=format!("--tint:var(--{tint})")>{pill}</span>
                            </span>
                        </div>
                        <div class="pair-line"><span class="pair-k">"Your role"</span><span class="pair-v">{role}</span></div>
                        {move || expires_line().map(|e| {
                            let warn = e == "expired";
                            view! {
                                <div class="pair-line">
                                    <span class="pair-k">"Offer expires"</span>
                                    <span class="pair-v" class:warn=warn>{e}</span>
                                </div>
                            }
                        })}
                        {d.server_id.clone().map(|id| view! {
                            <div class="pair-line"><span class="pair-k">"Server ID"</span><span class="pair-v t-mono">{id}</span></div>
                        })}
                        {match &v {
                            Some(Verify::Refused(m)) => Some(view! { <span class="pair-err">{m.clone()}</span> }.into_any()),
                            Some(Verify::Unverified(m)) => Some(view! { <span class="pair-note">{format!("Couldn't check the host's key yet: {m}")}</span> }.into_any()),
                            _ => None,
                        }}
                        {d.relay.then(|| view! {
                            <span class="pair-note">"Reached through the relay, end-to-end encrypted to this key. No shared network needed."</span>
                        })}
                        {d.can_claim.then(|| view! {
                            <span class="pair-note">"If this host has no owner yet you can claim it instead, which makes this device its owner."</span>
                        })}
                    </div>
                }
            })}
            <div class="add-actions">
                <Button label="Back" icon=Ico::ArrowLeft on_press=back />
                <Show when=move || details().is_some_and(|d| d.can_claim)>
                    <Button label="Claim as owner" disabled=Signal::derive(move || busy.get() || matches!(verify.get(), Some(Verify::Refused(_)))) on_press=Callback::new(move |_| run(true, false)) />
                </Show>
                <Button
                    label=Signal::derive(move || if busy.get() { "Adding…".to_string() } else { "Add and authorize".to_string() })
                    kind=ButtonKind::Primary
                    icon=Ico::Link2
                    disabled=Signal::derive(move || busy.get() || expired() || matches!(verify.get(), Some(Verify::Refused(_))))
                    on_press=Callback::new(move |_| run(false, false))
                />
                {crate::native::scan::camera_available().then(|| view! {
                    <Button
                        label="Add and scan another"
                        icon=Ico::QrCode
                        disabled=Signal::derive(move || busy.get() || expired() || matches!(verify.get(), Some(Verify::Refused(_))))
                        on_press=Callback::new(move |_| run(false, true))
                    />
                })}
            </div>
        </div>
    }
}

/// Scan to pair (#125): the camera on Android, a picture of the QR code or the clipboard
/// elsewhere. A scanned link is validated, then fills "Code or link" and runs the usual confirm.
#[component]
fn ScanRow(
    input: RwSignal<String>,
    error: RwSignal<Option<String>>,
    rescan: RwSignal<u32>,
) -> impl IntoView {
    use crate::native::scan;
    let busy = RwSignal::new(false);
    let denied = RwSignal::new(false);
    let take = move |content: String| match scan::pairing_from_scan(&content) {
        Ok(link) => {
            error.set(None);
            input.set(link);
        }
        Err(m) => error.set(Some(m.into())),
    };
    let camera = Callback::new(move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        denied.set(false);
        spawn_local(async move {
            let r = scan::scan_camera().await;
            busy.set(false);
            match r {
                Ok(c) => take(c),
                Err(scan::ScanError::Cancelled) => {}
                Err(e) => {
                    denied.set(e == scan::ScanError::Denied);
                    error.set(Some(e.text()));
                }
            }
        });
    });
    // "Add and scan another" reopens the camera after each added host.
    Effect::new(move |_| {
        if rescan.get() > 0 {
            camera.run(());
        }
    });
    let picture = Callback::new(move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let picked = crate::native::pick_files(false).await;
            let file = match picked {
                Ok(mut f) if !f.is_empty() => f.remove(0),
                Ok(_) => {
                    busy.set(false);
                    return;
                }
                Err(e) => {
                    busy.set(false);
                    error.set(Some(format!("Couldn't open the picture: {e}")));
                    return;
                }
            };
            let r = match file.bytes(25 * 1024 * 1024).await {
                Ok(bytes) => scan::decode_image(&bytes, &file.mime).await,
                Err(e) => Err(e),
            };
            busy.set(false);
            match r {
                Ok(Some(c)) => take(c),
                Ok(None) => error.set(Some("No QR code found in that picture.".into())),
                Err(e) => error.set(Some(format!("Couldn't read the picture: {e}"))),
            }
        });
    });
    let paste = Callback::new(move |_| {
        spawn_local(async move {
            match crate::native::clipboard_read().await {
                Ok(t) if !t.trim().is_empty() => {
                    error.set(None);
                    input.set(t.trim().to_owned());
                }
                Ok(_) => error.set(Some("The clipboard is empty.".into())),
                Err(_) => error.set(Some(
                    "Couldn't read the clipboard; paste into the field instead.".into(),
                )),
            }
        });
    });
    view! {
        <div class="add-actions pair-scan">
            {scan::camera_available().then(|| view! {
                <Button label="Scan QR" kind=ButtonKind::Primary icon=Ico::QrCode disabled=Signal::derive(move || busy.get()) on_press=camera />
            })}
            <Button label="QR from picture" icon=Ico::Image disabled=Signal::derive(move || busy.get()) on_press=picture />
            <Button label="Paste" on_press=paste />
            <Show when=move || denied.get()>
                <Button label="Open settings" on_press=Callback::new(move |_| spawn_local(scan::open_app_settings())) />
            </Show>
        </div>
    }
}

fn role_label(role: &str) -> &str {
    match role {
        "owner" => "Owner",
        "operator" => "Operator",
        "viewer" => "Viewer",
        other => other,
    }
}

/// Input that is plainly meant as a link (not a typed code).
fn looks_like_link(raw: &str) -> bool {
    raw.contains("://") || raw.starts_with("frogg:")
}

/// ui-next `useCountdown`: "in 9:41" for a future ISO time, "expired" once past.
fn countdown(iso: &str, now_ms: f64) -> Option<String> {
    let t = js_sys::Date::parse(iso);
    if !t.is_finite() {
        return None;
    }
    Some(countdown_from((t - now_ms) / 1000.0))
}

fn countdown_from(left_secs: f64) -> String {
    let left = left_secs.floor() as i64;
    if left <= 0 {
        "expired".into()
    } else {
        format!("in {}:{:02}", left / 60, left % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn countdown_formats() {
        assert_eq!(countdown_from(581.4), "in 9:41");
        assert_eq!(countdown_from(0.2), "expired");
        assert_eq!(countdown_from(-5.0), "expired");
        assert!(looks_like_link("https://x/pair#a"));
        assert!(!looks_like_link("ABCD-1234"));
    }
}

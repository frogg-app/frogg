//! "Use your own domain": connecting this host to the owner's domain at Cloudflare once, so that
//! sandboxes get addresses that stay.

use leptos::prelude::*;
use serde::Deserialize;
use serde_json::json;

use super::CopyButton;
use crate::components::{Button, ButtonKind, Ico, Icon, Sheet};
use crate::native;
use crate::state::config::{self, need, ns, Action};
use crate::state::guest::{self, Domain, DomainState, Guest};

const POLL_MS: u32 = 2_500;

/// `left` gets what a disconnect could not delete.
#[component]
pub fn DomainRow(
    guests: Memo<Option<Vec<Guest>>>,
    left: RwSignal<Vec<String>>,
    reload: Callback<()>,
) -> impl IntoView {
    let rpc = config::use_rpc(
        |c| async move { guest::domain(&c).await },
        Signal::stored(true),
        Some(POLL_MS),
    );
    // Nothing on a host that does not know the request.
    let domain = Memo::new(move |_| {
        rpc.data
            .with(|d| d.as_ref().and_then(|d| Domain::deserialize(d).ok()))
    });
    let act = Action::new();
    let leaving = RwSignal::new(false);
    let busy = Signal::derive(move || act.busy());
    let ask = move |what: &'static str, request: &'static str| {
        act.run(
            what,
            async move { ns(&need()?, request, json!({})).await },
            move |_| rpc.reload(),
        );
    };
    let connect = Callback::new(move |_| ask("connect", "guests.domain.connect.request"));
    let cancel = Callback::new(move |_| ask("cancel", "guests.domain.cancel.request"));
    let disconnect = Callback::new(move |_| {
        act.run(
            "disconnect",
            async move { guest::slow("guests.domain.disconnect.request", json!({})).await },
            move |v| {
                left.set(guest::left(&v));
                leaving.set(false);
                rpc.reload();
                reload.run(());
            },
        );
    });
    let addresses = Memo::new(move |_| {
        guests.with(|g| {
            let all = g.iter().flatten();
            all.filter_map(|g| g.address.clone()).collect::<Vec<_>>()
        })
    });
    let row = move || {
        let d = domain.get()?;
        Some(match d.state {
            DomainState::Connected => {
                let what = d.domain.map_or("Connected.".to_owned(), |d| format!("{d} is connected."));
                view! {
                    <div class="gst-domain">
                        <div class="gst-row-t">
                            <span class="gst-domain-t"><Icon ico=Ico::Check size=14.0 />"Your own domain"</span>
                            <span class="gst-hint">{what}" New sandboxes get an address on it that stays the same."</span>
                        </div>
                        <Button label="Disconnect…" disabled=busy on_press=Callback::new(move |_| leaving.set(true)) />
                    </div>
                }
                .into_any()
            }
            DomainState::Waiting => {
                let link = StoredValue::new(d.link.unwrap_or_default());
                view! {
                    <div class="gst-domain wait" role="status">
                        <div class="gst-row-t">
                            <span class="gst-domain-t">
                                <span class="gst-spin"><Icon ico=Ico::Loader size=14.0 /></span>
                                "Waiting for Cloudflare"
                            </span>
                            <span class="gst-hint">"Open Cloudflare, pick your domain and press Authorize. This page carries on by itself."</span>
                        </div>
                        <div class="set-acts">
                            <Button kind=ButtonKind::Primary icon=Ico::ExternalLink label="Open Cloudflare" on_press=Callback::new(move |_| native::open_external(&link.get_value())) />
                            <CopyButton text=Signal::derive(move || link.get_value()) label="Copy link" />
                            <Button label="Cancel" disabled=busy on_press=cancel />
                        </div>
                    </div>
                }
                .into_any()
            }
            DomainState::None | DomainState::Failed if d.connect.is_some() => view! {
                <div class="gst-domain">
                    <div class="gst-row-t">
                        <span class="gst-domain-t"><Icon ico=Ico::Check size=14.0 />"Links stay the same"</span>
                        <span class="gst-hint">{format!(
                            "Public sandboxes get a link on {} that works after every restart.",
                            d.connect.as_deref().unwrap_or_default(),
                        )}</span>
                    </div>
                </div>
            }
            .into_any(),
            DomainState::None | DomainState::Failed => view! {
                <div class="gst-domain">
                    <div class="gst-row-t">
                        <span class="gst-domain-t">"Use your own domain"</span>
                        <span class="gst-hint">"Gives each sandbox an address that stays the same, such as shop.example.com. For a domain at Cloudflare; you approve it there once."</span>
                        {d.reason.map(|why| view! { <span class="gst-err" role="alert">{why}</span> })}
                    </div>
                    <Button
                        label=Signal::derive(move || if act.busy() { "Setting up…" } else { "Set up" }.to_owned())
                        busy=busy
                        disabled=busy
                        on_press=connect
                    />
                </div>
            }
            .into_any(),
        })
    };
    view! {
        {row}
        {move || act.error.get().filter(|_| !leaving.get()).map(|e| view! { <span class="gst-err t-mono" role="alert">{e}</span> })}
        <Sheet open=leaving on_close=Callback::new(move |_| leaving.set(false)) title="Disconnect your domain".to_string()>
            <span class="sheet-muted">
                {move || match addresses.get().as_slice() {
                    [] => "No sandbox uses it now. New ones get a link that changes at each restart.".to_owned(),
                    all => format!(
                        "Frogg deletes {} at Cloudflare. The sandboxes go on with links that change at each restart, and every browser signs in again.",
                        all.join(", "),
                    ),
                }}
            </span>
            <span class="sheet-muted">"Frogg forgets its access on this computer. To end it at Cloudflare too, delete “Cloudflare Tunnel API Token” there, under My Profile › API Tokens."</span>
            {move || act.error.get().map(|e| view! { <span class="gst-err t-mono" role="alert">{e}</span> })}
            <div class="sheet-actions">
                <Button label="Cancel" on_press=Callback::new(move |_| leaving.set(false)) />
                <Button kind=ButtonKind::Danger label="Disconnect" busy=busy disabled=busy on_press=disconnect />
            </div>
        </Sheet>
    }
}

/// What is still at Cloudflare, for the owner to delete there.
#[component]
pub fn Leftovers(left: RwSignal<Vec<String>>) -> impl IntoView {
    view! {
        <Show when=move || left.with(|l| !l.is_empty())>
            <div class="gst-domain" role="alert">
                <div class="gst-row-t">
                    <span class="gst-domain-t"><Icon ico=Ico::AlertTriangle size=14.0 />"Still at Cloudflare"</span>
                    <span class="gst-hint">"Frogg could not delete this. Delete it in Cloudflare’s dashboard:"</span>
                    {move || left.get().into_iter().map(|l| view! { <span class="gst-err t-mono">{l}</span> }).collect_view()}
                </div>
                <Button label="OK" on_press=Callback::new(move |_| left.set(Vec::new())) />
            </div>
        </Show>
    }
}

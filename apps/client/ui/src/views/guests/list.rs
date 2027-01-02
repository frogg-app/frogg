//! Settings › Devices › Sandboxes: each one's project, state, spending and link, with start, stop,
//! a new password and removal.

use leptos::prelude::*;
use serde_json::json;

use super::domain::{DomainRow, Leftovers};
use super::{password_ok, LinkField, PasswordField};
use crate::components::{Button, ButtonKind, Ico, Sheet};
use crate::state::config::{self, need, ns, Action};
use crate::state::guest::{self, Guest, GuestState};
use crate::views::settings::kit::*;

const POLL_MS: u32 = 4_000;

/// Nothing at all where sandboxes are off.
#[component]
pub fn SandboxesSection() -> impl IntoView {
    let on = Memo::new(|_| guest::offered());
    move || on.get().then(|| view! { <Sandboxes /> })
}

#[component]
fn Sandboxes() -> impl IntoView {
    let rpc = config::use_rpc(
        |c| async move { guest::list(&c).await },
        Signal::stored(true),
        Some(POLL_MS),
    );
    let list = Memo::new(move |_| rpc.data.with(|d| d.as_ref().map(guest::guests)));
    let ids = move || list.with(|l| l.iter().flatten().map(|g| g.id.clone()).collect::<Vec<_>>());
    let reload = Callback::new(move |_| rpc.reload());
    let making = guest::making();
    let left = RwSignal::new(Vec::<String>::new());
    // One made from here shows at once.
    Effect::new(move |was: Option<bool>| {
        let open = making.with(Option::is_some);
        if was == Some(true) && !open {
            rpc.reload();
        }
        open
    });
    view! {
        <Section title="Sandboxes">
            <Row label="Use Frogg from anywhere" hint="A sandbox is a copy of one project with an agent of its own, behind a name and password. Nothing in it reaches this host.">
                <Button icon=Ico::Plus label="New sandbox" on_press=Callback::new(move |_| making.set(Some(guest::Origin::default()))) />
            </Row>
            <DomainRow guests=list left=left reload=reload />
            <Leftovers left=left />
            <RpcStatus rpc=rpc what="sandboxes">""</RpcStatus>
            // Keyed and outside `RpcStatus`, which rebuilds on each poll: a half-typed
            // password stays.
            <For
                each=ids
                key=String::clone
                children=move |id| {
                    let guest = Memo::new(move |prev: Option<&Guest>| {
                        list.with(|l| l.iter().flatten().find(|g| g.id == id).cloned())
                            .or_else(|| prev.cloned())
                            .unwrap_or_default()
                    });
                    view! { <SandboxRow guest=guest reload=reload left=left /> }
                }
            />
        </Section>
    }
}

#[component]
fn SandboxRow(
    guest: Memo<Guest>,
    reload: Callback<()>,
    left: RwSignal<Vec<String>>,
) -> impl IntoView {
    let act = Action::new();
    let state = Memo::new(move |_| guest.with(|g| g.state));
    let name = Memo::new(move |_| guest.with(|g| g.username.clone()));
    let changing = RwSignal::new(false);
    let removing = RwSignal::new(false);
    let password = RwSignal::new(String::new());
    let id = move || guest.with_untracked(|g| g.id.clone());
    let power = Callback::new(move |_| {
        let id = id();
        if matches!(
            state.get_untracked(),
            GuestState::Running | GuestState::Starting
        ) {
            act.run(
                "stop",
                async move { ns(&need()?, "guests.stop.request", json!({ "id": id })).await },
                move |_| reload.run(()),
            );
        } else {
            act.run(
                "start",
                async move { guest::slow("guests.start.request", json!({ "id": id })).await },
                move |_| reload.run(()),
            );
        }
    });
    let change = Callback::new(move |_| {
        password.set(guest::new_password().unwrap_or_default());
        act.error.set(None);
        changing.set(true);
    });
    let forget = move || {
        changing.set(false);
        password.set(String::new());
    };
    let save = Callback::new(move |_| {
        let (id, p) = (id(), password.get_untracked().trim().to_owned());
        act.run(
            "password",
            async move {
                ns(
                    &need()?,
                    "guests.set_password.request",
                    json!({ "id": id, "password": p }),
                )
                .await
            },
            move |_| forget(),
        );
    });
    let remove = Callback::new(move |_| {
        let id = id();
        act.run(
            "remove",
            async move { guest::slow("guests.remove.request", json!({ "id": id })).await },
            move |v| {
                left.set(guest::left(&v));
                removing.set(false);
                reload.run(());
            },
        );
    });
    let busy = Signal::derive(move || act.busy());
    let link = Memo::new(move |_| guest.with(Guest::link));
    let changes = Memo::new(move |_| guest.with(|g| g.link().is_some() && g.link_changes()));
    // A fixed address is worth knowing while nothing answers there too.
    let resting =
        Memo::new(move |_| guest.with(|g| g.address.clone().filter(|_| g.link().is_none())));
    let grants = Memo::new(move |_| guest.with(|g| g.grants.clone()));
    let pct = Memo::new(move |_| {
        guest.with(|g| {
            g.spent_pct()
                .filter(|_| g.grants.iter().any(|g| g.enforced != Some(false)))
        })
    });
    // Providers whose own sign-in is in there: outside the gateway's limits.
    let loose = Memo::new(move |_| {
        guest.with(|g| {
            g.grants
                .iter()
                .filter(|g| g.enforced == Some(false))
                .map(|g| config::provider_label(&g.provider))
                .collect::<Vec<_>>()
        })
    });
    let failure = Memo::new(move |_| {
        guest.with(|g| {
            (g.state == GuestState::Error)
                .then(|| g.error.clone())
                .flatten()
        })
    });
    let initial = move || {
        name.with(|n| {
            n.chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_default()
        })
    };
    view! {
        <div class="gst">
            <div class="gst-head">
                <span class="tl-avatar gst-avatar" aria-hidden="true">{initial}</span>
                <div class="gst-row-t">
                    <span class="gst-name">
                        <span class="gst-name-t">{move || name.get()}</span>
                        <Pill
                            text=Signal::derive(move || state.get().label().to_owned())
                            tint=Signal::derive(move || state.get().tint().to_owned())
                        />
                    </span>
                    <span class="gst-hint">{move || guest.with(|g| {
                        // Only what goes through the gateway is counted.
                        let counted = g.grants.iter().any(|g| g.enforced != Some(false));
                        if counted { format!("{} · {}", g.project_name, g.spend()) } else { g.project_name.clone() }
                    })}</span>
                </div>
                {move || pct.get().is_some().then(|| view! { <Meter pct=pct /> })}
            </div>
            <div class="gst-grants">
                {move || grants.get().into_iter().map(|g| {
                    let all = g.models.join(", ");
                    view! { <span class="chip" title=all><span class="chip-t">{g.summary()}</span></span> }
                }).collect_view()}
            </div>
            {move || loose.with(|l| !l.is_empty()).then(|| view! {
                <span class="gst-hint">{format!(
                    "{}: a sign-in in the sandbox. These limits are a default there, not a hard lock, and the spending limit doesn't count it.",
                    loose.get().join(", "),
                )}</span>
            })}
            {move || link.get().map(|url| view! { <LinkField url=url /> })}
            {move || changes.get().then(|| view! { <span class="gst-hint">{super::LINK_CHANGES}</span> })}
            {move || resting.get().map(|a| view! { <span class="gst-hint t-mono">{a}</span> })}
            {move || failure.get().map(|e| view! { <span class="gst-err t-mono" role="alert">{e}</span> })}
            {move || guest.with(|g| g.state == GuestState::Error && g.retrying).then(|| view! {
                <span class="gst-hint">"The host tries again by itself."</span>
            })}
            {move || act.error.get().filter(|_| !removing.get()).map(|e| view! { <span class="gst-err t-mono" role="alert">{e}</span> })}
            <Show when=move || changing.get()>
                <div class="gst-edit m-enter">
                    <PasswordField value=password />
                    <span class="gst-hint">"Copy it first: it isn't shown again. Saving restarts the sandbox and signs every browser out. If the wrong person was in it, remove it and make a new one instead: they may have changed it from inside."</span>
                    <div class="set-acts end">
                        <Button label="Cancel" on_press=Callback::new(move |_| forget()) />
                        <Button
                            kind=ButtonKind::Primary
                            label="Save password"
                            busy=busy
                            disabled=Signal::derive(move || act.busy() || !password.with(|p| password_ok(p)))
                            on_press=save
                        />
                    </div>
                </div>
            </Show>
            <Show when=move || !changing.get()>
                <div class="set-acts">
                    <Button
                        label=Signal::derive(move || match (act.pending.get(), state.get()) {
                            (Some("start"), _) => "Starting…",
                            (Some("stop"), _) => "Stopping…",
                            (_, GuestState::Running | GuestState::Starting) => "Stop",
                            _ => "Start",
                        }.to_owned())
                        disabled=busy
                        on_press=power
                    />
                    <Button label="New password" disabled=busy on_press=change />
                    <Button kind=ButtonKind::Danger label="Remove…" disabled=busy on_press=Callback::new(move |_| removing.set(true)) />
                </div>
            </Show>
        </div>
        <Sheet open=removing on_close=Callback::new(move |_| removing.set(false)) title="Remove sandbox".to_string()>
            <span class="t-display sheet-sub">{move || format!("Remove {}?", name.get())}</span>
            <span class="sheet-muted">
                {move || guest.with(|g| format!(
                    "This stops {}, signs every browser out and deletes its copy of {}, with every change and chat in it. Your own project isn't touched. It can't be undone.",
                    g.username, g.project_name,
                ))}
            </span>
            {move || loose.with(|l| !l.is_empty()).then(|| view! {
                <span class="sheet-muted">{format!(
                    "The sign-ins in it are deleted too, but may stay valid until they expire. If the wrong person had access, also sign out everywhere in your {} account{}.",
                    loose.get().join(" and "),
                    if loose.with(Vec::len) == 1 { "" } else { "s" },
                )}</span>
            })}
            {move || act.error.get().map(|e| view! { <span class="gst-err t-mono" role="alert">{e}</span> })}
            <div class="sheet-actions">
                <Button label="Cancel" on_press=Callback::new(move |_| removing.set(false)) />
                <Button kind=ButtonKind::Danger label="Remove and delete copy" busy=busy disabled=busy on_press=remove />
            </div>
        </Sheet>
    }
}

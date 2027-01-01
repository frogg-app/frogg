//! App › Backup: move this app's hosts and settings to another device (the phone app). Export
//! seals one bundle under a one-time code and offers it as a file, a link and a QR code of the
//! link; import takes a file, a paste or an opened link, asks for the code and previews the
//! merge before applying it. See `state::backup`.

use std::time::Duration;

use frogg_client_core::backup as seal;
use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{Button, ButtonKind, Ico};
use crate::native;
use crate::shell::toast::{Toast, ToastKind};
use crate::state::backup::{self, Bundle, Change, Plan};
use crate::state::hosts::new_host_id;
use crate::views::panels::hosts::pair::Qr;
use crate::views::settings::kit::*;

/// Longest link the QR code carries (QR version 40 at medium correction holds 2,331 bytes).
const QR_MAX: usize = 2_300;
const FILE_HEAD: &str =
    "Frogg backup. Import it in Settings › App › Backup with the one-time code shown when it was made.\n";

fn toast(kind: ToastKind, text: impl Into<String>) {
    crate::state::get()
        .toasts
        .push(Toast::new(kind, text.into()));
}

fn copy(text: String, what: &'static str) {
    spawn_local(async move {
        match native::clipboard_write(&text).await {
            Ok(()) => toast(ToastKind::Ok, format!("Copied the {what}")),
            Err(_) => toast(ToastKind::Error, format!("Couldn't copy the {what}")),
        }
    });
}

/// Runs `f` after the next paint, so a "busy" label shows before the key derivation blocks.
fn after_paint(f: impl FnOnce() + 'static) {
    set_timeout(f, Duration::from_millis(30));
}

fn today() -> String {
    let iso: String = js_sys::Date::new_0().to_iso_string().into();
    iso.get(..10).unwrap_or("backup").to_owned()
}

#[component]
pub fn Backup() -> impl IntoView {
    view! {
        <Lede>
            "Move your hosts and settings to another device, such as the phone app. The backup is encrypted with a one-time code; this device's own identity never leaves it."
        </Lede>
        <Export />
        <Import />
    }
}

#[derive(Clone)]
struct Made {
    code: String,
    sealed: String,
    hosts: usize,
}

#[component]
fn Export() -> impl IntoView {
    let app = crate::state::get();
    let made = RwSignal::new(None::<Made>);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let create = Callback::new(move |_| {
        busy.set(true);
        error.set(None);
        after_paint(move || {
            let theme = app.theme.choice.get_untracked();
            let bundle = Bundle::new(
                js_sys::Date::new_0().to_iso_string().into(),
                app.hosts.hosts.get_untracked(),
                &app.prefs.all.get_untracked(),
                (!theme.id.is_empty() || !theme.overrides.is_empty()).then_some(theme),
            );
            let hosts = bundle.hosts.len();
            match backup::export(&bundle) {
                Ok((code, sealed)) => made.set(Some(Made {
                    code,
                    sealed,
                    hosts,
                })),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    });
    view! {
        <Section title="Export">
            <Row
                label="Back up this app"
                hint="Saved hosts with their routes, daemon keys and sign-in credentials, plus your settings and theme."
            >
                {move || if made.with(Option::is_none) {
                    view! {
                        <Button
                            kind=ButtonKind::Primary
                            icon=Ico::Lock
                            label=Signal::derive(move || if busy.get() { "Encrypting…".to_owned() } else { "Create backup".to_owned() })
                            disabled=Signal::derive(move || busy.get())
                            on_press=create
                        />
                    }.into_any()
                } else {
                    view! { <Button label="Done" on_press=Callback::new(move |_| made.set(None)) /> }.into_any()
                }}
            </Row>
            {move || made.get().map(|m| view! { <Made made=m /> })}
            <ErrorLine text=error />
        </Section>
    }
}

#[component]
fn Made(made: Made) -> impl IntoView {
    let link = seal::link(&made.sealed);
    let fits = link.len() <= QR_MAX;
    let file = format!("{FILE_HEAD}{}\n", made.sealed);
    let (link_c, sealed_c) = (link.clone(), made.sealed.clone());
    let save = Callback::new(move |_| {
        let file = file.clone();
        spawn_local(async move {
            match native::save_text(&format!("frogg-backup-{}.txt", today()), &file).await {
                Ok(true) => toast(ToastKind::Ok, "Backup saved"),
                Ok(false) => {}
                Err(e) => toast(ToastKind::Error, format!("Couldn't save the backup: {e}")),
            }
        });
    });
    let hosts = made.hosts;
    view! {
        <Block>
            <div class="backup-made">
                {fits.then(|| view! {
                    <div class="pair-qr"><Qr value=link.clone() size=200.0 /></div>
                })}
                <div class="backup-side">
                    <span class="t-label">"One-time code"</span>
                    <span class="backup-code t-mono">{made.code.clone()}</span>
                    <span class="set-muted">
                        {format!(
                            "{hosts} host{} and your settings. {}",
                            if hosts == 1 { "" } else { "s" },
                            if fits {
                                "Scan the QR code with the phone's camera to open it in Frogg, or send the file or link, then enter this code."
                            } else {
                                "Too much for one QR code: send the file or link, then enter this code."
                            }
                        )}
                    </span>
                    <Acts>
                        <Button icon=Ico::Download label="Save file…" on_press=save />
                        <Button icon=Ico::QrCode label="Copy link" on_press=Callback::new(move |_| copy(link_c.clone(), "link")) />
                        <Button icon=Ico::Copy label="Copy text" on_press=Callback::new(move |_| copy(sealed_c.clone(), "backup")) />
                    </Acts>
                </div>
            </div>
        </Block>
        <Note>
            "The code is shown only here. Anyone with the backup and its code can reach these hosts with this device's credentials, so send them separately. A device that restores it shows up as its own device, with the same level, in Settings › Devices."
        </Note>
    }
}

#[component]
fn Import() -> impl IntoView {
    let app = crate::state::get();
    let text = RwSignal::new(String::new());
    let code = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let opened = RwSignal::new(None::<Bundle>);
    // A backup link the OS opened the app with.
    Effect::new(move |_| {
        if let Some(link) = app.ui.backup_link.get() {
            text.set(link);
            opened.set(None);
            error.set(None);
            app.ui.backup_link.set(None);
        }
    });
    let pick = Callback::new(move |_| {
        spawn_local(async move {
            match native::pick_files(false).await {
                Ok(files) => {
                    let Some(f) = files.into_iter().next() else {
                        return;
                    };
                    match f.bytes(25 * 1024 * 1024).await {
                        Ok(bytes) => {
                            text.set(String::from_utf8_lossy(&bytes).into_owned());
                            opened.set(None);
                            error.set(None);
                        }
                        Err(e) => error.set(Some(format!("Couldn't open the file: {e}"))),
                    }
                }
                Err(e) => error.set(Some(format!("Couldn't open the file: {e}"))),
            }
        });
    });
    let paste = Callback::new(move |_| {
        spawn_local(async move {
            match native::clipboard_read().await {
                Ok(t) => {
                    text.set(t);
                    opened.set(None);
                    error.set(None);
                }
                Err(e) => error.set(Some(format!("Couldn't read the clipboard: {e}"))),
            }
        });
    });
    let unlock = Callback::new(move |_| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        error.set(None);
        after_paint(move || {
            match backup::open(&code.get_untracked(), &text.get_untracked()) {
                Ok(b) => opened.set(Some(b)),
                Err(e) => error.set(Some(e)),
            }
            busy.set(false);
        });
    });
    let found = Memo::new(move |_| text.with(|t| seal::extract(t).is_some()));
    let done = Callback::new(move |_| {
        opened.set(None);
        text.set(String::new());
        code.set(String::new());
    });
    view! {
        <Section title="Import">
            <Row label="Backup" hint="A backup file, its link or its text.">
                <Button icon=Ico::Upload label="Choose file…" on_press=pick />
                <Button icon=Ico::Copy label="Paste" on_press=paste />
            </Row>
            <Block>
                <textarea
                    class="set-area t-mono"
                    placeholder="…or paste the backup here"
                    spellcheck="false"
                    prop:value=move || text.get()
                    on:input=move |ev| {
                        text.set(event_target_value(&ev));
                        opened.set(None);
                    }
                ></textarea>
            </Block>
            <Row
                label="One-time code"
                hint=Signal::derive(move || if !text.with(|t| t.trim().is_empty()) && !found.get() {
                    "No backup found in that text.".to_owned()
                } else {
                    String::new()
                })
                bad=Signal::derive(move || !found.get())
            >
                <Input value=code placeholder="XXXX-XXXX-XXXX" mono=true on_enter=unlock />
                <Button
                    kind=ButtonKind::Primary
                    label=Signal::derive(move || if busy.get() { "Unlocking…".to_owned() } else { "Unlock".to_owned() })
                    disabled=Signal::derive(move || busy.get() || !found.get() || code.with(|c| c.trim().is_empty()))
                    on_press=unlock
                />
            </Row>
            <ErrorLine text=error />
        </Section>
        {move || opened.get().map(|b| view! { <Preview bundle=b done=done /> })}
    }
}

fn change_label(c: Change) -> (&'static str, &'static str) {
    match c {
        Change::Add => ("new", "mint"),
        Change::Update => ("adds routes", "cyan2"),
        Change::Same => ("already here", "muted"),
    }
}

fn host_sub(h: &crate::state::Host) -> String {
    let via = if h.is_relay() { "relay" } else { "direct" };
    let alts = h.routes.as_ref().map_or(0, Vec::len);
    let mut s = format!("{} · {via}", h.endpoint);
    if alts > 0 {
        s.push_str(&format!(
            " · {alts} more route{}",
            if alts == 1 { "" } else { "s" }
        ));
    }
    s
}

#[component]
fn Preview(bundle: Bundle, done: Callback<()>) -> impl IntoView {
    let app = crate::state::get();
    let plan: Plan = backup::plan(&app.hosts.hosts.get_untracked(), &bundle.hosts, new_host_id);
    let changes = plan.rows.iter().filter(|(c, _)| *c != Change::Same).count();
    let n_prefs = bundle.prefs.len();
    let has_settings = n_prefs > 0 || bundle.theme.is_some();
    let with_settings = RwSignal::new(has_settings);
    let rows = plan.rows.clone();
    let bundle = StoredValue::new(bundle);
    let plan = StoredValue::new(plan);
    let apply = Callback::new(move |_| {
        let p = plan.get_value();
        let added = p.rows.iter().filter(|(c, _)| *c == Change::Add).count();
        let first = p.rows.first().map(|(_, h)| h.id.clone());
        app.hosts.hosts.set(p.result);
        if app.hosts.active_id.get_untracked().is_none() {
            app.hosts.active_id.set(first);
        }
        if with_settings.get_untracked() {
            let b = bundle.get_value();
            app.prefs.all.update(|m| m.extend(b.prefs));
            if let Some(t) = b.theme {
                app.theme.set(t);
            }
        }
        toast(
            ToastKind::Ok,
            format!(
                "Imported: {added} new host{}{}",
                if added == 1 { "" } else { "s" },
                if with_settings.get_untracked() {
                    ", settings applied"
                } else {
                    ""
                }
            ),
        );
        done.run(());
    });
    let created = bundle.with_value(|b| b.created_at.get(..10).unwrap_or("").to_owned());
    view! {
        <Section title="Preview">
            {if rows.is_empty() {
                view! { <Block><span class="set-muted">"No hosts in this backup."</span></Block> }.into_any()
            } else {
                rows.into_iter().map(|(c, h)| {
                    let (label, tint) = change_label(c);
                    view! {
                        <Item ico=Ico::Server title=h.name.clone() sub=host_sub(&h) mono=true>
                            <Pill text=label tint=tint />
                        </Item>
                    }
                }).collect_view().into_any()
            }}
            {has_settings.then(|| view! {
                <Row
                    label="Settings"
                    hint=format!(
                        "{n_prefs} changed setting{}{}. Replaces the same settings here.",
                        if n_prefs == 1 { "" } else { "s" },
                        if bundle.with_value(|b| b.theme.is_some()) { " and the theme" } else { "" }
                    )
                >
                    <Toggle
                        value=with_settings
                        on_change=Callback::new(move |v| with_settings.set(v))
                        label="Import settings"
                    />
                </Row>
            })}
            <Block>
                <Acts>
                    <Button label="Cancel" on_press=done />
                    <Button
                        kind=ButtonKind::Primary
                        icon=Ico::Check
                        label="Import"
                        disabled=Signal::derive(move || changes == 0 && !with_settings.get())
                        on_press=apply
                    />
                </Acts>
            </Block>
        </Section>
        {(!created.is_empty()).then(|| view! { <Note>{format!("Backup made {created}.")}</Note> })}
    }
}

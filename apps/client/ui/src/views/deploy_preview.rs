//! Dev-only design preview of three "deploy to device" directions (`?deploy-preview=a1`…).
//! Real components and styles, mock data: nothing here talks to SSH or a daemon.

use leptos::prelude::*;

use crate::components::{
    Brackets, Button, ButtonKind, Cut, Field, Ico, Icon, Menu, MenuItem, Seg, Sheet, TextInput,
};
use crate::shell::panel_head::{GroupHead, PanelHead};

pub fn route() -> Option<String> {
    let s = web_sys::window()?.location().search().ok()?;
    s.trim_start_matches('?')
        .split('&')
        .find_map(|kv| kv.strip_prefix("deploy-preview=").map(str::to_owned))
}

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Ok,
    Fail,
    Old,
}

fn noop() -> Callback<()> {
    Callback::new(|_| {})
}

#[component]
pub fn DeployPreview(state: String) -> impl IntoView {
    let dir = state.chars().next().unwrap_or('a');
    let st = StoredValue::new(state.clone());
    let panel = move || match dir {
        'b' => view! { <PanelB menu=st.get_value() == "b1" /> }.into_any(),
        'c' => view! { <PanelC state=st.get_value() /> }.into_any(),
        _ => view! { <PanelA /> }.into_any(),
    };
    let detail = move || match st.get_value().as_str() {
        "c2" => view! { <FixC probing=true /> }.into_any(),
        "c3" => view! { <FixC probing=false /> }.into_any(),
        _ => view! { <FailingDetail dir=dir /> }.into_any(),
    };
    let sheet = move || match st.get_value().as_str() {
        "a1" => Some(view! { <SheetA step=1 /> }.into_any()),
        "a2" => Some(view! { <SheetA step=2 /> }.into_any()),
        "b2" => Some(view! { <WizardB step=2 /> }.into_any()),
        "b3" => Some(view! { <WizardB step=3 /> }.into_any()),
        "b4" => Some(view! { <WizardB step=4 /> }.into_any()),
        _ => None,
    };
    view! {
        <div class="root">
            <div class="row fill">
                <crate::shell::rail::Rail />
                <div class="side"><div class="side-in">
                    <div class="panel hosts-panel">{panel}</div>
                </div></div>
                <div class="fill main">
                    <div class="detail host-detail"><div class="set-scroll"><div class="host-detail-in">{detail}</div></div></div>
                </div>
            </div>
            <crate::shell::status_bar::StatusBar />
        </div>
        {sheet}
    }
}

#[component]
fn MockRow(
    name: &'static str,
    endpoint: &'static str,
    row: Row,
    #[prop(optional)] on: bool,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    let (dot, status) = match row {
        Row::Ok => ("online", "4 sessions"),
        Row::Fail => ("offline", "retrying (attempt 6)…"),
        Row::Old => ("online", "2 sessions · v0.41.2"),
    };
    view! {
        <div class="host-item">
            <div class="hrow" class:on=on>
                <Brackets on=Signal::stored(on) />
                <span class="hrow-line">
                    <span class=format!("hdot {dot}") class:flag=row == Row::Fail></span>
                    <span class="hrow-name">{name}</span>
                    <span class="hrow-badge t-mono">"Direct"</span>
                    {(row == Row::Ok).then(|| view! { <span class="t-label hrow-active">"active"</span> })}
                    {(row == Row::Old).then(|| view! { <span class="hrow-badge t-mono dp-amber">"update"</span> })}
                </span>
                <span class="hrow-line">
                    <span class="t-mono hrow-endpoint">{endpoint}</span>
                    <span class="t-mono hosts-sub">{status}</span>
                </span>
                {(row == Row::Fail).then(|| view! { <span class="t-mono hrow-err">"Transport closed (code 1006)"</span> })}
                {children.map(|c| view! { <div class="dp-row-acts">{c()}</div> })}
            </div>
        </div>
    }
}

fn add_button(sub: &'static str) -> impl IntoView {
    view! {
        <GroupHead label="Add" />
        <div class="hosts-add">
            <Icon ico=Ico::Plus size=14.0 class="cyan2" />
            <span class="hosts-add-text">
                <span class="hosts-add-t">"Add a host"</span>
                <span class="hosts-sub">{sub}</span>
            </span>
        </div>
    }
}

fn head(deploy: bool) -> impl IntoView {
    view! {
        <PanelHead title="Hosts">
            <div class="ph-acts">
                {deploy.then(|| view! {
                    <button class="icon-btn" aria-label="Deploy to device"><Icon ico=Ico::Upload size=15.0 /></button>
                })}
                <button class="icon-btn" aria-label="Pair a device"><Icon ico=Ico::QrCode size=15.0 /></button>
                <button class="icon-btn" aria-label="Add a host"><Icon ico=Ico::Plus size=16.0 /></button>
            </div>
        </PanelHead>
    }
}

#[component]
fn PanelA() -> impl IntoView {
    view! {
        {head(false)}
        <div class="panel-scroll">
            <MockRow name="frogg-dev" endpoint="192.168.1.10:9969" row=Row::Ok />
            <MockRow name="frogg-dev-next" endpoint="192.168.1.17:9969" row=Row::Fail on=true>
                <Button label="Redeploy daemon" icon=Ico::Upload />
                <Button label="Retry" icon=Ico::RotateCw />
            </MockRow>
            {add_button("Paste a pairing link, enter an address, or set up over SSH")}
        </div>
    }
}

#[component]
fn PanelB(menu: bool) -> impl IntoView {
    let open = RwSignal::new(menu);
    view! {
        {head(true)}
        <div class="panel-scroll">
            <MockRow name="frogg-dev" endpoint="192.168.1.10:9969" row=Row::Ok />
            <div class="dp-rel">
                <MockRow name="frogg-dev-next" endpoint="192.168.1.17:9969" row=Row::Fail on=true />
                <span class="hrow-tools dp-show">
                    <button class="icon-btn" aria-label="More"><Icon ico=Ico::MoreHorizontal size=14.0 /></button>
                    <Menu open=open on_close=Callback::new(move |_| open.set(false)) align_right=true items=vec![
                        MenuItem { icon: Some(Ico::Upload), hint: Some("ssh frogg@192.168.1.17".into()), ..MenuItem::new("Redeploy daemon…", || {}) },
                        MenuItem { icon: Some(Ico::RotateCw), ..MenuItem::new("Retry now", || {}) },
                        MenuItem { icon: Some(Ico::Pencil), ..MenuItem::new("Edit…", || {}) },
                        MenuItem { icon: Some(Ico::Trash2), danger: true, ..MenuItem::new("Remove…", || {}) },
                    ] />
                </span>
            </div>
            <GroupHead label="Add" />
            <div class="hosts-add">
                <Icon ico=Ico::Plus size=14.0 class="cyan2" />
                <span class="hosts-add-text">
                    <span class="hosts-add-t">"Add a host"</span>
                    <span class="hosts-sub">"Paste a pairing link or code, or enter an address"</span>
                </span>
            </div>
            <div class="hosts-add">
                <Icon ico=Ico::Upload size=14.0 class="cyan2" />
                <span class="hosts-add-text">
                    <span class="hosts-add-t">"Deploy to device"</span>
                    <span class="hosts-sub">"Install the daemon on a machine over SSH"</span>
                </span>
            </div>
        </div>
    }
}

#[component]
fn PanelC(state: String) -> impl IntoView {
    let fixing = state != "c1";
    view! {
        {head(false)}
        <div class="panel-scroll">
            <MockRow name="frogg-dev" endpoint="192.168.1.10:9969" row=Row::Ok />
            <MockRow name="frogg-dev-next" endpoint="192.168.1.17:9969" row=Row::Fail on=true>
                {if fixing {
                    view! { <span class="t-mono dp-link dp-busy"><span class="dp-spin"><Icon ico=Ico::Loader size=12.0 /></span>"Fixing over SSH…"</span> }.into_any()
                } else {
                    view! { <span class="dp-link">"Fix over SSH"<Icon ico=Ico::ArrowRight size=12.0 /></span> }.into_any()
                }}
            </MockRow>
            <MockRow name="pi4-garage" endpoint="192.168.1.31:9969" row=Row::Old>
                <span class="dp-link">"Update over SSH"<Icon ico=Ico::ArrowRight size=12.0 /></span>
                <span class="t-mono faint dp-small">"0.41.2 → 0.44.0-next.3"</span>
            </MockRow>
            {add_button("Paste a pairing link or code, or enter an address")}
        </div>
    }
}

/// The host detail pane as it shows today for an unreachable host.
#[component]
fn FailingDetail(dir: char) -> impl IntoView {
    view! {
        <div class="hd-head">
            <div class="hd-main">
                <span class="t-label">"Direct · 192.168.1.17:9969"</span>
                <span class="t-display hd-title">"frogg-dev-next"</span>
            </div>
        </div>
        <div class="off-banner">
            <div class="off-head">
                <span class="off-flag live"></span>
                <span class="hd-strong">"Can't reach frogg-dev-next"</span>
            </div>
            <span class="off-body">"The connection to 192.168.1.17:9969 dropped: Transport closed (code 1006). The daemon may have crashed or been stopped."</span>
            <div class="retry-row">
                <div class="retry-track"><div class="retry-scan"></div></div>
                <span class="t-mono retry-on">"retrying · attempt 6"</span>
            </div>
            <div class="set-acts">
                {match dir {
                    'a' => view! { <Button kind=ButtonKind::Primary label="Redeploy daemon" icon=Ico::Upload /> }.into_any(),
                    'c' => view! { <Button kind=ButtonKind::Primary label="Fix over SSH" icon=Ico::Wrench /> }.into_any(),
                    _ => ().into_any(),
                }}
                <Button label="Retry now" />
                <Button label="Edit address…" />
            </div>
        </div>
    }
}

fn kv(rows: &[(&'static str, &'static str, &'static str)]) -> impl IntoView {
    let rows = rows.to_vec();
    view! {
        <div class="dp-kv">
            {rows.into_iter().map(|(k, v, c)| view! {
                <span class="t-label">{k}</span><span class=format!("t-mono {c}")>{v}</span>
            }).collect_view()}
        </div>
    }
}

fn log(lines: &[(&'static str, &'static str)], progress: u8) -> impl IntoView {
    let lines = lines.to_vec();
    view! {
        <div class="dp-bar"><i style=format!("width:{progress}%")></i></div>
        <Cut size=8.0 class="dp-log t-mono">
            {lines.into_iter().map(|(m, t)| {
                let (glyph, cls) = match m { "ok" => ("✓", "dp-ok"), "run" => ("›", "dp-run"), _ => (" ", "faint") };
                view! { <div class=cls><span class="dp-g">{glyph}</span>{t}</div> }
            }).collect_view()}
        </Cut>
    }
}

const DEPLOY_LOG: &[(&str, &str)] = &[
    ("ok", "connected frogg@build-box.lan (ed25519, agent)"),
    ("ok", "uploaded frogg-daemon 0.44.0-next.3 (x86_64, 18.2 MB)"),
    ("ok", "verified sha256 3f9c…a41e"),
    ("run", "installing systemd user unit frogg-daemon.service"),
    ("", "  systemctl --user daemon-reload"),
];

#[component]
fn SheetA(step: u8) -> impl IntoView {
    let method = RwSignal::new("ssh".to_owned());
    let host = RwSignal::new("build-box.lan".to_owned());
    let user = RwSignal::new("frogg".to_owned());
    let port = RwSignal::new("22".to_owned());
    let key = RwSignal::new(String::new());
    let open = RwSignal::new(true);
    view! {
        <Sheet open=open on_close=noop() title="Hosts".to_string() width=520.0>
            <div class="add-host">
                <span class="t-label">"Add a host"</span>
                <Seg
                    options=vec![("direct".into(), "Address".into()), ("pair".into(), "Pair with code".into()), ("ssh".into(), "Set up over SSH".into())]
                    value=method
                    on_change=Callback::new(move |v| method.set(v))
                />
                {if step == 1 {
                    view! {
                        <div class="add-form">
                            <Field label="Host" hint=Signal::derive(|| Some("Agent: 2 identities (ed25519)".to_string()))>
                                <TextInput value=host mono=true />
                            </Field>
                            <div class="dp-two">
                                <Field label="User"><TextInput value=user mono=true /></Field>
                                <Field label="SSH port"><TextInput value=port mono=true /></Field>
                            </div>
                            <Field label="Key file" hint=Signal::derive(|| Some("Leave empty to use ssh-agent and ~/.ssh/config".to_string()))>
                                <TextInput value=key placeholder="~/.ssh/id_ed25519" mono=true />
                            </Field>
                            <div class="add-actions">
                                <Button label="Cancel" />
                                <Button label="Check host" kind=ButtonKind::Primary icon=Ico::ArrowRight />
                            </div>
                        </div>
                    }.into_any()
                } else {
                    view! {
                        <div class="add-form">
                            <div class="dp-sec"><span class="hd-strong">"build-box.lan"</span><span class="t-mono dp-ok">"ssh ok"</span></div>
                            {kv(&[("OS", "Ubuntu 24.04 · x86_64", ""), ("Daemon", "0.41.2 (older)", "dp-amber"), ("Service", "systemd user unit", ""), ("Port", "9969 free", "")])}
                            <div class="dp-sec"><span class="hd-strong">"Deploying 0.44.0-next.3"</span><span class="t-mono faint">"3 / 5"</span></div>
                            {log(DEPLOY_LOG, 62)}
                            <div class="add-actions"><Button label="Cancel" /></div>
                        </div>
                    }.into_any()
                }}
            </div>
        </Sheet>
    }
}

#[component]
fn WizardB(step: u8) -> impl IntoView {
    let open = RwSignal::new(true);
    let channel = RwSignal::new("next".to_owned());
    let steps = ["Target", "Probe", "Deploy", "Done"];
    let body = move || match step {
        2 => view! {
            <div class="dp-sec"><span class="hd-strong">"frogg@build-box.lan"</span><span class="t-mono dp-ok">"ssh ok · 41 ms"</span></div>
            {kv(&[("System", "Ubuntu 24.04 · x86_64", ""), ("Frogg", "0.41.2 installed (older)", "dp-amber"), ("Service", "systemd user unit · running", ""), ("Port", "9969", ""), ("Disk", "38 GB free", "")])}
            <Field label="Channel">
                <Seg options=vec![("stable".into(), "Stable 0.43.1".into()), ("next".into(), "Next 0.44.0-next.3".into())] value=channel on_change=Callback::new(move |v| channel.set(v)) />
            </Field>
            <span class="t-mono faint dp-small">"Replaces 0.41.2 and restarts frogg-daemon.service. Sessions resume after the restart."</span>
            <div class="add-actions">
                <Button label="Back" icon=Ico::ArrowLeft />
                <Button label="Deploy 0.44.0-next.3" kind=ButtonKind::Primary icon=Ico::Upload />
            </div>
        }.into_any(),
        3 => view! {
            <div class="dp-sec"><span class="hd-strong">"Deploying to build-box.lan"</span><span class="t-mono faint">"3 / 5"</span></div>
            {log(DEPLOY_LOG, 62)}
            <div class="add-actions"><Button label="Cancel" /></div>
        }.into_any(),
        _ => view! {
            <div class="dp-done">
                <span class="dp-check"><Icon ico=Ico::Check size=22.0 /></span>
                <span class="t-display hd-title">"build-box is running"</span>
                <span class="t-mono faint">"192.168.1.24:9969 · 0.44.0-next.3 · paired"</span>
            </div>
            {kv(&[("Service", "frogg-daemon.service · active", "dp-ok"), ("Tunnel", "ssh frogg@build-box.lan → 127.0.0.1:9969", ""), ("Took", "5 steps", "")])}
            <div class="add-actions">
                <Button label="Close" />
                <Button label="Switch to build-box" kind=ButtonKind::Primary icon=Ico::ArrowRight />
            </div>
        }.into_any(),
    };
    view! {
        <Sheet open=open on_close=noop() title="Deploy to device".to_string() width=560.0>
            <div class="dp-wiz">
                <div class="dp-steps">
                    {steps.iter().enumerate().map(|(i, s)| {
                        let n = i as u8 + 1;
                        view! {
                            <div class="dp-step" class:on=n <= step class:cur=n == step>
                                <i></i><span class="t-label">{format!("{n} {s}")}</span>
                            </div>
                        }
                    }).collect_view()}
                </div>
                {body}
            </div>
        </Sheet>
    }
}

#[component]
fn FixC(probing: bool) -> impl IntoView {
    view! {
        <div class="hd-head">
            <div class="hd-main">
                <span class="t-label">"Direct · 192.168.1.17:9969"</span>
                <span class="t-display hd-title">"frogg-dev-next"</span>
            </div>
        </div>
        <div class="off-banner wait">
            <div class="off-head">
                <span class="off-flag wait" class:live=probing></span>
                <span class="hd-strong">{if probing { "Checking frogg-dev-next over SSH…" } else { "The daemon isn't running" }}</span>
            </div>
            {if probing {
                view! {
                    {log(&[("ok", "ssh frogg@192.168.1.17 (saved target)"), ("ok", "frogg-daemon 0.43.0-next.1 installed"), ("run", "systemctl --user status frogg-daemon"), ("", "")], 55)}
                }.into_any()
            } else {
                view! {
                    {kv(&[("Service", "failed · exit 101 · 4 min ago", "dp-bad"), ("Installed", "0.43.0-next.1", "dp-amber"), ("Latest", "0.44.0-next.3", ""), ("Last log", "panicked at 'store migration 37' ", "faint")])}
                    <span class="off-body">"The installed daemon crashed on start. The latest build has the fix; updating also restarts it."</span>
                    <div class="set-acts">
                        <Button kind=ButtonKind::Primary label="Update & restart" icon=Ico::Upload />
                        <Button label="Restart only" icon=Ico::RotateCw />
                        <Button label="View full log" />
                    </div>
                }.into_any()
            }}
        </div>
    }
}

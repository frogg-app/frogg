//! Dev-only design preview of three "deploy to host" directions (`?deploy-preview=a1`…).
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
        'b' if matches!(st.get_value().as_str(), "b6" | "b6a" | "b6b" | "b6c" | "b7" | "b8" | "b9") => view! { <PanelEmpty /> }.into_any(),
        'b' if matches!(st.get_value().as_str(), "b10") => view! { <PanelHealthy new_host=false /> }.into_any(),
        'b' if st.get_value() == "b12" => view! { <PanelNas /> }.into_any(),
        'b' if matches!(st.get_value().as_str(), "b11") => view! { <PanelHealthy new_host=true /> }.into_any(),
        'b' => view! { <PanelB menu=st.get_value() == "b1" /> }.into_any(),
        'c' => view! { <PanelC state=st.get_value() /> }.into_any(),
        _ => view! { <PanelA /> }.into_any(),
    };
    let detail = move || match st.get_value().as_str() {
        "c2" => view! { <FixC probing=true /> }.into_any(),
        "b6" | "b6a" | "b6b" | "b6c" | "b7" | "b8" | "b9" => view! { <EmptyDetail /> }.into_any(),
        "b10" => view! { <HostDetailMock name="frogg-dev" ep="192.168.1.10:9969" eyebrow="Direct · active" /> }.into_any(),
        "b12" => view! { <Unauthorized /> }.into_any(),
        "b11" => view! { <HostDetailMock name="studio-mac" ep="studio-mac.local:9969" eyebrow="Direct · added by pairing link · authorized" /> }.into_any(),
        "c3" => view! { <FixC probing=false /> }.into_any(),
        _ => view! { <FailingDetail dir=dir /> }.into_any(),
    };
    let sheet = move || match st.get_value().as_str() {
        "a1" => Some(view! { <SheetA step=1 /> }.into_any()),
        "a2" => Some(view! { <SheetA step=2 /> }.into_any()),
        "b2" => Some(view! { <WizardB step=2 /> }.into_any()),
        "b3" => Some(view! { <WizardB step=3 /> }.into_any()),
        "b4" => Some(view! { <WizardB step=4 /> }.into_any()),
        "b5" => Some(view! { <ChooserB /> }.into_any()),
        "b6" => Some(view! { <NewDeploy step=1 /> }.into_any()),
        "b6a" => Some(view! { <NewDeploy step=1 v="a" /> }.into_any()),
        "b6b" => Some(view! { <NewDeploy step=1 v="b" /> }.into_any()),
        "b6c" => Some(view! { <NewDeploy step=1 v="c" /> }.into_any()),
        "b7" => Some(view! { <NewDeploy step=2 /> }.into_any()),
        "b8" => Some(view! { <NewDeploy step=3 /> }.into_any()),
        "b9" => Some(view! { <NewDeploy step=4 /> }.into_any()),
        "b10" => Some(view! { <PasteLink /> }.into_any()),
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
                    <button class="icon-btn" aria-label="Deploy to host"><Icon ico=Ico::Upload size=15.0 /></button>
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
            {add_button("Enter an address, paste a pairing link, or deploy to host")}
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
                    <span class="hosts-sub">"Enter an address or paste a pairing link"</span>
                </span>
            </div>
            <div class="hosts-add">
                <Icon ico=Ico::Upload size=14.0 class="cyan2" />
                <span class="hosts-add-text">
                    <span class="hosts-add-t">"Deploy to host"</span>
                    <span class="hosts-sub">"Install the daemon over SSH and authorize this app"</span>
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
                    options=vec![("direct".into(), "Address".into()), ("link".into(), "Pairing link".into()), ("ssh".into(), "Deploy to host".into())]
                    value=method
                    on_change=Callback::new(move |v| method.set(v))
                />
                <span class="t-mono faint dp-small">"Installs the daemon over SSH and authorizes this app."</span>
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
        <Sheet open=open on_close=noop() title="Deploy to host".to_string() width=560.0>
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

#[component]
fn PanelEmpty() -> impl IntoView {
    view! {
        {head(true)}
        <div class="panel-scroll">
            <span class="hosts-empty">"No hosts yet."</span>
            {add_button("Enter an address, paste a pairing link, or deploy to host")}
        </div>
    }
}

#[component]
fn PanelHealthy(new_host: bool) -> impl IntoView {
    view! {
        {head(true)}
        <div class="panel-scroll">
            <MockRow name="frogg-dev" endpoint="192.168.1.10:9969" row=Row::Ok on=!new_host />
            {new_host.then(|| view! {
                <div class="host-item">
                    <div class="hrow on">
                        <Brackets on=Signal::stored(true) />
                        <span class="hrow-line">
                            <span class="hdot online"></span>
                            <span class="hrow-name">"studio-mac"</span>
                            <span class="hrow-badge t-mono">"Direct"</span>
                            <span class="hrow-badge t-mono dp-ok">"authorized"</span>
                        </span>
                        <span class="hrow-line">
                            <span class="t-mono hrow-endpoint">"studio-mac.local:9969"</span>
                            <span class="t-mono hosts-sub">"0 sessions"</span>
                        </span>
                    </div>
                </div>
            })}
            {add_button("Enter an address, paste a pairing link, or deploy to host")}
        </div>
    }
}

#[component]
fn EmptyDetail() -> impl IntoView {
    view! {
        <div class="dp-empty">
            <Icon ico=Ico::Server size=28.0 class="faint" />
            <span class="hd-strong">"No hosts yet"</span>
            <span class="faint">"Add a host to start sessions."</span>
        </div>
    }
}

#[component]
fn HostDetailMock(name: &'static str, ep: &'static str, eyebrow: &'static str) -> impl IntoView {
    view! {
        <div class="hd-head">
            <div class="hd-main">
                <span class="t-label">{eyebrow}</span>
                <span class="t-display hd-title">{name}</span>
                <span class="hd-status"><span class="hdot online"></span><span class="muted">{format!("Connected · {ep}")}</span></span>
            </div>
        </div>
        <Cut size=10.0 flip=true class="hd-card">
            <span class="hd-card-t">"Daemon"</span>
            {kv(&[("Version", "0.44.0-next.3", ""), ("Uptime", "2 min", ""), ("Sessions", "0", ""), ("Paired as", "owner", "")])}
        </Cut>
    }
}

fn steps_bar(step: u8, labels: [&'static str; 4]) -> impl IntoView {
    view! {
        <div class="dp-steps">
            {labels.iter().enumerate().map(|(i, s)| {
                let n = i as u8 + 1;
                view! {
                    <div class="dp-step" class:on=n <= step class:cur=n == step>
                        <i></i><span class="t-label">{format!("{n} {s}")}</span>
                    </div>
                }
            }).collect_view()}
        </div>
    }
}

fn choice(ico: Ico, title: &'static str, does: &'static str, sub: &'static str, on: bool) -> impl IntoView {
    view! {
        <Cut size=10.0 stroke=true class=if on { "dp-opt on" } else { "dp-opt" }>
            <span class="dp-opt-ico"><Icon ico=ico size=18.0 /></span>
            <span class="dp-opt-text">
                <span class="dp-opt-h"><span class="hd-strong">{title}</span><span class="hrow-badge t-mono">{does}</span></span>
                <span class="faint">{sub}</span>
            </span>
            <Icon ico=Ico::ChevronRight size=16.0 class="faint" />
        </Cut>
    }
}

#[component]
fn ChooserB() -> impl IntoView {
    let open = RwSignal::new(true);
    view! {
        <Sheet open=open on_close=noop() title="Add a host".to_string() width=560.0>
            <div class="dp-choose">
                {choice(Ico::Globe, "Address", "connect only", "Reach a running daemon by host:port. Authorize later with a pairing code.", false)}
                {choice(Ico::Link2, "Pairing link", "connect + authorize", "Paste a link from another device. Adds the host and authorizes this app in one step.", false)}
                {choice(Ico::Upload, "Deploy to host", "install + authorize", "Install and start the daemon over SSH. Lands connected and authorized.", true)}
            </div>
        </Sheet>
    }
}

#[component]
fn Unauthorized() -> impl IntoView {
    let code = RwSignal::new("K7QM".to_owned());
    view! {
        <div class="hd-head">
            <div class="hd-main">
                <span class="t-label">"Direct · added by address"</span>
                <span class="t-display hd-title">"nas"</span>
                <span class="hd-status"><span class="hdot online"></span><span class="muted">"Connected · not authorized"</span></span>
            </div>
        </div>
        <div class="off-banner wait">
            <div class="off-head">
                <span class="off-flag wait"></span>
                <span class="hd-strong">"Authorize with pairing code"</span>
            </div>
            <span class="off-body">"This app reached nas at 192.168.1.40:9969, but the daemon hasn't authorized it, so sessions stay hidden. On a device already paired with nas, open Hosts › Pair a device and enter the 8-character code here."</span>
            <Field label="Pairing code"><TextInput value=code mono=true placeholder="XXXX-XXXX" /></Field>
            <div class="set-acts">
                <Button kind=ButtonKind::Primary label="Authorize" icon=Ico::KeyRound />
                <Button label="Use the daemon password instead" />
            </div>
        </div>
    }
}

const INSTALL_LOG: &[(&str, &str)] = &[
    ("ok", "connected frogg@studio-mac.local (ed25519, agent)"),
    ("ok", "created ~/.frogg and ~/.local/bin"),
    ("ok", "uploaded frogg-daemon 0.44.0-next.3 (aarch64-apple-darwin, 16.9 MB)"),
    ("ok", "verified sha256 9b2e…07cd"),
    ("run", "installing launchd agent app.frogg.daemon"),
    ("", "  launchctl bootstrap gui/501 ~/Library/LaunchAgents/app.frogg.daemon.plist"),
];

const PAIR_LINK: &str = "frogg://pair?h=studio-mac.local:9969&c=K7QM-4XT2&k=ed25519:Zt9x…r2Qa";

#[component]
fn NewDeploy(step: u8, #[prop(optional)] v: &'static str) -> impl IntoView {
    let open = RwSignal::new(true);
    let host = RwSignal::new("studio-mac.local".to_owned());
    let user = RwSignal::new("frogg".to_owned());
    let port = RwSignal::new("22".to_owned());
    let key = RwSignal::new(String::new());
    let channel = RwSignal::new("stable".to_owned());
    let body = move || match step {
        1 => view! { <TargetForm v=v /> }.into_any(),
        2 => view! {
            <div class="dp-sec"><span class="hd-strong">"frogg@studio-mac.local"</span><span class="t-mono dp-ok">"ssh ok · 12 ms"</span></div>
            {kv(&[("System", "macOS 15.2 · arm64", ""), ("Frogg", "not installed", "dp-amber"), ("Service", "launchd agent (will create)", ""), ("Port", "9969 free", "dp-ok"), ("Disk", "212 GB free", "")])}
            <Field label="Channel">
                <Seg options=vec![("stable".into(), "Stable 0.43.1".into()), ("next".into(), "Next 0.44.0-next.3".into())] value=channel on_change=Callback::new(move |v| channel.set(v)) />
            </Field>
            <span class="t-mono faint dp-small">"Installs to ~/.local/bin, starts at login, listens on 127.0.0.1:9969 and the LAN."</span>
            <div class="add-actions">
                <Button label="Back" icon=Ico::ArrowLeft />
                <Button label="Install 0.43.1" kind=ButtonKind::Primary icon=Ico::Download />
            </div>
        }.into_any(),
        3 => view! {
            <div class="dp-sec"><span class="hd-strong">"Installing on studio-mac.local"</span><span class="t-mono faint">"5 / 7"</span></div>
            {log(INSTALL_LOG, 70)}
            <div class="add-actions"><Button label="Cancel" /></div>
        }.into_any(),
        _ => view! {
            <div class="dp-done">
                <span class="dp-check"><Icon ico=Ico::Check size=22.0 /></span>
                <span class="t-display hd-title">"studio-mac is running"</span>
                <span class="t-mono faint">"studio-mac.local:9969 · 0.43.1 · launchd agent active"</span>
            </div>
            <span class="dp-conn"><span class="hdot online"></span><span>"Connected and authorized · this app is the owner"</span></span>
            {kv(&[("Service", "app.frogg.daemon · running", "dp-ok"), ("Address", "studio-mac.local:9969", ""), ("Authorized", "this app, as owner", "")])}
            <div class="add-actions">
                <Button label="Close" />
                <Button label="Open studio-mac" kind=ButtonKind::Primary icon=Ico::ArrowRight />
            </div>
        }.into_any(),
    };
    view! {
        <Sheet open=open on_close=noop() title="Deploy to host".to_string() width=600.0>
            <div class="dp-wiz">
                {steps_bar(step, ["Target", "Probe", "Install", "Done"])}
                {body}
            </div>
        </Sheet>
    }
}

#[component]
fn PasteLink() -> impl IntoView {
    let open = RwSignal::new(true);
    let input = RwSignal::new(PAIR_LINK.to_string());
    view! {
        <Sheet open=open on_close=noop() title="Pairing link".to_string() width=560.0>
            <div class="add-form">
                <Field label="Pairing link" hint=Signal::derive(|| Some("Link parsed · adds the host and authorizes this app".to_string()))>
                    <TextInput value=input mono=true />
                </Field>
                <Cut size=10.0 flip=true class="hd-card dp-preview">
                    <span class="hd-card-t">"Host"</span>
                    <div class="dp-sec">
                        <span class="dp-host"><span class="hdot online"></span><span class="hd-strong">"studio-mac"</span><span class="hrow-badge t-mono">"Direct"</span></span>
                        <span class="t-mono dp-ok">"key verified"</span>
                    </div>
                    {kv(&[("Address", "studio-mac.local:9969", ""), ("Daemon", "0.43.1 · macOS arm64", ""), ("Fingerprint", "Zt9x 81kd r2Qa", ""), ("Role", "owner", ""), ("Expires", "in 9:12", "faint")])}
                </Cut>
                <div class="add-actions">
                    <Button label="Back" icon=Ico::ArrowLeft />
                    <Button label="Add and authorize" kind=ButtonKind::Primary icon=Ico::Link2 />
                </div>
            </div>
        </Sheet>
    }
}

#[component]
fn PanelNas() -> impl IntoView {
    view! {
        {head(true)}
        <div class="panel-scroll">
            <MockRow name="frogg-dev" endpoint="192.168.1.10:9969" row=Row::Ok />
            <div class="host-item">
                <div class="hrow on">
                    <Brackets on=Signal::stored(true) />
                    <span class="hrow-line">
                        <span class="hdot online"></span>
                        <span class="hrow-name">"nas"</span>
                        <span class="hrow-badge t-mono">"Direct"</span>
                        <span class="hrow-badge t-mono dp-amber">"not authorized"</span>
                    </span>
                    <span class="hrow-line">
                        <span class="t-mono hrow-endpoint">"192.168.1.40:9969"</span>
                        <span class="t-mono hosts-sub">"connected"</span>
                    </span>
                    <div class="dp-row-acts"><span class="dp-link">"Enter pairing code"<Icon ico=Ico::ArrowRight size=12.0 /></span></div>
                </div>
            </div>
            {add_button("Enter an address, paste a pairing link, or deploy to host")}
        </div>
    }
}

/// Deploy to host, step 1. `v`: "" reachable, "a" SSH-config picker open, "b" password auth,
/// "c" host unreachable.
#[component]
fn TargetForm(v: &'static str) -> impl IntoView {
    use crate::components::{Select, SelectOption};
    let picked = v != "c";
    let host = RwSignal::new(if v == "a" { String::new() } else { "studio-mac.local".to_owned() });
    let user = RwSignal::new(if v == "a" { String::new() } else { "frogg".to_owned() });
    let port = RwSignal::new("22".to_owned());
    let pw = RwSignal::new("hunter2hunter2".to_owned());
    let auth = RwSignal::new(if v == "b" { "password" } else { "key" }.to_owned());
    let key = RwSignal::new("~/.ssh/id_ed25519".to_owned());
    let menu = RwSignal::new(v == "a");
    let (state, hint): (&str, &str) = match v {
        "a" => ("", "Type a host, or pick one from ~/.ssh/config"),
        "c" => ("bad", "No response from studio-mac.local"),
        _ => ("ok", "Host online · 4 ms"),
    };
    let _ = picked;
    view! {
        <span class="faint dp-small">"A machine you reach over SSH. Frogg installs the daemon for your user and authorizes this app; no root needed."</span>
        <label class=format!("field dp-reach {state}")>
            <span class="t-label">"Host"</span>
            <div class="dp-inrow">
                <TextInput value=host mono=true placeholder="host, user@host or an ssh config alias" />
                <div class="dp-rel">
                    <Button label="From SSH config" icon=Ico::FileText />
                    <Menu open=menu on_close=Callback::new(move |_| menu.set(false)) align_right=true items=vec![
                        MenuItem { icon: Some(Ico::Server), hint: Some("frogg@build-box.lan:22 · id_ed25519".into()), ..MenuItem::new("build-box", || {}) },
                        MenuItem { icon: Some(Ico::Server), hint: Some("pi@192.168.1.31:22 · id_rsa".into()), ..MenuItem::new("pi4", || {}) },
                        MenuItem { icon: Some(Ico::Server), hint: Some("admin@192.168.1.40:2222 · agent".into()), ..MenuItem::new("nas", || {}) },
                        MenuItem { icon: Some(Ico::Server), hint: Some("frogg@studio-mac.local:22 · id_ed25519".into()), ..MenuItem::new("studio-mac", || {}) },
                    ] />
                </div>
            </div>
            <span class=format!("field-hint dp-reach-hint {state}")>
                {match state {
                    "ok" => Some(view! { <Icon ico=Ico::Check size=12.0 /> }.into_any()),
                    "bad" => Some(view! { <Icon ico=Ico::AlertTriangle size=12.0 /> }.into_any()),
                    _ => None,
                }}
                {hint}
            </span>
        </label>
        <div class="dp-two">
            <Field label="User"><TextInput value=user mono=true placeholder="from ssh config" /></Field>
            <Field label="SSH port"><TextInput value=port mono=true /></Field>
        </div>
        <Field label="Sign in with">
            <Seg options=vec![("key".into(), "Key".into()), ("password".into(), "Password".into())] value=auth on_change=Callback::new(move |x| auth.set(x)) />
        </Field>
        {if v == "b" {
            view! {
                <Field label="Password" hint=Signal::derive(|| Some("Used once to install; Frogg then adds this app's key so later connections need no password".to_string()))>
                    <TextInput value=pw password=true mono=true />
                </Field>
            }.into_any()
        } else {
            view! {
                <label class="field">
                    <span class="t-label">"Key"</span>
                    <div class="dp-inrow">
                        <Select mono=true value=key on_change=Callback::new(move |x| key.set(x)) options=vec![
                            SelectOption { hint: Some("2 identities".into()), ..SelectOption::new("agent", "ssh-agent") },
                            SelectOption { hint: Some("ed25519".into()), ..SelectOption::new("~/.ssh/id_ed25519", "~/.ssh/id_ed25519") },
                            SelectOption { hint: Some("rsa 4096".into()), ..SelectOption::new("~/.ssh/id_rsa", "~/.ssh/id_rsa") },
                        ] />
                        <Button label="Browse…" icon=Ico::FolderOpen />
                    </div>
                    <span class="field-hint">"Detected in ~/.ssh · ssh-agent has 2 identities"</span>
                </label>
            }.into_any()
        }}
        <div class="add-actions">
            <Button label="Back" icon=Ico::ArrowLeft />
            <Button label="Check host" kind=ButtonKind::Primary icon=Ico::ArrowRight />
        </div>
    }
}

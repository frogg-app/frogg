//! Deploy to host (desktop): the add-host chooser, the Target → Probe → Install → Done wizard,
//! and "Authorize with pairing code" for a host added by address that the daemon turns away.
//!
//! The three ways to add a host, and what each one does:
//! - Address: connect only. No authorization, no pairing code; a daemon that wants a registered
//!   device then shows [`AuthorizeBanner`].
//! - Pairing link: connect and authorize in one step (the host sheet's pairing form).
//! - Deploy to host: install the daemon over SSH (src-tauri `ssh_deploy.rs`), then redeem the
//!   pairing code it prints through an SSH tunnel, so the host lands connected and authorized.

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{
    Button, ButtonKind, Cut, Field, Ico, Icon, Menu, MenuItem, Seg, Select, SelectOption, Sheet,
    TextInput,
};
use crate::native::ssh::{self, ConfigHost, DeployProbe, KeyScan, Reach, RunInput, SshTarget};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::hostview;
use crate::state::pairing;
use frogg_client_core::pairing::PairTarget;

// ----- pure helpers (host-tested) ---------------------------------------------------------------

/// What installing `target` does to a host running `installed` (classic `deployAction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Update,
    Reinstall,
}

pub fn action(installed: Option<&str>, target: Option<&str>) -> Action {
    match (installed, target.map(|t| t.trim_start_matches('v'))) {
        (None, _) => Action::Install,
        (Some(i), Some(t)) if i == t => Action::Reinstall,
        _ => Action::Update,
    }
}

/// `38 GB free`.
pub fn disk(kb: u64) -> String {
    let gb = kb as f64 / 1024.0 / 1024.0;
    if gb >= 10.0 {
        format!("{gb:.0} GB free")
    } else {
        format!("{gb:.1} GB free")
    }
}

/// The channel to offer first: the one already installed (Next wins a tie), else Next.
pub fn default_channel(p: &DeployProbe) -> &'static str {
    if p.next.path.is_none() && p.stable.path.is_some() {
        "stable"
    } else {
        "next"
    }
}

pub fn channel_port(channel: &str) -> u16 {
    if channel == "stable" {
        9999
    } else {
        ssh::DEFAULT_DAEMON_PORT
    }
}

/// Builds the SSH target from the form. `key` is `agent` or a key path.
pub fn form_target(host: &str, user: &str, port: &str, key: &str) -> Result<SshTarget, String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("Enter a host, user@host or an ssh config alias".into());
    }
    let port = port.trim();
    let ssh_port = if port.is_empty() {
        None
    } else {
        Some(
            port.parse::<u16>()
                .ok()
                .filter(|p| *p > 0)
                .ok_or("SSH port must be 1-65535")?,
        )
    };
    let user = Some(user.trim().to_owned()).filter(|u| !u.is_empty());
    if user.is_some() && host.contains('@') {
        return Err("Give the user in one place, not both".into());
    }
    let key = key.trim();
    Ok(SshTarget {
        host: host.to_owned(),
        user,
        ssh_port: ssh_port.filter(|p| *p != 22),
        identity_file: (key != "agent" && !key.is_empty()).then(|| key.to_owned()),
        daemon_port: None,
    })
}

const STEPS: [&str; 4] = ["Target", "Probe", "Install", "Done"];

/// The run's remote steps (src-tauri `ssh_deploy.rs`) plus the app's own `connect`.
const RUN_STEPS: [&str; 5] = ["key", "install", "secure", "pair", "connect"];

// ----- the chooser (host sheet) -----------------------------------------------------------------

#[component]
fn Choice(
    ico: Ico,
    title: &'static str,
    does: &'static str,
    sub: &'static str,
    on_press: Callback<()>,
) -> impl IntoView {
    view! {
        <button class="dp-opt-btn" on:click=move |_| on_press.run(())>
            <Cut size=10.0 stroke=true class="dp-opt">
                <span class="dp-opt-ico"><Icon ico=ico size=18.0 /></span>
                <span class="dp-opt-text">
                    <span class="dp-opt-h"><span class="hd-strong">{title}</span><span class="hrow-badge t-mono">{does}</span></span>
                    <span class="faint">{sub}</span>
                </span>
                <Icon ico=Ico::ChevronRight size=16.0 class="faint" />
            </Cut>
        </button>
    }
}

/// "Add a host": Address, Pairing link, or (desktop) Deploy to host.
#[component]
pub fn Chooser(method: RwSignal<String>) -> impl IntoView {
    view! {
        <div class="dp-choose">
            <Choice
                ico=Ico::Globe
                title="Address"
                does="connect only"
                sub="Reach a running daemon by host:port. Authorize later with a pairing code."
                on_press=Callback::new(move |_| method.set("direct".into()))
            />
            <Choice
                ico=Ico::Link2
                title="Pairing link"
                does="connect + authorize"
                sub="Paste a link from another device. Adds the host and authorizes this app in one step."
                on_press=Callback::new(move |_| method.set("pair".into()))
            />
            {ssh::available().then(|| view! {
                <Choice
                    ico=Ico::Upload
                    title="Deploy to host"
                    does="install + authorize"
                    sub="Install and start the daemon over SSH. Lands connected and authorized."
                    on_press=Callback::new(move |_| hostview::open_deploy(None))
                />
            })}
        </div>
    }
}

// ----- authorize with a pairing code --------------------------------------------------------------

/// A host added by address that the daemon reached but won't admit: redeem a pairing code from
/// an owner device for this app's credential.
#[component]
pub fn AuthorizeBanner(host: crate::state::hosts::Host, unclaimed: bool) -> impl IntoView {
    let app = crate::state::get();
    let hv = hostview::get();
    let code = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let id = StoredValue::new(host.id.clone());
    let endpoint = host.endpoint.clone();
    let tls = host.tls == Some(true);
    let saved_ssh = host.ssh.clone();
    let name = host.name.clone();
    let authorize = Callback::new(move |_| {
        if busy.get_untracked() {
            return;
        }
        let c = code.get_untracked().trim().to_owned();
        if c.is_empty() {
            error.set(Some("Enter the pairing code".into()));
            return;
        }
        error.set(None);
        busy.set(true);
        let t = PairTarget::Code {
            code: c,
            endpoint: Some(endpoint.clone()),
            tls,
        };
        let ssh_t = saved_ssh.clone();
        spawn_local(async move {
            let r = pairing::pair(app.hosts, &t, false, None).await;
            busy.set(false);
            match r {
                Ok(h) => {
                    // Pairing re-saves the host; keep its SSH route.
                    if ssh_t.is_some() {
                        app.hosts.update(&h.id, |x| x.ssh = ssh_t.clone());
                    }
                    code.set(String::new());
                    app.conn.activate(&h.id);
                    app.toasts.push(
                        Toast::new(ToastKind::Ok, format!("Authorized on {}", h.name))
                            .detail(h.endpoint),
                    );
                }
                Err(e) => error.set(Some(e)),
            }
        });
    });
    let body = if unclaimed {
        format!("This app reached {name} at {}, but no device owns the daemon yet, so it admits nobody. Run `frogg-next daemon pair` on the host and enter the code here to authorize this app as owner.", host.endpoint)
    } else {
        format!("This app reached {name} at {}, but the daemon hasn't authorized it, so sessions stay hidden. On a device already paired with {name}, open Hosts › Pair a device and enter the 8-character code here.", host.endpoint)
    };
    view! {
        <div class="off-banner wait">
            <div class="off-head">
                <span class="off-flag wait"></span>
                <span class="hd-strong">"Authorize with pairing code"</span>
            </div>
            <span class="off-body">{body}</span>
            <Field label="Pairing code" error=Signal::derive(move || error.get())>
                <TextInput value=code mono=true placeholder="XXXX-XXXX" on_enter=authorize />
            </Field>
            <div class="set-acts">
                <Button
                    kind=ButtonKind::Primary
                    label=Signal::derive(move || if busy.get() { "Authorizing…".to_string() } else { "Authorize".to_string() })
                    icon=Ico::KeyRound
                    disabled=Signal::derive(move || busy.get())
                    on_press=authorize
                />
                <Button label="Use the daemon password instead" on_press=Callback::new(move |_| hv.open(hostview::HostDialog::Edit(id.get_value()))) />
                <Button kind=ButtonKind::Danger label="Remove host…" on_press=Callback::new(move |_| hv.open(hostview::HostDialog::Remove(id.get_value()))) />
            </div>
        </div>
    }
}

// ----- the wizard -------------------------------------------------------------------------------

fn kv(rows: Vec<(&'static str, String, &'static str)>) -> impl IntoView {
    view! {
        <div class="dp-kv">
            {rows.into_iter().map(|(k, v, c)| view! {
                <span class="t-label">{k}</span><span class=format!("t-mono {c}")>{v}</span>
            }).collect_view()}
        </div>
    }
}

fn steps_bar(step: u8) -> impl IntoView {
    view! {
        <div class="dp-steps">
            {STEPS.iter().enumerate().map(|(i, s)| {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Ok,
    Run,
    Out,
    Err,
}

/// Everything one run of the wizard holds; dropped when it closes.
#[derive(Clone, Copy)]
struct Wiz {
    step: RwSignal<u8>,
    host: RwSignal<String>,
    user: RwSignal<String>,
    port: RwSignal<String>,
    auth: RwSignal<String>,
    key: RwSignal<String>,
    password: RwSignal<String>,
    reach: RwSignal<Option<Reach>>,
    reaching: RwSignal<bool>,
    configs: RwSignal<Vec<ConfigHost>>,
    keys: RwSignal<KeyScan>,
    extra_key: RwSignal<Option<String>>,
    error: RwSignal<Option<String>>,
    target: RwSignal<Option<SshTarget>>,
    probe: RwSignal<Option<DeployProbe>>,
    probing: RwSignal<bool>,
    releases: RwSignal<ssh::Releases>,
    channel: RwSignal<String>,
    log: RwSignal<Vec<(Line, String)>>,
    done_steps: RwSignal<Vec<String>>,
    running: RwSignal<bool>,
    job: RwSignal<Option<String>>,
    result: RwSignal<Option<crate::state::hosts::Host>>,
    lan_locked: RwSignal<bool>,
    /// Redeploying this saved host.
    host_id: RwSignal<Option<String>>,
}

impl Wiz {
    fn new() -> Self {
        Self {
            step: RwSignal::new(1),
            host: RwSignal::new(String::new()),
            user: RwSignal::new(String::new()),
            port: RwSignal::new("22".into()),
            auth: RwSignal::new("key".into()),
            key: RwSignal::new("agent".into()),
            password: RwSignal::new(String::new()),
            reach: RwSignal::new(None),
            reaching: RwSignal::new(false),
            configs: RwSignal::new(Vec::new()),
            keys: RwSignal::new(KeyScan::default()),
            extra_key: RwSignal::new(None),
            error: RwSignal::new(None),
            target: RwSignal::new(None),
            probe: RwSignal::new(None),
            probing: RwSignal::new(false),
            releases: RwSignal::new(ssh::Releases::default()),
            channel: RwSignal::new("next".into()),
            log: RwSignal::new(Vec::new()),
            done_steps: RwSignal::new(Vec::new()),
            running: RwSignal::new(false),
            job: RwSignal::new(None),
            result: RwSignal::new(None),
            lan_locked: RwSignal::new(false),
            host_id: RwSignal::new(None),
        }
    }

    fn password(&self) -> Option<String> {
        (self.auth.get_untracked() == "password")
            .then(|| self.password.get_untracked())
            .filter(|p| !p.is_empty())
    }

    fn push(&self, kind: Line, text: impl Into<String>) {
        self.log.update(|l| l.push((kind, text.into())));
    }

    fn check_reach(&self) {
        let w = *self;
        let Ok(t) = form_target(
            &w.host.get_untracked(),
            &w.user.get_untracked(),
            &w.port.get_untracked(),
            "agent",
        ) else {
            w.reach.set(None);
            return;
        };
        w.reaching.set(true);
        spawn_local(async move {
            let r = ssh::reach(&t).await;
            // Drop a stale answer for a host the user has since changed.
            if w.host.try_get_untracked().as_deref() == Some(t.host.as_str()) {
                let _ = w.reach.try_set(Some(r));
            }
            let _ = w.reaching.try_set(false);
        });
    }

    fn fill_from(&self, c: &ConfigHost) {
        self.host.set(c.alias.clone());
        self.user.set(c.user.clone().unwrap_or_default());
        self.port.set(c.port.unwrap_or(22).to_string());
        self.auth.set("key".into());
        match &c.identity_file {
            Some(k) => {
                if !self.keys.get_untracked().keys.iter().any(|x| &x.path == k) {
                    self.extra_key.set(Some(k.clone()));
                }
                self.key.set(k.clone());
            }
            None => self.key.set("agent".into()),
        }
        self.check_reach();
    }

    fn run_probe(&self) {
        let w = *self;
        let Some(t) = w.target.get_untracked() else {
            return;
        };
        w.error.set(None);
        w.probe.set(None);
        w.probing.set(true);
        w.step.set(2);
        let pw = w.password();
        spawn_local(async move {
            let r = ssh::deploy_probe(&t, pw.as_deref()).await;
            let _ = w.probing.try_set(false);
            match r {
                Ok(p) => {
                    let _ = w.channel.try_set(default_channel(&p).into());
                    let _ = w.probe.try_set(Some(p));
                }
                Err(e) => {
                    let _ = w.error.try_set(Some(e));
                }
            }
        });
        spawn_local(async move {
            let r = ssh::deploy_releases().await;
            let _ = w.releases.try_set(r);
        });
    }

    fn check_host(&self) {
        let key = if self.auth.get_untracked() == "password" {
            "agent".to_owned()
        } else {
            self.key.get_untracked()
        };
        match form_target(
            &self.host.get_untracked(),
            &self.user.get_untracked(),
            &self.port.get_untracked(),
            &key,
        ) {
            Ok(t) => {
                if self.auth.get_untracked() == "password" && self.password().is_none() {
                    self.error.set(Some("Enter the SSH password".into()));
                    return;
                }
                self.target.set(Some(t));
                self.run_probe();
            }
            Err(e) => self.error.set(Some(e)),
        }
    }

    fn tag(&self) -> Option<String> {
        let r = self.releases.get_untracked();
        if self.channel.get_untracked() == "stable" {
            r.stable
        } else {
            r.next
        }
    }

    fn installed(&self) -> Option<ssh::Installed> {
        let p = self.probe.get_untracked()?;
        let i = if self.channel.get_untracked() == "stable" {
            p.stable
        } else {
            p.next
        };
        i.path.is_some().then_some(i)
    }

    fn start(&self, skip_install: bool) {
        let w = *self;
        let app = crate::state::get();
        let Some(mut t) = w.target.get_untracked() else {
            return;
        };
        let channel = w.channel.get_untracked();
        t.daemon_port = Some(channel_port(&channel));
        let job = crate::state::hosts::new_host_id();
        let fresh = w.installed().is_none();
        let input = RunInput {
            job: job.clone(),
            target: t.clone(),
            password: w.password(),
            channel: channel.clone(),
            tag: w.tag(),
            fresh,
            skip_install,
        };
        w.log.set(Vec::new());
        w.done_steps.set(Vec::new());
        w.error.set(None);
        w.job.set(Some(job.clone()));
        w.running.set(true);
        w.step.set(3);
        w.push(
            Line::Run,
            format!(
                "ssh {} ({})",
                t.label(),
                if input.password.is_some() {
                    "password"
                } else {
                    "key"
                }
            ),
        );
        let sink_job = job.clone();
        ssh::on_deploy_event(Some(std::rc::Rc::new(move |ev: ssh::DeployEvent| {
            if ev.job != sink_job {
                return;
            }
            match ev.kind.as_str() {
                "step" => {
                    let (Some(step), Some(status)) = (ev.step, ev.status) else {
                        return;
                    };
                    if status != "running" {
                        let _ = w.done_steps.try_update(|d| d.push(step.clone()));
                    }
                    let label = match step.as_str() {
                        "key" => "authorizing this machine's SSH key",
                        "install" => "installing the daemon",
                        "secure" => "turning trusted LAN off",
                        "pair" => "issuing a pairing code for this app",
                        _ => return,
                    };
                    if status == "running" {
                        w.push(Line::Run, label);
                    }
                }
                _ => {
                    let text = ev.text.unwrap_or_default();
                    if text.trim().is_empty() {
                        return;
                    }
                    let kind = if ev.stderr {
                        Line::Err
                    } else if text.starts_with('✓') {
                        Line::Ok
                    } else {
                        Line::Out
                    };
                    let text = text.trim_start_matches('✓').trim_start().to_owned();
                    let _ = w.log.try_update(|l| {
                        l.push((kind, text));
                        // Keep the tail; the installer can be chatty.
                        if l.len() > 400 {
                            l.drain(..l.len() - 400);
                        }
                    });
                }
            }
        })));
        spawn_local(async move {
            let r: Result<crate::state::hosts::Host, String> = async {
                let d = ssh::deploy_run(&input).await?;
                w.push(Line::Run, "connecting through an SSH tunnel and authorizing this app");
                let mut saved = t.clone();
                if let Some(k) = d.identity_file.clone() {
                    saved.identity_file = Some(k);
                }
                let setup = format!("deploy-{job}");
                let endpoint = ssh::tunnel_open(&setup, &saved).await?;
                let target = match (&d.pair.code, &d.pair.deep_link) {
                    (Some(code), _) => (code.clone(), false),
                    (None, Some(link)) => match pairing::parse(link, Some(&endpoint), false) {
                        Some(PairTarget::Direct { link, .. }) => match link.pairing_code {
                            Some(c) => (c, false),
                            None => (String::new(), true),
                        },
                        _ => {
                            ssh::tunnel_close(&setup).await;
                            return Err("The daemon only offered a relay pairing link; pair it with that link instead.".into());
                        }
                    },
                    _ => (String::new(), true),
                };
                let pt = PairTarget::Code {
                    code: target.0,
                    endpoint: Some(endpoint),
                    tls: false,
                };
                let paired = pairing::pair(app.hosts, &pt, target.1, None).await;
                ssh::tunnel_close(&setup).await;
                let h = paired?;
                let keep_name = w.host_id.get_untracked().is_some();
                let name = saved.short_name();
                let h = app
                    .hosts
                    .update(&h.id, |x| {
                        x.ssh = Some(saved.clone());
                        if !keep_name || x.name.starts_with("127.0.0.1") {
                            x.name = name;
                        }
                    })
                    .ok_or("The host vanished while saving")?;
                let _ = w.lan_locked.try_set(d.lan_locked);
                Ok(h)
            }
            .await;
            ssh::on_deploy_event(None);
            let _ = w.running.try_set(false);
            let _ = w.job.try_set(None);
            match r {
                Ok(h) => {
                    let _ = w.done_steps.try_update(|d| d.push("connect".into()));
                    w.push(Line::Ok, "connected and authorized");
                    app.conn.activate(&h.id);
                    let _ = w.result.try_set(Some(h));
                    let _ = w.step.try_set(4);
                }
                Err(e) => {
                    w.push(Line::Err, e.clone());
                    let _ = w.error.try_set(Some(e));
                }
            }
        });
    }
}

#[component]
pub fn DeployWizard() -> impl IntoView {
    let hv = hostview::get();
    let open = Signal::derive(move || hv.deploy.get().is_some());
    let close = Callback::new(move |_| {
        hv.deploy.set(None);
    });
    view! {
        <Sheet open=open on_close=close title="Deploy to host".to_string() width=600.0>
            {move || hv.deploy.get().map(|id| view! { <Wizard host_id=id /> })}
        </Sheet>
    }
}

#[component]
fn Wizard(host_id: Option<String>) -> impl IntoView {
    let app = crate::state::get();
    let w = Wiz::new();
    w.host_id.set(host_id.clone());
    // Redeploy: the saved target, straight to Probe. A direct host without one prefills Host.
    if let Some(h) = host_id
        .as_deref()
        .and_then(|id| app.hosts.find_untracked(id))
    {
        match h.ssh.clone() {
            Some(t) => {
                w.host.set(t.host.clone());
                w.user.set(t.user.clone().unwrap_or_default());
                w.port.set(t.ssh_port.unwrap_or(22).to_string());
                if let Some(k) = t.identity_file.clone() {
                    w.extra_key.set(Some(k.clone()));
                    w.key.set(k);
                }
                let mut t = t;
                t.daemon_port = None;
                w.target.set(Some(t));
                w.run_probe();
            }
            None => {
                let host = h
                    .endpoint
                    .rsplit_once(':')
                    .map(|(a, _)| a)
                    .unwrap_or(&h.endpoint);
                w.host.set(host.to_owned());
                w.check_reach();
            }
        }
    }
    spawn_local(async move {
        let c = ssh::config_hosts().await;
        let _ = w.configs.try_set(c);
        let k = ssh::keys().await;
        // The first detected key beats the agent when the agent holds nothing.
        if w.key.get_untracked() == "agent" && k.agent.unwrap_or(0) == 0 {
            if let Some(first) = k.keys.first() {
                let _ = w.key.try_set(first.path.clone());
            }
        }
        let _ = w.keys.try_set(k);
    });
    on_cleanup(move || {
        if let Some(job) = w.job.get_untracked() {
            spawn_local(async move { ssh::deploy_cancel(&job).await });
        }
        ssh::on_deploy_event(None);
    });
    let body = move || match w.step.get() {
        1 => view! { <TargetStep w=w /> }.into_any(),
        2 => view! { <ProbeStep w=w /> }.into_any(),
        3 => view! { <InstallStep w=w /> }.into_any(),
        _ => view! { <DoneStep w=w /> }.into_any(),
    };
    view! {
        <div class="dp-wiz">
            {move || steps_bar(w.step.get())}
            {body}
        </div>
    }
}

#[component]
fn TargetStep(w: Wiz) -> impl IntoView {
    let hv = hostview::get();
    let menu = RwSignal::new(false);
    let state = move || {
        if w.reaching.get() {
            return ("", "Checking…".to_owned());
        }
        match w.reach.get() {
            None => ("", "Type a host, or pick one from ~/.ssh/config".to_owned()),
            Some(r) if r.ok => ("ok", format!("Host online · {} ms", r.ms.unwrap_or(0))),
            Some(r) => (
                "bad",
                r.error
                    .unwrap_or_else(|| format!("No response from {}", w.host.get_untracked())),
            ),
        }
    };
    let submit = Callback::new(move |_| w.check_host());
    let key_options = move || {
        let k = w.keys.get();
        let agent_hint = match k.agent {
            Some(1) => "1 identity".to_owned(),
            Some(n) => format!("{n} identities"),
            None => "no agent running".to_owned(),
        };
        let mut o = vec![SelectOption {
            hint: Some(agent_hint),
            ..SelectOption::new("agent", "ssh-agent")
        }];
        for key in &k.keys {
            o.push(SelectOption {
                hint: Some(key.kind.clone()),
                ..SelectOption::new(key.path.clone(), key.path.clone())
            });
        }
        if let Some(x) = w.extra_key.get() {
            if !k.keys.iter().any(|k| k.path == x) {
                o.push(SelectOption {
                    hint: Some("chosen".into()),
                    ..SelectOption::new(x.clone(), x)
                });
            }
        }
        o
    };
    let key_hint = move || {
        let k = w.keys.get();
        let found = match k.keys.len() {
            0 => "No keys in ~/.ssh".to_owned(),
            1 => "1 key in ~/.ssh".to_owned(),
            n => format!("{n} keys in ~/.ssh"),
        };
        match k.agent {
            Some(n) => format!(
                "{found} · ssh-agent has {n} {}",
                if n == 1 { "identity" } else { "identities" }
            ),
            None => format!("{found} · no ssh-agent"),
        }
    };
    let browse = Callback::new(move |_| {
        spawn_local(async move {
            if let Some(p) = ssh::pick_key().await {
                let _ = w.extra_key.try_set(Some(p.clone()));
                let _ = w.key.try_set(p);
            }
        });
    });
    view! {
        <span class="faint dp-small">"A machine you reach over SSH. Frogg installs the daemon for your user and authorizes this app; no root needed."</span>
        <label class=move || format!("field dp-reach {}", state().0)>
            <span class="t-label">"Host"</span>
            <div class="dp-inrow">
                <input
                    class="input t-mono"
                    type="text"
                    placeholder="host, user@host or an ssh config alias"
                    spellcheck="false"
                    autocomplete="off"
                    autofocus=true
                    prop:value=move || w.host.get()
                    on:input=move |ev| {
                        w.host.set(event_target_value(&ev));
                        w.reach.set(None);
                    }
                    on:blur=move |_| w.check_reach()
                    on:keydown=move |ev| if ev.key() == "Enter" { ev.prevent_default(); w.check_host(); }
                />
                <div class="dp-rel">
                    <Button label="From SSH config" icon=Ico::FileText on_press=Callback::new(move |_| menu.set(true)) />
                    {move || {
                        let configs = w.configs.get();
                        let items = if configs.is_empty() {
                            vec![MenuItem { icon: Some(Ico::FileText), hint: Some("~/.ssh/config".into()), ..MenuItem::new("No hosts in ~/.ssh/config", || {}) }]
                        } else {
                            configs.into_iter().map(|c| {
                                let hint = c.hint();
                                let label = c.alias.clone();
                                MenuItem { icon: Some(Ico::Server), hint: Some(hint), ..MenuItem::new(label, move || w.fill_from(&c)) }
                            }).collect()
                        };
                        view! { <Menu open=menu on_close=Callback::new(move |_| menu.set(false)) align_right=true min_width=280.0 items=items /> }
                    }}
                </div>
            </div>
            <span class=move || format!("field-hint dp-reach-hint {}", state().0)>
                {move || match state().0 {
                    "ok" => Some(view! { <Icon ico=Ico::Check size=12.0 /> }.into_any()),
                    "bad" => Some(view! { <Icon ico=Ico::AlertTriangle size=12.0 /> }.into_any()),
                    _ => None,
                }}
                {move || state().1}
            </span>
        </label>
        <div class="dp-two">
            <Field label="User"><TextInput value=w.user mono=true placeholder="from ssh config" on_enter=submit /></Field>
            <Field label="SSH port"><TextInput value=w.port mono=true on_enter=submit /></Field>
        </div>
        <Field label="Sign in with">
            <Seg options=vec![("key".into(), "Key".into()), ("password".into(), "Password".into())] value=w.auth on_change=Callback::new(move |x| w.auth.set(x)) />
        </Field>
        {move || if w.auth.get() == "password" {
            view! {
                <Field label="Password" hint=Signal::derive(|| Some("Used once to install; Frogg then adds this machine's key so later connections need no password".to_string()))>
                    <TextInput value=w.password password=true mono=true on_enter=submit />
                </Field>
            }.into_any()
        } else {
            view! {
                <label class="field">
                    <span class="t-label">"Key"</span>
                    <div class="dp-inrow">
                        {move || view! { <Select mono=true value=w.key on_change=Callback::new(move |x| w.key.set(x)) options=key_options() /> }}
                        <Button label="Browse…" icon=Ico::FolderOpen on_press=browse />
                    </div>
                    <span class="field-hint">{key_hint}</span>
                </label>
            }.into_any()
        }}
        {move || w.error.get().map(|e| view! { <span class="field-err">{e}</span> })}
        <div class="add-actions">
            <Button label="Back" icon=Ico::ArrowLeft on_press=Callback::new(move |_| {
                hv.deploy.set(None);
                crate::state::hostview::open_add_host(false);
            }) />
            <Button label="Check host" kind=ButtonKind::Primary icon=Ico::ArrowRight on_press=submit />
        </div>
    }
}

/// The host refused the key but offers password logins (ssh's `Permission denied (..., password)`).
pub fn wants_password(err: &str) -> bool {
    let low = err.to_lowercase();
    low.contains("permission denied")
        && (low.contains("password") || low.contains("keyboard-interactive"))
}

/// Key login failed on a host that takes passwords: ask for it here and retry the probe with it.
#[component]
fn PasswordPrompt(w: Wiz, who: Signal<String>, error: String) -> impl IntoView {
    let tried_password = w.auth.get_untracked() == "password";
    let reason = error
        .split(". ")
        .next()
        .unwrap_or(&error)
        .trim_end_matches('.')
        .to_owned();
    let submit = Callback::new(move |_| {
        if w.password.get_untracked().is_empty() {
            return;
        }
        w.auth.set("password".into());
        w.run_probe();
    });
    view! {
        <div class="dp-sec"><span class="hd-strong">{who}</span><span class="t-mono dp-bad">{if tried_password { "wrong password" } else { "password needed" }}</span></div>
        <span class="field-err">{format!("{reason}.")}</span>
        <Field label="SSH password" hint=Signal::derive(|| Some("Used once to install; Frogg then adds this machine's key so later connections need no password".to_string()))>
            <TextInput value=w.password password=true mono=true on_enter=submit />
        </Field>
        <div class="add-actions">
            <Button label="Back" icon=Ico::ArrowLeft on_press=Callback::new(move |_| w.step.set(1)) />
            <Button label="Sign in" kind=ButtonKind::Primary icon=Ico::ArrowRight on_press=submit />
        </div>
    }
}

#[component]
fn ProbeStep(w: Wiz) -> impl IntoView {
    let who = move || w.target.get().map(|t| t.label()).unwrap_or_default();
    view! {
        {move || {
            if w.probing.get() {
                return view! {
                    <div class="dp-sec"><span class="hd-strong">{who}</span><span class="t-mono faint">"logging in…"</span></div>
                    <div class="dp-bar"><i class="dp-indet"></i></div>
                    <div class="add-actions"><Button label="Back" icon=Ico::ArrowLeft on_press=Callback::new(move |_| w.step.set(1)) /></div>
                }.into_any();
            }
            let failed = w.probe.get().map_or_else(|| w.error.get(), |p| if p.reachable { None } else { p.error.clone() });
            if let Some(e) = failed.filter(|e| wants_password(e)) {
                return view! { <PasswordPrompt w=w who=Signal::derive(who) error=e /> }.into_any();
            }
            let Some(p) = w.probe.get() else {
                return view! {
                    <div class="dp-sec"><span class="hd-strong">{who}</span><span class="t-mono dp-bad">"ssh failed"</span></div>
                    <span class="field-err">{move || w.error.get().unwrap_or_default()}</span>
                    <div class="add-actions">
                        <Button label="Back" icon=Ico::ArrowLeft on_press=Callback::new(move |_| w.step.set(1)) />
                        <Button label="Try again" kind=ButtonKind::Primary icon=Ico::RotateCw on_press=Callback::new(move |_| w.run_probe()) />
                    </div>
                }.into_any();
            };
            if let Some(e) = p.error.clone() {
                return view! {
                    <div class="dp-sec"><span class="hd-strong">{who}</span><span class="t-mono dp-bad">{if p.reachable { "can't install here" } else { "ssh failed" }}</span></div>
                    <span class="field-err">{e}</span>
                    <div class="add-actions">
                        <Button label="Back" icon=Ico::ArrowLeft on_press=Callback::new(move |_| w.step.set(1)) />
                        <Button label="Try again" kind=ButtonKind::Primary icon=Ico::RotateCw on_press=Callback::new(move |_| w.run_probe()) />
                    </div>
                }.into_any();
            }
            let mac = p.os.as_deref() == Some("Darwin");
            let system = format!(
                "{} · {}",
                p.pretty.clone().or(p.os.clone()).unwrap_or_default(),
                p.arch.clone().unwrap_or_default()
            );
            let inst = |name: &str, i: &ssh::Installed| {
                i.path.as_ref().map(|_| {
                    format!(
                        "{name} {}{}",
                        i.version.clone().unwrap_or_else(|| "(version unknown)".into()),
                        match i.running {
                            Some(true) => " · running",
                            Some(false) => " · not running",
                            None => "",
                        }
                    )
                })
            };
            let installed: Vec<String> = [inst("Next", &p.next), inst("Stable", &p.stable)].into_iter().flatten().collect();
            let frogg = if installed.is_empty() { "not installed".to_owned() } else { installed.join(" · ") };
            let service = if mac {
                "launchd agent"
            } else if p.systemd {
                "systemd user unit"
            } else {
                "no user service manager (runs until logout)"
            };
            let rows = vec![
                ("System", system, ""),
                ("Frogg", frogg, if installed.is_empty() { "dp-amber" } else { "" }),
                ("Service", service.to_owned(), ""),
                ("Disk", p.disk_free_kb.map(disk).unwrap_or_else(|| "unknown".into()), ""),
            ];
            view! {
                <div class="dp-sec"><span class="hd-strong">{who}</span><span class="t-mono dp-ok">{format!("ssh ok · {} ms", p.ms)}</span></div>
                {kv(rows)}
                <Field label="Channel">
                    {move || {
                        let r = w.releases.get();
                        let lbl = |n: &str, t: Option<String>| match t { Some(t) => format!("{n} {}", t.trim_start_matches('v')), None => n.to_owned() };
                        view! { <Seg options=vec![("stable".into(), lbl("Stable", r.stable)), ("next".into(), lbl("Next", r.next))] value=w.channel on_change=Callback::new(move |v| w.channel.set(v)) /> }
                    }}
                </Field>
                <ProbeActions w=w mac=mac />
            }.into_any()
        }}
    }
}

#[component]
fn ProbeActions(w: Wiz, mac: bool) -> impl IntoView {
    let plan = Memo::new(move |_| {
        w.channel.track();
        w.releases.track();
        let inst = w.installed();
        let tag = w.tag();
        let a = action(
            inst.as_ref().and_then(|i| i.version.as_deref()),
            tag.as_deref(),
        );
        let ver = tag.map(|t| t.trim_start_matches('v').to_owned());
        let port = channel_port(&w.channel.get_untracked());
        (a, ver, inst, port)
    });
    let note = move || {
        let (a, _, inst, port) = plan.get();
        let svc = if mac { "launchd agent" } else { "service" };
        match a {
            Action::Install => format!("Installs to ~/.local/bin, starts at login as a {svc} and listens on port {port}. This app becomes its owner."),
            _ => format!(
                "Replaces {} and restarts the daemon; sessions resume after the restart. This app is authorized as owner.",
                inst.and_then(|i| i.version).unwrap_or_else(|| "the installed daemon".into())
            ),
        }
    };
    let label = move || {
        let (a, ver, _, _) = plan.get();
        let v = ver.unwrap_or_else(|| "latest".into());
        match a {
            Action::Install => format!("Install {v}"),
            Action::Update => format!("Update to {v}"),
            Action::Reinstall => format!("Reinstall {v}"),
        }
    };
    let can_connect = move || plan.get().2.is_some_and(|i| i.running == Some(true));
    let missing_next = move || w.channel.get() == "next" && w.releases.get().next.is_none();
    view! {
        <span class="t-mono faint dp-small">{note}</span>
        <div class="add-actions">
            <Button label="Back" icon=Ico::ArrowLeft on_press=Callback::new(move |_| w.step.set(1)) />
            <Show when=can_connect>
                <Button label="Authorize without reinstalling" on_press=Callback::new(move |_| w.start(true)) />
            </Show>
            <Button label=Signal::derive(label) kind=ButtonKind::Primary icon=Ico::Download disabled=Signal::derive(missing_next) on_press=Callback::new(move |_| w.start(false)) />
        </div>
    }
}

#[component]
fn InstallStep(w: Wiz) -> impl IntoView {
    let host = move || w.target.get().map(|t| t.short_name()).unwrap_or_default();
    let progress = move || {
        let d = w.done_steps.get();
        (d.len() * 100 / RUN_STEPS.len()).min(100)
    };
    let log_ref = NodeRef::<leptos::html::Div>::new();
    // Follow the tail as lines arrive.
    Effect::new(move |_| {
        w.log.track();
        if let Some(el) = log_ref.get() {
            el.set_scroll_top(el.scroll_height());
        }
    });
    view! {
        <div class="dp-sec">
            <span class="hd-strong">{move || if w.running.get() { format!("Installing on {}", host()) } else { format!("Stopped on {}", host()) }}</span>
            <span class="t-mono faint">{move || format!("{} / {}", w.done_steps.get().len(), RUN_STEPS.len())}</span>
        </div>
        <div class="dp-bar"><i style=move || format!("width:{}%", progress())></i></div>
        <Cut size=8.0 class="dp-log t-mono">
            <div class="dp-log-in" node_ref=log_ref>
                {move || w.log.get().into_iter().map(|(k, t)| {
                    let (glyph, cls) = match k {
                        Line::Ok => ("✓", "dp-ok"),
                        Line::Run => ("›", "dp-run"),
                        Line::Err => (" ", "dp-bad"),
                        Line::Out => (" ", "faint"),
                    };
                    view! { <div class=cls><span class="dp-g">{glyph}</span>{t}</div> }
                }).collect_view()}
            </div>
        </Cut>
        <div class="add-actions">
            {move || if w.running.get() {
                view! {
                    <Button label="Cancel" on_press=Callback::new(move |_| {
                        if let Some(job) = w.job.get_untracked() {
                            spawn_local(async move { ssh::deploy_cancel(&job).await });
                        }
                    }) />
                }.into_any()
            } else {
                view! {
                    <Button label="Back" icon=Ico::ArrowLeft on_press=Callback::new(move |_| w.run_probe()) />
                    <Button label="Retry" kind=ButtonKind::Primary icon=Ico::RotateCw on_press=Callback::new(move |_| w.start(false)) />
                }.into_any()
            }}
        </div>
    }
}

#[component]
fn DoneStep(w: Wiz) -> impl IntoView {
    let app = crate::state::get();
    let hv = hostview::get();
    let Some(h) = w.result.get_untracked() else {
        return ().into_any();
    };
    let t = h.ssh.clone().unwrap_or_default();
    let mac = w.probe.get_untracked().and_then(|p| p.os).as_deref() == Some("Darwin");
    let ver = w
        .tag()
        .map(|t| t.trim_start_matches('v').to_owned())
        .unwrap_or_default();
    let service = if mac { "launchd agent" } else { "user service" };
    let addr = format!(
        "{} → 127.0.0.1:{}",
        t.label(),
        t.daemon_port.unwrap_or(ssh::DEFAULT_DAEMON_PORT)
    );
    let role = h.role.clone().unwrap_or_else(|| "owner".into());
    let id = StoredValue::new(h.id.clone());
    let name = h.name.clone();
    let lan = if w.lan_locked.get_untracked() {
        "other devices need a pairing code"
    } else {
        "unchanged"
    };
    view! {
        <div class="dp-done">
            <span class="dp-check"><Icon ico=Ico::Check size=22.0 /></span>
            <span class="t-display hd-title">{format!("{name} is running")}</span>
            <span class="t-mono faint">{format!("{} · {ver} · {service} active", t.short_name())}</span>
        </div>
        <span class="dp-conn"><span class="hdot online"></span><span>{format!("Connected and authorized · this app is the {role}")}</span></span>
        {kv(vec![
            ("Tunnel", format!("ssh {addr}"), ""),
            ("Authorized", format!("this app, as {role}"), "dp-ok"),
            ("LAN access", lan.to_owned(), ""),
        ])}
        <div class="add-actions">
            <Button label="Close" on_press=Callback::new(move |_| hv.deploy.set(None)) />
            <Button label=format!("Open {name}") kind=ButtonKind::Primary icon=Ico::ArrowRight on_press=Callback::new(move |_| {
                hv.deploy.set(None);
                hv.view(Some(id.get_value()), true);
                app.ui.set_tool(crate::state::ui::Tool::Hosts);
            }) />
        </div>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions() {
        assert_eq!(action(None, Some("v1.2.3")), Action::Install);
        assert_eq!(action(Some("1.2.3"), Some("v1.2.3")), Action::Reinstall);
        assert_eq!(action(Some("1.2.2"), Some("v1.2.3")), Action::Update);
        assert_eq!(action(Some("1.2.2"), None), Action::Update);
    }

    #[test]
    fn disk_and_channels() {
        assert_eq!(disk(40 * 1024 * 1024), "40 GB free");
        assert_eq!(disk(1024 * 1024 + 512 * 1024), "1.5 GB free");
        let mut p = DeployProbe::default();
        assert_eq!(default_channel(&p), "next");
        p.stable.path = Some("/x".into());
        assert_eq!(default_channel(&p), "stable");
        p.next.path = Some("/y".into());
        assert_eq!(default_channel(&p), "next");
        assert_eq!(channel_port("stable"), 9999);
        assert_eq!(channel_port("next"), 9969);
    }

    #[test]
    fn password_fallback() {
        assert!(wants_password(
            "claude@192.168.1.9: Permission denied (publickey,password).. Load the key"
        ));
        assert!(!wants_password("claude@h: Permission denied (publickey)."));
        assert!(!wants_password("Connection refused"));
    }

    #[test]
    fn form_targets() {
        let t = form_target(" box.lan ", "frogg", "22", "~/.ssh/id_ed25519").unwrap();
        assert_eq!(t.host, "box.lan");
        assert_eq!(t.user.as_deref(), Some("frogg"));
        assert_eq!(t.ssh_port, None);
        assert_eq!(t.identity_file.as_deref(), Some("~/.ssh/id_ed25519"));
        let a = form_target("box", "", "2222", "agent").unwrap();
        assert_eq!(a.ssh_port, Some(2222));
        assert_eq!(a.identity_file, None);
        assert!(form_target("", "", "", "agent").is_err());
        assert!(form_target("me@box", "you", "", "agent").is_err());
        assert!(form_target("box", "", "99999", "agent").is_err());
    }
}

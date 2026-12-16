//! The install step of the sign-in sheet: checks the host for the provider's CLI, installs it
//! with one tap when the host can (`provider.update.install`), or shows the exact command to
//! copy when it can't. Hands over to sign-in once the CLI is there.

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::{Busy, CopyButton};
use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::native;
use crate::state::config::{call, ns, provider_label, s};
use crate::state::provider_install::{
    elapsed, find_entry, install_outcome, plan_install, InstallPlan,
};
use crate::state::signin::{close_sign_in, SignInTarget};

#[derive(Debug, Clone, PartialEq)]
enum Step {
    Checking,
    Plan(InstallPlan),
    Installing,
    Failed {
        error: String,
        output: Option<String>,
        command: Option<String>,
    },
    /// Installed, but the provider has no app sign-in on this host.
    NoSignIn,
}

#[component]
pub fn InstallStep(target: SignInTarget, on_ready: Callback<()>) -> impl IntoView {
    let app = crate::state::get();
    let step = RwSignal::new(Step::Checking);
    let started = RwSignal::new(0u64);
    let now = RwSignal::new(0u64);
    let provider = StoredValue::new(target.provider.clone());
    let host = StoredValue::new(target.host_id.clone());
    let name = provider_label(&target.provider);
    let alive = StoredValue::new(true);
    on_cleanup(move || alive.set_value(false));

    let client = move || {
        host.get_value()
            .or_else(|| app.hosts.active_id.get_untracked())
            .and_then(|h| app.conn.client_of(&h))
            .filter(|c| c.is_connected())
    };
    let fail = move |error: String, output: Option<String>| {
        let command = match step.get_untracked() {
            Step::Plan(InstallPlan::Auto { command }) => command,
            _ => None,
        };
        step.set(Step::Failed {
            error,
            output,
            command,
        });
    };

    // The CLI is there: sign in, or say so when this provider has no app sign-in.
    let proceed = move || {
        let Some(c) = client() else {
            return on_ready.run(());
        };
        spawn_local(async move {
            let p = provider.get_value();
            let has_account = ns(
                &c,
                "provider.account.list.request",
                json!({ "provider": p }),
            )
            .await
            .ok()
            .and_then(|v| v.get("accounts").and_then(Value::as_array).cloned())
            .is_some_and(|a| a.iter().any(|x| s(x, "provider") == p));
            if !alive.get_value() {
                return;
            }
            if has_account {
                on_ready.run(());
            } else {
                step.set(Step::NoSignIn);
            }
        });
    };

    let check = move || {
        step.set(Step::Checking);
        let Some(c) = client() else {
            return step.set(Step::Failed {
                error: "Host offline. Reconnect and try again.".to_owned(),
                output: None,
                command: None,
            });
        };
        spawn_local(async move {
            let p = provider.get_value();
            let res = call(
                &c,
                "provider.update.check.request",
                json!({ "forceRefresh": true }),
                "provider.update.check.response",
                Some(60_000),
            )
            .await;
            if !alive.get_value() {
                return;
            }
            // A daemon that can't check still lets the user copy the command.
            let plan = match &res {
                Ok(v) => plan_install(&p, find_entry(v, &p)),
                Err(_) => plan_install(&p, None),
            };
            if plan == InstallPlan::Ready {
                proceed();
            } else {
                step.set(Step::Plan(plan));
            }
        });
    };
    check();

    let install = Callback::new(move |_| {
        let Some(c) = client() else {
            return fail("Host offline. Reconnect and try again.".to_owned(), None);
        };
        let keep = step.get_untracked();
        step.set(Step::Installing);
        let t0 = (js_sys::Date::now() / 1000.0) as u64;
        started.set(t0);
        now.set(t0);
        let tick = set_interval_with_handle(
            move || now.set((js_sys::Date::now() / 1000.0) as u64),
            Duration::from_secs(1),
        )
        .ok();
        spawn_local(async move {
            let res = call(
                &c,
                "provider.update.install.request",
                json!({ "provider": provider.get_value() }),
                "provider.update.install.response",
                Some(600_000),
            )
            .await;
            if let Some(h) = tick {
                h.clear();
            }
            if !alive.get_value() {
                return;
            }
            let command = match keep {
                Step::Plan(InstallPlan::Auto { command }) => command,
                _ => None,
            };
            match res {
                Ok(v) => match install_outcome(&v) {
                    Ok(()) => check(),
                    Err(error) => step.set(Step::Failed {
                        error,
                        output: v
                            .get("output")
                            .and_then(Value::as_str)
                            .filter(|o| !o.trim().is_empty())
                            .map(str::to_owned),
                        command,
                    }),
                },
                Err(error) => step.set(Step::Failed {
                    error,
                    output: None,
                    command,
                }),
            }
        });
    });
    let recheck = Callback::new(move |_| check());
    let n2 = name.clone();

    view! {
        <div class="sheet-head">
            <span class="si-head">
                <span class="t-label">{name.clone()}</span>
                <span class="t-display sheet-title">{format!("Set up {n2}")}</span>
            </span>
            <button class="icon-btn" aria-label="Close" on:click=|_| close_sign_in()>
                <Icon ico=Ico::X size=16.0 />
            </button>
        </div>
        <div class="si-body">
            {move || {
                let n = name.clone();
                match step.get() {
                    Step::Checking => view! { <Busy text="Checking the host…" /> }.into_any(),
                    Step::Installing => view! {
                        <Busy text=format!(
                            "Installing {n} on the host… {}",
                            elapsed(now.get().saturating_sub(started.get()))
                        ) />
                    }.into_any(),
                    Step::Plan(InstallPlan::Auto { command }) => view! {
                        <div class="si-steps m-enter">
                            <span class="muted">{format!("{n} isn't installed on this host. Install it, then sign in.")}</span>
                            <div class="set-acts">
                                <Button kind=ButtonKind::Primary icon=Ico::Download label="Install" on_press=install />
                            </div>
                            {command.map(|c| view! { <CommandRow command=c /> })}
                        </div>
                    }.into_any(),
                    Step::Plan(InstallPlan::Manual { command, docs }) => view! {
                        <div class="si-steps m-enter">
                            <span class="muted">{format!("{n} isn't installed on this host, and the host can't install it for you. Run this on the host, then check again.")}</span>
                            {command.map(|c| view! { <CommandRow command=c /> })}
                            <div class="set-acts">
                                <Button kind=ButtonKind::Primary label="Check again" on_press=recheck />
                                {docs.map(|d| {
                                    let d = StoredValue::new(d);
                                    view! { <Button icon=Ico::ExternalLink label="Install guide" on_press=Callback::new(move |_| native::open_external(&d.get_value())) /> }
                                })}
                            </div>
                        </div>
                    }.into_any(),
                    Step::Failed { error, output, command } => view! {
                        <div class="si-steps m-enter">
                            <span class="set-err" role="alert">{error}</span>
                            {output.map(|o| view! { <pre class="si-tail t-mono">{o}</pre> })}
                            {command.map(|c| view! {
                                <span class="muted">"Or run it on the host yourself:"</span>
                                <CommandRow command=c />
                            })}
                        </div>
                    }.into_any(),
                    Step::NoSignIn => view! {
                        <div class="si-done m-enter">
                            <Icon ico=Ico::Check size=16.0 class="mint" />
                            <span class="muted">{format!("{n} is installed. It has no sign-in in the app: it uses the credentials it is set up with on the host.")}</span>
                        </div>
                    }.into_any(),
                    Step::Plan(InstallPlan::Ready) => view! { <Busy text="Starting sign-in…" /> }.into_any(),
                }
            }}
        </div>
        <div class="si-foot">
            {move || matches!(step.get(), Step::Failed { .. }).then(|| view! { <Button label="Try again" on_press=recheck /> })}
            {move || if step.get() == Step::NoSignIn {
                view! { <Button kind=ButtonKind::Primary label="Done" on_press=Callback::new(|_| close_sign_in()) /> }.into_any()
            } else {
                view! { <Button label="Cancel" on_press=Callback::new(|_| close_sign_in()) /> }.into_any()
            }}
        </div>
    }
}

/// The exact install command, copyable.
#[component]
fn CommandRow(command: String) -> impl IntoView {
    view! {
        <div class="si-code-row">
            <span class="si-code t-mono">{command.clone()}</span>
            <CopyButton text=command label="Copy" />
        </div>
    }
}

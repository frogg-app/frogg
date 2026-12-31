//! Signing in to a provider from inside a sandbox (`state::guest`). There are no terminals there:
//! the daemon runs the provider's own command and answers `guest.provider_login.*` with what it
//! printed, read as [`super::SignIn`] reads a terminal's.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::{Busy, Steps};
use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::state::config::{self, provider_label, Answer};
use crate::state::signin::{close_sign_in, last_line, parse_login, LoginState};

const POLL_MS: i32 = 2_000;
/// An answer waits on the daemon's side for something to show.
const WAIT_MS: u64 = 60_000;

async fn step(step: &str, provider: &str, code: Option<&str>) -> Answer {
    let kind = format!("guest.provider_login.{step}");
    let mut fields = json!({ "provider": provider });
    if let Some(c) = code {
        fields["code"] = c.into();
    }
    config::call(
        &config::need()?,
        &format!("{kind}.request"),
        fields,
        &format!("{kind}.response"),
        Some(WAIT_MS),
    )
    .await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Waiting,
    Done,
    Failed,
}

/// What an answer means: the phase, and why when it failed.
fn read(answer: &Value) -> (Phase, LoginState, Option<String>) {
    let output = answer["output"].as_str().unwrap_or_default();
    let login = parse_login(output);
    let failed = |why: Option<String>| {
        why.unwrap_or_else(|| "The sign-in ended without confirming. Try again.".to_owned())
    };
    match answer["state"].as_str() {
        Some("running") => (Phase::Waiting, login, None),
        Some("done") => (Phase::Done, login, None),
        Some("failed") => {
            let why = login.error.clone().or_else(|| last_line(output));
            (Phase::Failed, login, Some(failed(why)))
        }
        // Cancelled, or the sandbox restarted.
        _ => (Phase::Failed, login, Some(failed(None))),
    }
}

#[component]
pub fn SandboxSignIn(provider: String, on_retry: Callback<()>) -> impl IntoView {
    let phase = RwSignal::new(Phase::Starting);
    let state = RwSignal::new(LoginState::default());
    let error = RwSignal::new(None::<String>);
    let name = provider_label(&provider);
    let provider = StoredValue::new(provider);
    let alive = StoredValue::new(true);
    on_cleanup(move || {
        let _ = alive.try_set_value(false);
        if phase.get_untracked() != Phase::Done {
            let p = provider.get_value();
            spawn_local(async move {
                let _ = step("cancel", &p, None).await;
            });
        }
    });
    let settled = move || {
        !alive.try_get_value().unwrap_or(false)
            || matches!(phase.get_untracked(), Phase::Done | Phase::Failed)
    };
    let take = move |answer: Answer| {
        if settled() {
            return;
        }
        match answer {
            Ok(v) => {
                let (next, login, why) = read(&v);
                state.set(login);
                error.set(why);
                phase.set(next);
                if next == Phase::Done {
                    config::get().load_providers();
                }
            }
            Err(e) => {
                error.set(Some(e));
                phase.set(Phase::Failed);
            }
        }
    };
    spawn_local(async move {
        take(step("start", &provider.get_value(), None).await);
        while !settled() {
            crate::plugins::sandbox::sleep(POLL_MS).await;
            if settled() {
                return;
            }
            // A dropped connection comes back; the sign-in goes on without it.
            if let Ok(v) = step("get", &provider.get_value(), None).await {
                take(Ok(v));
            }
        }
    });
    let refused = RwSignal::new(None::<String>);
    let send_code = Callback::new(move |code: String| {
        refused.set(None);
        spawn_local(async move {
            match step("submit_code", &provider.get_value(), Some(code.trim())).await {
                Ok(v) => take(Ok(v)),
                Err(e) => {
                    let _ = refused.try_set(Some(e));
                }
            }
        });
    });
    let title = name.clone();
    view! {
        <div class="sheet-head">
            <span class="si-head">
                <span class="t-label">{name}</span>
                <span class="t-display sheet-title">
                    {move || if phase.get() == Phase::Done { "Signed in".to_owned() } else { format!("Sign in to {title}") }}
                </span>
            </span>
            <button class="icon-btn" aria-label="Close" on:click=|_| close_sign_in()>
                <Icon ico=Ico::X size=16.0 />
            </button>
        </div>
        <div class="si-body">
            {move || match phase.get() {
                Phase::Starting => view! { <Busy text="Starting the sign-in…" /> }.into_any(),
                Phase::Waiting => view! {
                    <Steps headless=true state=state tail=RwSignal::new(String::new()) send_code=send_code />
                    {move || refused.get().map(|e| view! { <span class="set-err" role="alert">{e}</span> })}
                }
                .into_any(),
                Phase::Done => view! {
                    <div class="si-done m-enter">
                        <Icon ico=Ico::Check size=16.0 class="mint" />
                        <span class="muted">"New chats can use it now."</span>
                    </div>
                }
                .into_any(),
                Phase::Failed => view! { <span class="set-err" role="alert">{error.get().unwrap_or_default()}</span> }.into_any(),
            }}
        </div>
        <div class="si-foot">
            {move || (phase.get() == Phase::Failed).then(|| view! { <Button label="Try again" on_press=on_retry /> })}
            {move || if phase.get() == Phase::Done {
                view! { <Button kind=ButtonKind::Primary label="Done" on_press=Callback::new(|_| close_sign_in()) /> }.into_any()
            } else {
                view! { <Button label="Cancel" on_press=Callback::new(|_| close_sign_in()) /> }.into_any()
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_says_what_to_do_next() {
        let at = |state: &str, output: &str| read(&json!({ "state": state, "output": output }));
        let (phase, login, _) = at(
            "running",
            "Open https://x.example/oauth\nPaste code here > ",
        );
        assert_eq!(phase, Phase::Waiting);
        assert!(login.wants_code);
        assert_eq!(login.url.as_deref(), Some("https://x.example/oauth"));
        assert_eq!(at("done", "").0, Phase::Done);
        let (phase, _, why) = at("failed", "Open x\nThat code has expired\n");
        assert_eq!(
            (phase, why.as_deref()),
            (Phase::Failed, Some("That code has expired"))
        );
        assert!(at("idle", "").2.is_some());
    }
}

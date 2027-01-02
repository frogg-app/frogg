//! The sign-in a sandbox's page shows when this browser may open the page but has lost the
//! credential the app connects with. The daemon's own page (`web_login.html`) is out of reach
//! then: its cookie still counts, so `/login` leads straight back here. Same request, same end.

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{Button, ButtonKind, Logo};
use crate::state::{connection, guest};

/// What to say about a refused sign-in.
fn refusal(status: u16) -> &'static str {
    match status {
        400 | 401 => "That username or password isn't right.",
        429 => "Too many tries. Wait a minute, then try again.",
        500.. => "Something went wrong on the host. Try again in a moment.",
        _ => "This sandbox can't sign you in here.",
    }
}

#[component]
pub fn GuestSignIn() -> impl IntoView {
    let username = RwSignal::new(untrack(guest::me).map(|m| m.username).unwrap_or_default());
    let password = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<&'static str>);
    let go = move || {
        let (name, pass) = (username.get_untracked(), password.get_untracked());
        if busy.get_untracked() {
            return;
        }
        if name.trim().is_empty() || pass.is_empty() {
            error.set(Some("Enter the username and password."));
            return;
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            match connection::web_sign_in(name.trim(), &pass).await {
                // The page loads again and connects with what it was given.
                Ok(()) => return,
                Err(Some(status)) => error.set(Some(refusal(status))),
                Err(None) => error.set(Some("Can't reach the sandbox. Try again in a moment.")),
            }
            busy.set(false);
        });
    };
    view! {
        <div class="root guest-login">
            <form
                class="guest-login-box m-enter"
                on:submit=move |ev| {
                    ev.prevent_default();
                    go();
                }
            >
                <Logo size=34.0 />
                <span class="t-display detail-title">"Sign in"</span>
                <label class="field">
                    <span class="t-label">"Username"</span>
                    <input
                        class="input"
                        name="username"
                        autocomplete="username"
                        autocapitalize="none"
                        spellcheck="false"
                        prop:value=move || username.get()
                        on:input=move |ev| username.set(event_target_value(&ev))
                    />
                </label>
                <label class="field">
                    <span class="t-label">"Password"</span>
                    <input
                        class="input"
                        name="password"
                        type="password"
                        autocomplete="current-password"
                        prop:value=move || password.get()
                        on:input=move |ev| password.set(event_target_value(&ev))
                    />
                </label>
                {move || error.get().map(|e| view! { <span class="gst-err" role="alert">{e}</span> })}
                <Button
                    label=Signal::derive(move || if busy.get() { "Signing in…".to_owned() } else { "Sign in".to_owned() })
                    kind=ButtonKind::Primary
                    busy=busy
                    disabled=busy
                    grow=true
                    on_press=Callback::new(move |_| go())
                />
            </form>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::refusal;

    #[test]
    fn a_refusal_never_says_which_was_wrong() {
        assert_eq!(refusal(400), refusal(401));
        assert_ne!(refusal(401), refusal(429));
        assert_ne!(refusal(404), refusal(503));
    }
}

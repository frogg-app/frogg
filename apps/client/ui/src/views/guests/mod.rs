//! The owner's side of sandboxes (`state::guest`): "New sandbox" ([`SandboxDialog`], from a
//! session's menu or Settings) and the ones there are, under Settings › Devices
//! ([`SandboxesSection`]).

mod create;
mod domain;
mod list;

pub use create::SandboxDialog;
pub use list::SandboxesSection;

use leptos::prelude::*;
use leptos::task::spawn_local;

use crate::components::{Button, Ico, TextInput};
use crate::state::guest::{self, PASSWORD_MIN};

const LINK_CHANGES: &str = "This link is a new one each time the sandbox or Frogg restarts. With your own domain it stays the same: set that up in Settings › Devices.";

/// Copies `text`, saying so on the button for a moment.
#[component]
fn CopyButton(
    #[prop(into)] text: Signal<String>,
    #[prop(optional, into)] label: Option<String>,
) -> impl IntoView {
    let done = RwSignal::new(false);
    let label = StoredValue::new(label.unwrap_or_else(|| "Copy".to_owned()));
    let copy = Callback::new(move |_| {
        let text = text.get_untracked();
        spawn_local(async move {
            if crate::native::clipboard_write(&text).await.is_err() {
                return;
            }
            let _ = done.try_set(true);
            set_timeout(
                move || {
                    let _ = done.try_set(false);
                },
                std::time::Duration::from_millis(1_600),
            );
        });
    });
    view! {
        <Button
            icon=Ico::Copy
            label=Signal::derive(move || if done.get() { "Copied".to_owned() } else { label.get_value() })
            disabled=Signal::derive(move || text.with(String::is_empty))
            on_press=copy
        />
    }
}

/// A sandbox's new password, in plain text: it isn't shown again.
#[component]
fn PasswordField(value: RwSignal<String>) -> impl IntoView {
    let make = Callback::new(move |_| {
        if let Some(p) = guest::new_password() {
            value.set(p);
        }
    });
    view! {
        <div class="gst-field">
            <span class="t-label">"Password"</span>
            <div class="gst-inline">
                <TextInput value=value placeholder=format!("At least {PASSWORD_MIN} characters") mono=true />
                <Button icon=Ico::RefreshCw label="Generate" on_press=make />
                <CopyButton text=value />
            </div>
        </div>
    }
}

/// A link with its copy button.
#[component]
fn LinkField(#[prop(into)] url: String) -> impl IntoView {
    let text = StoredValue::new(url.clone());
    view! {
        <div class="gst-link">
            <a class="gst-link-t t-mono" href=url.clone() target="_blank" rel="noreferrer">{url.clone()}</a>
            <CopyButton text=Signal::derive(move || text.get_value()) label="Copy link" />
        </div>
    }
}

fn password_ok(p: &str) -> bool {
    p.trim().chars().count() >= PASSWORD_MIN
}

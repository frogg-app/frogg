//! The theme's session status icon (#217): a box masked by `--status-icon-<state>`, filled with
//! `--status-<state>` and moved by `--status-motion-<state>`. All three are theme tokens (presets
//! via `data-status-icons`), so this component never picks a shape or colour itself.

use leptos::prelude::*;

use crate::state::Bucket;

/// The token state name for a bucket: Ready to review reads as "unread".
pub fn state_of(b: Bucket) -> &'static str {
    match b {
        Bucket::Needs => "needs",
        Bucket::Failed => "failed",
        Bucket::Review => "unread",
        Bucket::Working => "working",
        Bucket::Idle => "idle",
    }
}

#[component]
pub fn StatusIcon(#[prop(into)] bucket: Signal<Bucket>) -> impl IntoView {
    view! { <span class="st-ic" data-st=move || state_of(bucket.get()) aria-hidden="true"></span> }
}

//! The `usage` slot (theme::layouts `Slot::Usage`): where a session's usage meters go (context
//! window, session tokens and cost, the provider's rolling limits). Every layout mounts two
//! hosts, one in the session header and one in the composer's bar; `data-usage` on `<html>`
//! (the layout's `usage`) shows one of them. The meters themselves are filled in by the usage
//! visibility work (`feat/usage-visibility`); until then the host is empty.

use leptos::prelude::*;

use crate::state::Session;

/// Where this host sits; CSS shows it only when it matches the layout's `data-usage`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UsageHost {
    Header,
    Composer,
}

#[component]
pub fn UsageSlot(
    #[allow(unused_variables)] session: Memo<Option<Session>>,
    host: UsageHost,
) -> impl IntoView {
    let at = match host {
        UsageHost::Header => "header",
        UsageHost::Composer => "composer",
    };
    view! { <span class="usage-slot" data-slot="usage" data-host=at></span> }
}

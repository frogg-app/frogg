//! The `usage` slot (theme::layouts `Slot::Usage`): where a session's usage meters go (context
//! window, session tokens and cost, the provider's rolling limits). Every layout mounts two
//! hosts, one in the session header and one in the composer's bar; `data-usage` on `<html>`
//! (the layout's `usage`) shows one of them. Each holds a `shell::usage_meter::UsageMeter`, which
//! renders only in the layout's place, so the other host stays empty.

use leptos::prelude::*;

use crate::shell::usage_meter::UsageMeter;
use crate::state::Session;
use crate::theme::layouts::UsagePlace;

/// Where this host sits; CSS shows it only when it matches the layout's `data-usage`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UsageHost {
    Header,
    Composer,
}

#[component]
pub fn UsageSlot(session: Memo<Option<Session>>, host: UsageHost) -> impl IntoView {
    let place = match host {
        UsageHost::Header => UsagePlace::Header,
        UsageHost::Composer => UsagePlace::Composer,
    };
    // Account limits are the owner's, and the meter leads to the Usage tool.
    if crate::state::guest::on_untracked() {
        return None;
    }
    Some(view! {
        <span class="usage-slot" data-slot="usage" data-host=place.as_str()>
            <UsageMeter session=session place=place />
        </span>
    })
}

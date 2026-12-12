//! The Chat ("Lead") drawer: a floating button with unread and busy states, and the page-level
//! orchestrator thread with its action cards. Open state is remembered (`fl.leadOpen`).

use leptos::prelude::*;

use super::thread::Thread;
use crate::components::{Ico, Icon};
use crate::i18n::t;
use crate::state::feedback_loop::{store, LEAD};

#[component]
pub fn Lead() -> impl IntoView {
    let f = store();
    let unread = move || !f.lead_open.get() && f.lead_agent_count() > f.lead_seen.get();
    // Reading while open marks new replies seen.
    Effect::new(move |_| {
        if f.lead_open.get() {
            f.threads.track();
            f.mark_lead_seen();
        }
    });
    view! {
        <button
            class="fl-leadfab"
            class:unread=unread
            class:busy=move || f.lead_busy()
            class:hide-mobile=move || f.lead_open.get()
            type="button"
            aria-label=move || t("fl.open_chat")
            title=move || t("fl.chat_sub")
            on:click=move |_| f.set_lead(!f.lead_open.get_untracked())
        >
            <Icon ico=Ico::MessageSquare size=20.0 />
            <span>{move || t("fl.chat")}</span>
        </button>
        <Show when=move || f.lead_open.get()>
            <section class="fl-ilead" aria-label="Chat">
                <Thread item=LEAD lead=true />
            </section>
        </Show>
    }
}

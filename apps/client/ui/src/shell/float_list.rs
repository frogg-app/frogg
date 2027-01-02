//! The dock layout's list (`nav: dock`): a sidebar floating over the page with the dock's round
//! corners. Once the mouse has been in it, it goes soon after the mouse leaves. A press elsewhere,
//! Escape or a pick closes it too. Where it is the way around the page it `stays`, and the page makes
//! room for it.

use std::time::Duration;

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, PointerEvent};

/// How long the mouse may be away.
const LINGER_MS: u64 = 450;

/// Whether the pointer is on the sidebar, the dock, or something the sidebar opened over the page.
fn within(e: &PointerEvent) -> bool {
    e.target()
        .and_then(|t| t.dyn_into::<Element>().ok())
        .and_then(|t| {
            t.closest(".side.float, .nv-dock, .menu, [aria-modal=true]")
                .ok()
                .flatten()
        })
        .is_some()
}

/// Whether the person is busy in the sidebar: typing in it, or in a menu or dialog it opened.
fn busy(card: &Element) -> bool {
    let doc = document();
    let typing = doc.active_element().is_some_and(|a| {
        card.contains(Some(&a))
            && a.matches("input, textarea, [contenteditable]")
                .unwrap_or(false)
    });
    typing
        || doc
            .query_selector(".menu, [aria-modal=true]")
            .ok()
            .flatten()
            .is_some()
}

/// `empty`: nothing is open in the main pane, so the list is what there is to look at.
#[component]
pub fn FloatList(
    stays: bool,
    #[prop(into)] empty: Signal<bool>,
    children: Children,
) -> impl IntoView {
    let ui = crate::state::get().ui;
    let card = NodeRef::<html::Div>::new();
    // Bumped by every move of the mouse in or out, which drops the wait before it.
    let turn = StoredValue::new(0u32);
    // The way over from the dock is no reason to close.
    let visited = StoredValue::new(false);
    let over = window_event_listener(leptos::ev::pointerover, move |e: PointerEvent| {
        // A finger has no place to rest.
        if stays || e.pointer_type() != "mouse" {
            return;
        }
        let inside = within(&e);
        turn.update_value(|t| *t += 1);
        if inside {
            let here = e.target().and_then(|t| t.dyn_into::<web_sys::Node>().ok());
            if card
                .try_get_untracked()
                .flatten()
                .is_some_and(|c| c.contains(here.as_ref()))
            {
                visited.set_value(true);
            }
            return;
        }
        if !visited.get_value() {
            return;
        }
        let now = turn.get_value();
        set_timeout(
            move || {
                if turn.try_get_value() != Some(now) || empty.try_get_untracked() != Some(false) {
                    return;
                }
                let Some(el) = card.try_get_untracked().flatten() else {
                    return;
                };
                if !busy(&el) {
                    ui.list_open.set(false);
                }
            },
            Duration::from_millis(LINGER_MS),
        );
    });
    // A press elsewhere closes it and still does what it was for.
    let press = window_event_listener(leptos::ev::pointerdown, move |e: PointerEvent| {
        if !stays && !within(&e) {
            ui.list_open.set(false);
        }
    });
    let keys = window_event_listener(leptos::ev::keydown, move |e| {
        if !stays && e.key() == "Escape" && !e.default_prevented() {
            ui.list_open.set(false);
        }
    });
    on_cleanup(move || {
        over.remove();
        press.remove();
        keys.remove();
    });
    view! {
        <div class="side drawer float" node_ref=card>
            {children()}
        </div>
    }
}

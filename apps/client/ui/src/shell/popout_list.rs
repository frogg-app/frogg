//! The dock layout's list (`nav: dock`): a rounded card that rises from the tool's icon and goes
//! soon after the mouse leaves it and the dock. A click elsewhere, Escape or a pick closes it too.

use std::time::Duration;

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, PointerEvent};

/// How long the mouse may be away: enough to cross the gap to the dock.
const LINGER_MS: u64 = 350;
/// Least room between the card and the window's sides.
const EDGE: f64 = 12.0;

/// The card's left edge: centred on the tool at `at`, inside a pane `room` wide.
fn left_for(at: f64, width: f64, room: f64) -> f64 {
    (at - width / 2.0).min(room - width - EDGE).max(EDGE)
}

/// Whether the pointer is on the card, the dock, or something the card opened over the page.
fn within(e: &PointerEvent) -> bool {
    e.target()
        .and_then(|t| t.dyn_into::<Element>().ok())
        .and_then(|t| {
            t.closest(".side.pop, .nv-dock, .menu, [aria-modal=true]")
                .ok()
                .flatten()
        })
        .is_some()
}

/// Whether the person is busy in the card: typing in it, or in a menu or dialog it opened.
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

/// `stay`: nothing is open in the main pane, so the list is what there is to look at.
#[component]
pub fn PopoutList(#[prop(into)] stay: Signal<bool>, children: Children) -> impl IntoView {
    let app = crate::state::get();
    let ui = app.ui;
    let card = NodeRef::<html::Div>::new();
    // Left edge, and the tool's place within the card (the end it grows from).
    let place = RwSignal::new(None::<(f64, f64)>);
    Effect::new(move |_| {
        let tool = ui.tool.get();
        app.viewport.width.track();
        request_animation_frame(move || {
            let Some(el) = card.try_get_untracked().flatten() else {
                return;
            };
            let Some(host) = el.offset_parent() else {
                return;
            };
            let (host, width) = (
                host.get_bounding_client_rect(),
                f64::from(el.offset_width()),
            );
            let icon = document()
                .query_selector(&format!(".nv-dock [data-tool=\"{}\"]", tool.id()))
                .ok()
                .flatten();
            let at = icon.map_or(host.width() / 2.0, |i| {
                let r = i.get_bounding_client_rect();
                r.left() + r.width() / 2.0 - host.left()
            });
            let left = left_for(at, width, host.width());
            let _ = place.try_set(Some((left, at - left)));
        });
    });
    // Bumped by every move of the mouse in or out, which drops the wait before it.
    let turn = StoredValue::new(0u32);
    let over = window_event_listener(leptos::ev::pointerover, move |e: PointerEvent| {
        // A finger has no place to rest.
        if e.pointer_type() != "mouse" {
            return;
        }
        let inside = within(&e);
        turn.update_value(|t| *t += 1);
        if inside {
            return;
        }
        let now = turn.get_value();
        set_timeout(
            move || {
                if turn.try_get_value() != Some(now) || stay.try_get_untracked() != Some(false) {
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
        if !within(&e) {
            ui.list_open.set(false);
        }
    });
    let keys = window_event_listener(leptos::ev::keydown, move |e| {
        if e.key() == "Escape" && !e.default_prevented() {
            ui.list_open.set(false);
        }
    });
    on_cleanup(move || {
        over.remove();
        press.remove();
        keys.remove();
    });
    view! {
        <div
            class="side drawer pop"
            class:placed=move || place.with(Option::is_some)
            node_ref=card
            style=move || {
                let (left, from) = place.get().unwrap_or_default();
                format!("left:{left:.0}px;transform-origin:{from:.0}px 100%")
            }
        >
            {children()}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_card_sits_over_its_tool_inside_the_window() {
        assert_eq!(left_for(500.0, 360.0, 1000.0), 320.0);
        assert_eq!(left_for(40.0, 360.0, 1000.0), EDGE);
        assert_eq!(left_for(980.0, 360.0, 1000.0), 628.0);
        // Narrower than the card: its start stays in view.
        assert_eq!(left_for(100.0, 360.0, 300.0), EDGE);
    }
}

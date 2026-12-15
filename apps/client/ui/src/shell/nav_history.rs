//! Back / forward across pages, sessions and terminals (`state::nav_history`): Alt+Left and
//! Alt+Right, and mouse buttons 4 / 5. Alt+arrows stay with text fields and terminals (word
//! movement there); the mouse buttons work everywhere.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::state::nav_history;

fn in_text(target: Option<web_sys::EventTarget>) -> bool {
    let Some(el) = target.and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok()) else {
        return false;
    };
    matches!(el.tag_name().as_str(), "INPUT" | "TEXTAREA" | "SELECT")
        || el.is_content_editable()
        || el
            .closest(".xterm, [data-terminal]")
            .ok()
            .flatten()
            .is_some()
}

/// MouseEvent.button 3 is back, 4 is forward.
fn mouse_dir(button: i16) -> Option<bool> {
    match button {
        3 => Some(false),
        4 => Some(true),
        _ => None,
    }
}

pub fn install() {
    nav_history::install();
    let keys = window_event_listener(leptos::ev::keydown, move |ev| {
        if !ev.alt_key() || ev.ctrl_key() || ev.meta_key() || ev.shift_key() {
            return;
        }
        let forward = match ev.key().as_str() {
            "ArrowLeft" => false,
            "ArrowRight" => true,
            _ => return,
        };
        if ev.default_prevented() || in_text(ev.target()) {
            return;
        }
        ev.prevent_default();
        nav_history::go(forward);
    });
    // Browsers and webviews act on mouseup (and some on auxclick): swallow both so the page's own
    // history never moves, and step once, on mouseup.
    let down = window_event_listener(leptos::ev::mousedown, move |ev| {
        if mouse_dir(ev.button()).is_some() {
            ev.prevent_default();
        }
    });
    let up = window_event_listener(leptos::ev::mouseup, move |ev| {
        if let Some(forward) = mouse_dir(ev.button()) {
            ev.prevent_default();
            ev.stop_propagation();
            nav_history::go(forward);
        }
    });
    let aux = window_event_listener(leptos::ev::auxclick, move |ev| {
        if mouse_dir(ev.button()).is_some() {
            ev.prevent_default();
        }
    });
    std::mem::forget((keys, down, up, aux));
}

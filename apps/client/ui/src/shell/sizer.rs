//! Drag handles between the shell's panes: the list column, the changes / terminals pane and the
//! conversation. Sizes are kept per layout on this device (`theme::pane_sizes`); a double click
//! goes back to the layout's own.

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, PointerEvent};

use crate::theme::pane_sizes::{self, Pane};

/// Least room the main pane keeps beside and above the others.
const MAIN_W: f64 = 360.0;
const MAIN_H: f64 = 240.0;

/// How a handle moves its pane: along which axis, and how much a pixel of travel adds.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drag {
    upright: bool,
    gain: f64,
}

/// `right`: the layout's list is at the right; `bottom`: its pane is under the conversation;
/// `start`: the conversation's left edge.
fn drag_of(pane: Pane, right: bool, bottom: bool, start: bool) -> Drag {
    let (upright, gain) = match pane {
        Pane::List => (false, if right { -1.0 } else { 1.0 }),
        Pane::Aside if bottom => (true, -1.0),
        Pane::Aside => (false, if right { 1.0 } else { -1.0 }),
        // Centred, so both edges move.
        Pane::Chat => (false, if start { -2.0 } else { 2.0 }),
    };
    Drag { upright, gain }
}

fn size_of(el: &Element, upright: bool) -> f64 {
    let r = el.get_bounding_client_rect();
    if upright {
        r.height()
    } else {
        r.width()
    }
}

/// The pane's size now and the most it may have.
fn measure(handle: &Element, pane: Pane, upright: bool) -> Option<(f64, f64)> {
    let parent = handle.parent_element()?;
    match pane {
        Pane::List => {
            let now = size_of(&handle.previous_element_sibling()?, false);
            let main = parent.query_selector(".main").ok()??;
            Some((now, now + size_of(&main, false) - MAIN_W))
        }
        Pane::Aside => {
            let now = size_of(&handle.next_element_sibling()?, upright);
            let keep = if upright { MAIN_H } else { MAIN_W };
            Some((now, size_of(&parent, upright) - keep))
        }
        Pane::Chat => {
            let now = size_of(&parent.query_selector(".chat-body").ok()??, false);
            Some((now, size_of(&parent, false)))
        }
    }
}

/// Keeps the panes' glides and hover effects out of a drag.
fn mark(on: bool) {
    if let Some(el) = document().document_element() {
        let _ = el.toggle_attribute_with_force("data-sizing", on);
    }
}

#[component]
pub fn Sizer(pane: Pane, #[prop(optional)] start: bool) -> impl IntoView {
    let app = crate::state::get();
    let layout = app.theme.layout;
    let shape = move || {
        use crate::theme::layouts::{AsidePlace, Side};
        let l = layout.get();
        let bottom = l.aside_place == AsidePlace::Bottom;
        drag_of(pane, l.side == Side::Right, bottom, start)
    };
    let shape = Memo::new(move |_| shape());
    // Where the drag began, the pane's size then and the most it may have.
    let from = RwSignal::new(None::<(f64, f64, f64)>);
    let now = RwSignal::new(pane_sizes::shown(layout.get_untracked(), pane));
    let at = move |e: &PointerEvent| {
        f64::from(if shape.get_untracked().upright {
            e.client_y()
        } else {
            e.client_x()
        })
    };
    let resize = move |to: f64, most: f64, keep: bool| {
        let px = pane.clamp(to, most);
        now.set(px);
        pane_sizes::set(layout.get_untracked(), pane, Some(px), keep);
    };
    let target = |e: &web_sys::Event| {
        e.current_target()
            .and_then(|t| t.dyn_into::<Element>().ok())
    };
    let down = move |e: PointerEvent| {
        let Some(el) = target(&e).filter(|_| e.button() == 0) else {
            return;
        };
        let Some((size, most)) = measure(&el, pane, shape.get_untracked().upright) else {
            return;
        };
        e.prevent_default();
        let _ = el.set_pointer_capture(e.pointer_id());
        mark(true);
        from.set(Some((at(&e), size, most)));
    };
    let moved = move |e: PointerEvent| {
        if let Some((x, size, most)) = from.get_untracked() {
            let by = at(&e) - x;
            // A click is not a resize.
            if by != 0.0 {
                resize(size + by * shape.get_untracked().gain, most, false);
            }
        }
    };
    let end = move || {
        if from.get_untracked().is_some() {
            from.set(None);
            mark(false);
            pane_sizes::save();
        }
    };
    on_cleanup(move || {
        if from.try_get_untracked().flatten().is_some() {
            mark(false);
            pane_sizes::save();
        }
    });
    let reset = move || {
        let l = layout.get_untracked();
        pane_sizes::set(l, pane, None, true);
        now.set(pane_sizes::shown(l, pane));
    };
    let key = move |e: web_sys::KeyboardEvent| {
        let d = shape.get_untracked();
        let by = match (e.key().as_str(), d.upright) {
            ("ArrowLeft", false) | ("ArrowUp", true) => -16.0,
            ("ArrowRight", false) | ("ArrowDown", true) => 16.0,
            ("Enter", _) => {
                e.prevent_default();
                return reset();
            }
            _ => return,
        };
        let Some((size, most)) = target(&e).and_then(|el| measure(&el, pane, d.upright)) else {
            return;
        };
        e.prevent_default();
        resize(size + by * d.gain, most, true);
    };
    view! {
        <div
            class="sizer"
            class:upright=move || shape.get().upright
            class:chat-edge=pane == Pane::Chat
            class:start=start
            class:on=move || from.with(Option::is_some)
            role="separator"
            tabindex="0"
            aria-label=pane.label()
            aria-orientation=move || if shape.get().upright { "horizontal" } else { "vertical" }
            aria-valuenow=move || format!("{:.0}", now.get())
            title="Drag to resize, double-click to reset"
            on:pointerdown=down
            on:pointermove=moved
            on:pointerup=move |_| end()
            on:pointercancel=move |_| end()
            on:dblclick=move |_| reset()
            on:keydown=key
        ></div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_follows_the_pointer_whichever_side_its_pane_is() {
        let gain = |p, right, bottom, start| drag_of(p, right, bottom, start).gain;
        assert_eq!(gain(Pane::List, false, false, false), 1.0);
        assert_eq!(gain(Pane::List, true, false, false), -1.0);
        assert_eq!(gain(Pane::Aside, false, false, false), -1.0);
        assert_eq!(gain(Pane::Aside, true, false, false), 1.0);
        assert!(drag_of(Pane::Aside, true, true, false).upright);
        assert_eq!(gain(Pane::Aside, true, true, false), -1.0);
        assert_eq!(gain(Pane::Chat, false, false, true), -2.0);
    }
}

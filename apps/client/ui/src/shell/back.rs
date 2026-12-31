//! System back on phones and Android (the Android back button, a browser's back): the WebView's history
//! drives it. While anything sits above the root, one guard entry is kept on the history stack;
//! a back press pops it, closes the topmost thing (palette, sheet, popover, detail view, a tab
//! other than Sessions) and re-arms the guard. Sheets and popovers portalled into the body aren't
//! in app state, so a MutationObserver on the body arms the guard when one appears. When
//! everything has closed by other means the stale guard is dropped, so at the root the press
//! falls through to the WebView, which on Android leaves the app.

use std::cell::Cell;

use leptos::prelude::*;
use wasm_bindgen::JsValue;

use crate::state::{AppState, Tool};
use crate::views::panels::plugins_hub::{open_sig, show_list};

thread_local! {
    /// Whether our guard entry is on top of the history stack.
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

fn history() -> Option<web_sys::History> {
    web_sys::window().and_then(|w| w.history().ok())
}

fn arm() {
    if GUARDED.with(Cell::get) {
        return;
    }
    if let Some(h) = history() {
        if h.push_state(&JsValue::from_str("frogg-back"), "").is_ok() {
            GUARDED.with(|g| g.set(true));
        }
    }
}

/// Drops a guard nothing needs any more, so the next back press isn't swallowed.
fn disarm() {
    if !GUARDED.with(Cell::get) {
        return;
    }
    GUARDED.with(|g| g.set(false));
    if let Some(h) = history() {
        let _ = h.back();
    }
}

/// Arms or drops the guard to match what is open.
fn sync(app: AppState) {
    if !active(app) {
        return;
    }
    if can_back(app) || overlay_open() {
        arm();
    } else {
        disarm();
    }
}

/// A sheet or popover portalled into the body (they close on Escape).
fn overlay_open() -> bool {
    super::modal_stack::modal_open()
        || web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.query_selector(".layer, .floating-catch").ok().flatten())
            .is_some()
}

fn send_escape() {
    let init = web_sys::KeyboardEventInit::new();
    init.set_key("Escape");
    init.set_bubbles(true);
    if let (Some(w), Ok(ev)) = (
        web_sys::window(),
        web_sys::KeyboardEvent::new_with_keyboard_event_init_dict("keydown", &init),
    ) {
        let _ = w.dispatch_event(&ev);
    }
}

/// Back handling runs on phone layouts and anywhere on Android (tablets, foldables, landscape),
/// where the hardware back button exists. A desktop browser's back button is left alone.
fn active(app: AppState) -> bool {
    app.viewport.phone() || crate::native::platform() == crate::native::Platform::Android
}

/// Whether a back press has something to close (reactive, overlays aside).
fn can_back(app: AppState) -> bool {
    let ui = app.ui;
    ui.palette_open.get()
        || ui.new_session_open.get()
        || ui.host_sheet_open.get()
        || super::modal_stack::depth() > 0
        // A sandbox is always in a chat: there is no list to go back to.
        || (!crate::state::guest::on()
            && (if app.viewport.phone() {
            super::layout::has_phone_detail(app)
        } else {
            ui.selected.get().is_some()
        }
        || ui.tool.get() != Tool::Sessions))
}

/// Closes the topmost thing; false at the root.
fn go_back(app: AppState) -> bool {
    let ui = app.ui;
    // The newest sheet or popover first, as one Escape would.
    if super::modal_stack::close_top() {
        return true;
    }
    if ui.palette_open.get_untracked() {
        ui.palette_open.set(false);
        return true;
    }
    if ui.new_session_open.get_untracked() {
        ui.set_new_session(false, None);
        return true;
    }
    if ui.host_sheet_open.get_untracked() {
        ui.host_sheet_open.set(false);
        return true;
    }
    if overlay_open() {
        send_escape();
        return true;
    }
    if crate::state::guest::on_untracked() {
        return false;
    }
    if ui.tool.get_untracked() == Tool::Projects && ui.project_view.get_untracked().is_some() {
        ui.project_view.set(None);
        return true;
    }
    // A plugin's page, unless one of its sessions is open over it.
    if ui.tool.get_untracked() == Tool::Plugins
        && untrack(|| ui.in_plugin()).is_none()
        && open_sig().with_untracked(Option::is_some)
    {
        show_list();
        return true;
    }
    if !app.viewport.phone() {
        // Wide layouts: back leaves the tool, then closes the open session.
        if untrack(|| ui.in_plugin()).is_some() {
            ui.set_tool(Tool::Plugins);
            return true;
        }
        if ui.tool.get_untracked() != Tool::Sessions {
            ui.set_tool(Tool::Sessions);
            return true;
        }
        if ui.selected.get_untracked().is_some() {
            ui.select(None);
            return true;
        }
        return false;
    }
    if untrack(|| super::layout::has_phone_detail(app)) {
        // Same order as the phone detail's own back buttons (layout::main_detail).
        let tool = ui.tool.get_untracked();
        match tool {
            Tool::Scm if ui.diff_path.get_untracked().is_some() => ui.open_diff(None),
            Tool::Terminals if ui.terminal_id.get_untracked().is_some() => ui.open_terminal(None),
            _ if untrack(|| ui.sessions_terminal()).is_some() => ui.open_session_terminal(None),
            Tool::Prs if ui.open_run.get_untracked().is_some() => ui.open_run.set(None),
            Tool::Files if ui.file_path.get_untracked().is_some() => {
                crate::state::nav_history::close_file(None)
            }
            Tool::Settings if ui.settings_page.get_untracked().is_some() => ui.open_settings(None),
            Tool::Inbox if ui.inbox_id.get_untracked().is_some() => ui.open_inbox(None),
            _ => ui.close_chat(),
        }
        return true;
    }
    if ui.tool.get_untracked() != Tool::Sessions {
        ui.set_tool(Tool::Sessions);
        return true;
    }
    false
}

/// Wires back handling for the life of the app; active on phone layouts only.
pub fn install() {
    let app = crate::state::get();
    Effect::new(move |_| {
        // Tracks the viewport and app-state overlays; the DOM check below is untracked.
        let _ = active(app) && can_back(app);
        untrack(|| sync(app));
    });
    observe_overlays(app);
    let handle = window_event_listener(leptos::ev::popstate, move |_| {
        if !GUARDED.with(Cell::get) {
            return;
        }
        GUARDED.with(|g| g.set(false));
        if !active(app) {
            return;
        }
        if go_back(app) && untrack(|| can_back(app)) {
            arm();
        }
    });
    std::mem::forget(handle);
}

/// Watches the body's children for sheets and popovers mounting or unmounting.
fn observe_overlays(app: AppState) {
    use wasm_bindgen::{closure::Closure, JsCast};
    let Some(body) = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.body())
    else {
        return;
    };
    let cb = Closure::<dyn FnMut()>::new(move || untrack(|| sync(app)));
    let Ok(observer) = web_sys::MutationObserver::new(cb.as_ref().unchecked_ref()) else {
        return;
    };
    let init = web_sys::MutationObserverInit::new();
    init.set_child_list(true);
    if observer.observe_with_options(&body, &init).is_ok() {
        cb.forget();
        std::mem::forget(observer);
    }
}

/// A touch this close to the left edge always may swipe back, even over a horizontal scroller.
const EDGE: f64 = 28.0;
/// Movement under this (px) decides nothing yet.
const DEAD: f64 = 10.0;

/// Whether a touch at `px` may become a swipe back: always in the edge strip; elsewhere only
/// off horizontal scrollers and with no text selected.
pub fn may_start(px: f64, scrollable: bool, selecting: bool) -> bool {
    px <= EDGE || (!scrollable && !selecting)
}

/// Once past the dead zone: Some(true) for a mostly-horizontal right swipe, Some(false) for
/// anything else (vertical scroll, a left swipe), None while still undecided.
pub fn classify(dx: f64, dy: f64) -> Option<bool> {
    if dx.hypot(dy) < DEAD {
        return None;
    }
    Some(dx > 0.0 && dx > dy.abs() * 2.0)
}

/// Whether `target` or an ancestor scrolls sideways (code blocks, diffs, tables).
fn in_h_scroller(target: Option<web_sys::EventTarget>) -> bool {
    use wasm_bindgen::JsCast;
    let mut el = target.and_then(|t| t.dyn_into::<web_sys::Element>().ok());
    while let Some(e) = el {
        if e.scroll_width() > e.client_width() + 1 {
            let ox = web_sys::window()
                .and_then(|w| w.get_computed_style(&e).ok().flatten())
                .and_then(|s| s.get_property_value("overflow-x").ok())
                .unwrap_or_default();
            if ox != "hidden" && ox != "clip" && ox != "visible" {
                return true;
            }
        }
        if e.class_list().contains("swipe-back") {
            break;
        }
        el = e.parent_element();
    }
    false
}

/// Whether the touch is on something dragged by hand (`data-own-drag`): that drag is all it does.
fn on_draggable(target: Option<web_sys::EventTarget>) -> bool {
    use wasm_bindgen::JsCast;
    target
        .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
        .is_some_and(|e| e.closest("[data-own-drag]").ok().flatten().is_some())
}

fn selecting() -> bool {
    web_sys::window()
        .and_then(|w| w.get_selection().ok().flatten())
        .is_some_and(|s| !s.is_collapsed())
}
/// Past this share of the width, or a fast flick (px/ms), lets go into back.
const COMMIT: f64 = 0.33;
const FLICK: f64 = 0.5;

/// Whether a release at `dx` after `ms` pops (ui-next `SwipeBack`).
pub fn swipe_commits(dx: f64, ms: f64, width: f64) -> bool {
    dx > width * COMMIT || (ms > 0.0 && dx / ms > FLICK)
}

/// Phone: a pushed view follows a right swipe (from the edge, or anywhere off horizontal
/// scrollers and selections) and pops on release, like iOS back.
/// Release runs the same step as Android back.
#[component]
pub fn SwipeBack(
    children: Children,
    /// Set while a swipe is under way, so the screen underneath can show through.
    #[prop(optional)]
    peek: Option<RwSignal<bool>>,
) -> impl IntoView {
    let set_peek = move |v: bool| {
        if let Some(p) = peek {
            let _ = p.try_set(v);
        }
    };
    let app = crate::state::get();
    // (start x, start y, start time) of an edge touch; `x` the live offset; `on` once it is a
    // horizontal swipe; `settling` while it animates out or back.
    let start = StoredValue::new(None::<(f64, f64, f64)>);
    let on = StoredValue::new(false);
    let x = RwSignal::new(0.0f64);
    let settling = RwSignal::new(false);
    let width = || {
        web_sys::window()
            .and_then(|w| w.inner_width().ok())
            .and_then(|v| v.as_f64())
            .unwrap_or(400.0)
    };
    let now = || js_sys::Date::now();
    let reduce = move || {
        web_sys::window()
            .and_then(|w| {
                w.match_media("(prefers-reduced-motion: reduce)")
                    .ok()
                    .flatten()
            })
            .is_some_and(|m| m.matches())
    };
    let touch_start = move |ev: web_sys::TouchEvent| {
        let Some(t) = ev.touches().get(0) else { return };
        let px = t.client_x() as f64;
        on.set_value(false);
        let ok = !settling.get_untracked()
            && !on_draggable(ev.target())
            && (px <= EDGE || may_start(px, in_h_scroller(ev.target()), selecting()));
        start.set_value(ok.then(|| (px, t.client_y() as f64, now())));
    };
    let touch_move = move |ev: web_sys::TouchEvent| {
        let Some((sx, sy, _)) = start.get_value() else {
            return;
        };
        let Some(t) = ev.touches().get(0) else { return };
        let (dx, dy) = (t.client_x() as f64 - sx, t.client_y() as f64 - sy);
        if !on.get_value() {
            match classify(dx, dy) {
                Some(true) => {
                    on.set_value(true);
                    set_peek(true);
                }
                Some(false) => {
                    start.set_value(None);
                    return;
                }
                None => return,
            }
        }
        ev.prevent_default();
        x.set(dx.max(0.0));
    };
    let touch_end = move |_| {
        let Some((sx, _, t0)) = start.get_value() else {
            return;
        };
        start.set_value(None);
        if !on.get_value() {
            return;
        }
        on.set_value(false);
        let dx = x.get_untracked();
        let _ = sx;
        let w = width();
        let ms = if reduce() { 0 } else { 180 };
        settling.set(true);
        if swipe_commits(dx, now() - t0, w) {
            x.set(w);
            set_timeout(
                move || {
                    go_back(app);
                    let _ = x.try_set(0.0);
                    let _ = settling.try_set(false);
                    set_peek(false);
                },
                std::time::Duration::from_millis(ms),
            );
        } else {
            x.set(0.0);
            set_timeout(
                move || {
                    let _ = settling.try_set(false);
                    set_peek(false);
                },
                std::time::Duration::from_millis(ms),
            );
        }
    };
    let slide = move || {
        let v = x.get();
        let anim = if settling.get() {
            ""
        } else {
            "transition:none;"
        };
        format!("{anim}transform:translateX({v}px)")
    };
    let shade = move || {
        let w = width().max(1.0);
        format!(
            "opacity:{}",
            if x.get() > 0.0 {
                0.4 * (1.0 - x.get() / w)
            } else {
                0.0
            }
        )
    };
    view! {
        <div
            class=move || {
                if x.get() > 0.0 || settling.get() {
                    "fill swipe-back dragging"
                } else {
                    "fill swipe-back"
                }
            }
            on:touchstart=touch_start
            on:touchmove=touch_move
            on:touchend=touch_end
            on:touchcancel=touch_end
        >
            <div class="swipe-shade" style=shade></div>
            <div class="swipe-slide" style=slide>{children()}</div>
        </div>
    }
}

#[cfg(test)]
mod swipe_tests {
    use super::*;

    #[test]
    fn commits_past_a_third_or_on_a_flick() {
        assert!(swipe_commits(140.0, 1000.0, 400.0));
        assert!(!swipe_commits(100.0, 1000.0, 400.0));
        assert!(swipe_commits(100.0, 100.0, 400.0));
    }

    #[test]
    fn starts_anywhere_but_scrollers_and_selections() {
        assert!(may_start(10.0, true, true));
        assert!(may_start(200.0, false, false));
        assert!(!may_start(200.0, true, false));
        assert!(!may_start(200.0, false, true));
    }

    #[test]
    fn only_mostly_horizontal_right_swipes() {
        assert_eq!(classify(5.0, 2.0), None);
        assert_eq!(classify(20.0, 4.0), Some(true));
        assert_eq!(classify(20.0, 15.0), Some(false));
        assert_eq!(classify(2.0, 20.0), Some(false));
        assert_eq!(classify(-20.0, 0.0), Some(false));
    }
}

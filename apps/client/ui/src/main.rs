#![recursion_limit = "512"]
//! Frogg client UI (docs/plans/rust-client.md). Mount only; the root lives in `app.rs`.

mod app;
// Primitives, stores and theme are the API wave 2 builds on; not all of it has a caller yet.
#[allow(dead_code, unused_imports)]
mod components;
mod i18n;
mod native;
mod plugins;
mod shell;
#[allow(dead_code, unused_imports)]
mod state;
#[allow(dead_code, unused_imports)]
mod theme;
mod views;

fn main() {
    shell::crash::install();
    block_native_context_menu();
    leptos::mount::mount_to_body(app::App);
}

/// The webview's own menu (Look Up, Translate, Services…) never shows: our components open their
/// own menus. Editable fields and real text selections keep it, so Copy/Paste still work there.
fn block_native_context_menu() {
    use wasm_bindgen::{closure::Closure, JsCast};
    let Some(win) = web_sys::window() else { return };
    let cb = Closure::<dyn Fn(web_sys::MouseEvent)>::new(move |ev: web_sys::MouseEvent| {
        let editable = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|el| {
                el.closest("input, textarea, [contenteditable]:not([contenteditable=\"false\"])")
                    .ok()
                    .flatten()
            })
            .is_some();
        let selected = web_sys::window()
            .and_then(|w| w.get_selection().ok().flatten())
            .is_some_and(|s| !s.is_collapsed());
        if !editable && !selected {
            ev.prevent_default();
        }
    });
    let _ = win.add_event_listener_with_callback("contextmenu", cb.as_ref().unchecked_ref());
    cb.forget();
}

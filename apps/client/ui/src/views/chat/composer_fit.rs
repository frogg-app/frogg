//! Keeps the composer's control bar on one line without truncating a label. `data-fold` on the
//! bar says how much has given way: 0 nothing, 1 the usage meters fold to lettered rings, 2 the
//! chips fold to icons as well, 3 those drop their chevrons and sit closer, 4 the expand
//! button goes and the bar may wrap (styles/usage.css). It is measured, not a breakpoint, because
//! model, mode and account names vary in length.

use leptos::html::Div;
use leptos::prelude::*;
use wasm_bindgen::{closure::Closure, JsCast};

const FOLDS: [&str; 5] = ["0", "1", "2", "3", "4"];

/// The bar's laid-out items; `.cc-k` wrappers are `display: contents` and have no box.
const ITEMS: &str = ":scope > :not(.cc-k), .cc-k > *";

/// Whether every item is inside the bar and, the phone's separate picker row aside, on one row.
fn fits(bar: &web_sys::Element) -> bool {
    let right = bar.get_bounding_client_rect().right() + 0.5;
    let Ok(items) = bar.query_selector_all(ITEMS) else {
        return true;
    };
    let mut row: Option<f64> = None;
    for i in 0..items.length() {
        let Some(el) = items
            .item(i)
            .and_then(|n| n.dyn_into::<web_sys::Element>().ok())
        else {
            continue;
        };
        let r = el.get_bounding_client_rect();
        if r.width() == 0.0 || r.height() == 0.0 {
            continue;
        }
        if r.right() > right {
            return false;
        }
        if el.closest(".composer-ctl").ok().flatten().is_some() {
            continue;
        }
        let mid = r.top() + r.height() / 2.0;
        if (mid - *row.get_or_insert(mid)).abs() > 6.0 {
            return false;
        }
    }
    true
}

fn fit(bar: &web_sys::Element) {
    for fold in FOLDS {
        let _ = bar.set_attribute("data-fold", fold);
        if fits(bar) {
            return;
        }
    }
}

type Observers = (
    web_sys::ResizeObserver,
    web_sys::MutationObserver,
    Closure<dyn FnMut()>,
);

/// Refits `bar` whenever its width or its contents change. Both observers report before paint,
/// so the steps `fit` tries are never seen.
pub fn use_composer_fit(bar: NodeRef<Div>) {
    let observers = StoredValue::new_local(None::<Observers>);
    let stop = move || {
        if let Some((ro, mo, _cb)) = observers.try_update_value(Option::take).flatten() {
            ro.disconnect();
            mo.disconnect();
        }
    };
    Effect::new(move |_| {
        stop();
        let Some(el) = bar.get() else { return };
        let target = el.clone();
        let cb = Closure::<dyn FnMut()>::new(move || fit(&target));
        let f = cb.as_ref().unchecked_ref();
        let (Ok(ro), Ok(mo)) = (
            web_sys::ResizeObserver::new(f),
            web_sys::MutationObserver::new(f),
        ) else {
            return;
        };
        ro.observe(&el);
        // Fonts, themes and the text size change these without touching the bar's own size.
        for sel in [".composer-ctl", ".usage-slot"] {
            if let Ok(Some(part)) = el.query_selector(sel) {
                ro.observe(&part);
            }
        }
        // Not attributes: `fit` writes one.
        let init = web_sys::MutationObserverInit::new();
        init.set_child_list(true);
        init.set_character_data(true);
        init.set_subtree(true);
        let _ = mo.observe_with_options(&el, &init);
        observers.set_value(Some((ro, mo, cb)));
    });
    on_cleanup(stop);
}

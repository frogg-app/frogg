//! The theme tokens a plugin's view gets (docs/plans/plugin-pages.md, section C): the colour,
//! shape, type, spacing and motion tokens documented in `styles/THEMING.md`, as the browser
//! computes them on `<html>`, so a theme's values, plugin themes and the user's font, density and
//! motion preferences are all in them.

use std::cell::{Cell, RefCell};

use leptos::prelude::document;
use serde_json::{json, Map, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

/// Token names without the `--`. Renaming or dropping one breaks plugins.
pub const VIEW_TOKENS: &[&str] = &[
    // Colour
    "bg",
    "bg2",
    "panel",
    "raise",
    "text",
    "muted",
    "faint",
    "cyan",
    "cyan2",
    "deep",
    "mint",
    "amber",
    "coral",
    "violet",
    "on-accent",
    "on-warn",
    "add-text",
    "del-text",
    "ink",
    "shadow",
    "line",
    "line2",
    "wash",
    "wash2",
    "wash3",
    "scrim",
    "coral-wash",
    "cyan-wash",
    "cyan-wash2",
    "cyan-wash3",
    "cyan-dim",
    "mint-dim",
    // Shape and depth
    "cut-k",
    "r-card",
    "r-menu",
    "r-button",
    "r-field",
    "r-chip",
    "r-row",
    "r-cut",
    "r-sm",
    "r-md",
    "bw",
    "elev-1",
    "elev-2",
    "elev-3",
    "elev-drop-1",
    "elev-drop-2",
    "elev-drop-3",
    "glow",
    "accent-fill",
    "accent-bar",
    "accent-soft",
    "banner-wash",
    // Type
    "font-body",
    "font-display",
    "font-mono",
    "font-label",
    "fw-display",
    "fw-strong",
    "text-scale",
    "label-transform",
    "label-tracking",
    "label-size",
    "label-weight",
    // Spacing
    "sp-1",
    "sp-2",
    "sp-3",
    "sp-4",
    "sp-5",
    "sp-6",
    "row-h",
    // Motion
    "motion",
    "ease",
    "ease-out",
    "ease-std",
    "ease-enter",
    "ease-exit",
    "dur-short",
    "dur-medium",
    "dur-long",
    "dur-enter",
    "dur-exit",
    "dur-sheet-in",
    "dur-glide",
    "dur-flash",
    "dur-ripple",
];

/// `dark` or `light`, as applied.
pub fn applied_scheme() -> &'static str {
    let light = document()
        .document_element()
        .and_then(|e| e.get_attribute("data-scheme"))
        .is_some_and(|s| s == "light");
    if light {
        "light"
    } else {
        "dark"
    }
}

/// `{ scheme, tokens }` as applied right now. Computed values have every `var()` replaced; tokens
/// the theme leaves unset are left out.
pub fn snapshot() -> Value {
    let mut tokens = Map::new();
    let style = document()
        .document_element()
        .and_then(|root| web_sys::window()?.get_computed_style(&root).ok().flatten());
    if let Some(style) = style {
        for name in VIEW_TOKENS {
            let v = style
                .get_property_value(&format!("--{name}"))
                .unwrap_or_default();
            if !v.trim().is_empty() {
                tokens.insert((*name).to_owned(), json!(v.trim()));
            }
        }
    }
    json!({ "scheme": applied_scheme(), "tokens": tokens })
}

type OnChange = Box<dyn Fn()>;

thread_local! {
    static WATCHER: RefCell<Option<(web_sys::MutationObserver, Closure<dyn FnMut()>)>> = const { RefCell::new(None) };
    static STARTED: Cell<bool> = const { Cell::new(false) };
}

/// Calls `f` after anything that restyles the app: a theme, layout or preference writes `<html>`'s
/// attributes, and [`super::apply`] re-adds the theme's stylesheet to `<head>`. Once per page.
pub fn watch(f: OnChange) {
    if STARTED.with(|s| s.replace(true)) {
        return;
    }
    let cb = Closure::<dyn FnMut()>::new(f);
    let Ok(observer) = web_sys::MutationObserver::new(cb.as_ref().unchecked_ref()) else {
        return;
    };
    let doc = document();
    if let Some(root) = doc.document_element() {
        let init = web_sys::MutationObserverInit::new();
        init.set_attributes(true);
        let _ = observer.observe_with_options(&root, &init);
    }
    if let Some(head) = doc.head() {
        let init = web_sys::MutationObserverInit::new();
        init.set_child_list(true);
        let _ = observer.observe_with_options(&head, &init);
    }
    WATCHER.with(|w| *w.borrow_mut() = Some((observer, cb)));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every token a view gets is a documented name, so a plugin author can look it up.
    #[test]
    fn view_tokens_are_documented() {
        let doc = include_str!("../../styles/THEMING.md");
        for name in VIEW_TOKENS {
            let camel: String = name
                .split('-')
                .enumerate()
                .map(|(i, part)| match part.chars().next() {
                    Some(c) if i > 0 => c.to_uppercase().to_string() + &part[1..],
                    _ => part.to_owned(),
                })
                .collect();
            let family = name.trim_end_matches(|c: char| c.is_ascii_digit());
            assert!(
                [*name, camel.as_str()]
                    .iter()
                    .any(|n| doc.contains(&format!("`{n}`")) || doc.contains(&format!("`--{n}`")))
                    || doc.contains(&format!("`{family}1..3`"))
                    || doc.contains(&format!("`--{family}1`")),
                "{name} is not in THEMING.md"
            );
        }
        let unique: std::collections::HashSet<_> = VIEW_TOKENS.iter().collect();
        assert_eq!(unique.len(), VIEW_TOKENS.len());
    }

    /// Every palette key of the built-in themes reaches views.
    #[test]
    fn view_tokens_cover_the_palette() {
        for def in super::super::THEMES {
            let r = super::super::resolve(&super::super::ThemeChoice {
                id: def.id.to_owned(),
                ..Default::default()
            });
            for (k, _) in &r.color {
                let k = super::super::themes::kebab(k);
                assert!(VIEW_TOKENS.contains(&k.as_str()), "{}: {k}", def.id);
            }
        }
    }
}

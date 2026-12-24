//! Look-and-feel prefs from Settings → Appearance applied to the document: density, motion,
//! fonts, text sizes, syntax colours and language. Stored in the device prefs (`density`,
//! `motion`, `fontBody`, `fontMono`, `textSize`, `codeSize`, `syntaxTheme`, `language`); CSS
//! reads `data-density` / `data-motion` on `<html>` (styles/flows.css), the font custom
//! properties, `--text-scale` and `--code-scale`.

use leptos::prelude::*;
use serde_json::Value;
use wasm_bindgen::JsCast;

pub const DENSITY: &[(&str, &str)] = &[
    ("", "Theme default"),
    ("compact", "Compact"),
    ("comfortable", "Comfortable"),
    ("airy", "Airy"),
];
pub const FONT_BODY: &[(&str, &str)] = &[
    ("inter", "Inter"),
    ("grotesk", "Space Grotesk"),
    ("system", "System"),
];
pub const FONT_MONO: &[(&str, &str)] =
    &[("jetbrains", "JetBrains Mono"), ("system", "System mono")];
/// Text size steps as percent of the theme's size.
pub const SIZES: &[(&str, &str)] = &[
    ("90", "90%"),
    ("100", "100%"),
    ("110", "110%"),
    ("125", "125%"),
];
/// Interface languages offered; each has a strings file in `i18n/locales`. The choice also sets
/// the document language.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("de", "Deutsch"),
    ("es", "Español"),
    ("fr", "Français"),
    ("it", "Italiano"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("pt-BR", "Português (Brasil)"),
    ("zh-CN", "简体中文"),
];

fn text(prefs: super::Prefs, key: &str, default: &str) -> String {
    prefs
        .all
        .with(|m| m.get(key).and_then(Value::as_str).map(str::to_owned))
        .unwrap_or_else(|| default.to_owned())
}

/// The stored density pref; empty follows the theme.
pub fn density(prefs: super::Prefs) -> String {
    text(prefs, "density", "")
}

/// The density in effect: the user's pref when it names one, else the theme's.
pub fn effective_density(pref: &str, theme: crate::theme::look::Density) -> &'static str {
    crate::theme::look::Density::parse(pref)
        .unwrap_or(theme)
        .as_str()
}

/// Motion on unless turned off here (the OS reduced-motion setting still applies in CSS).
pub fn motion(prefs: super::Prefs) -> bool {
    prefs
        .all
        .with(|m| m.get("motion").and_then(Value::as_bool))
        .unwrap_or(true)
}

/// Where a script asks for motion: `?motion=on` in the address, or `on` stored under this key.
const SCRIPT_MOTION: &str = "frogg.motion";

/// For a page driven by a script (Playwright, WebDriver), whether it moves; `None` for a
/// person's. Agents run this UI that way on machines without a GPU, where the CPU draws every
/// animated frame, so it stands still there unless the script asks for motion.
fn scripted_motion() -> Option<bool> {
    let w = web_sys::window()?;
    let driven = js_sys::Reflect::get(&w.navigator(), &"webdriver".into()).ok()?;
    if driven.as_bool() != Some(true) {
        return None;
    }
    let query = w
        .location()
        .search()
        .ok()
        .and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok())
        .and_then(|q| q.get("motion"));
    let asked = query.or_else(|| w.local_storage().ok()??.get_item(SCRIPT_MOTION).ok()?);
    Some(asked.as_deref() == Some("on"))
}

/// Whether anything moves here: the user's setting, except on a script's page.
pub fn animate(prefs: super::Prefs) -> bool {
    thread_local! {
        static SCRIPTED: Option<bool> = scripted_motion();
    }
    let wanted = motion(prefs);
    SCRIPTED.with(|s| s.unwrap_or(wanted))
}

/// Marks `<html data-hidden>` while the page is hidden; CSS holds every animation meanwhile.
fn track_hidden() {
    let mark = || {
        let d = document();
        if let Some(el) = d.document_element() {
            let _ = el.toggle_attribute_with_force("data-hidden", d.hidden());
        }
    };
    mark();
    // For the app's life.
    std::mem::forget(window_event_listener(
        leptos::ev::visibilitychange,
        move |_| mark(),
    ));
}

pub fn font_body(prefs: super::Prefs) -> String {
    text(prefs, "fontBody", "inter")
}

pub fn font_mono(prefs: super::Prefs) -> String {
    text(prefs, "fontMono", "jetbrains")
}

pub fn text_size(prefs: super::Prefs) -> String {
    text(prefs, "textSize", "100")
}

pub fn code_size(prefs: super::Prefs) -> String {
    text(prefs, "codeSize", "100")
}

/// Theme id whose syntax colours to use; empty follows the theme.
pub fn syntax_theme(prefs: super::Prefs) -> String {
    text(prefs, "syntaxTheme", "")
}

pub fn language(prefs: super::Prefs) -> String {
    text(prefs, "language", "en")
}

/// A size step as a scale factor; unknown or out-of-range values fall back to 1.
pub fn scale(step: &str) -> f64 {
    match step.parse::<f64>() {
        Ok(p) if (50.0..=200.0).contains(&p) => p / 100.0,
        _ => 1.0,
    }
}

/// A stored language code, or English when it isn't one offered.
pub fn known_language(code: &str) -> &'static str {
    LANGUAGES
        .iter()
        .find(|(c, _)| *c == code)
        .map(|(c, _)| *c)
        .unwrap_or("en")
}

fn body_stack(id: &str) -> Option<&'static str> {
    match id {
        "system" => Some("system-ui, -apple-system, \"Segoe UI\", Roboto, sans-serif"),
        "grotesk" => Some("\"Space Grotesk\", system-ui, sans-serif"),
        _ => None,
    }
}

pub fn init() {
    track_hidden();
    let app = super::get();
    let prefs = app.prefs;
    let theme = app.theme;
    let viewport = app.viewport;
    // The active layout moves the breakpoints.
    Effect::new(move |_| {
        let bp = theme.layout.get().breakpoints;
        if viewport.bp.get_untracked() != bp {
            viewport.bp.set(bp);
        }
    });
    Effect::new(move |_| {
        let theme_density = crate::theme::themes::find_theme(&theme.choice.with(|c| c.id.clone()))
            .look
            .density;
        let density = effective_density(&density(prefs), theme_density);
        let motion = animate(prefs);
        let body = font_body(prefs);
        let mono = font_mono(prefs);
        let text = scale(&text_size(prefs));
        let code = scale(&code_size(prefs));
        let lang = known_language(&language(prefs));
        let Some(el) = document()
            .document_element()
            .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
        else {
            return;
        };
        let _ = el.set_attribute("data-density", density);
        let _ = el.set_attribute("data-motion", if motion { "on" } else { "off" });
        let _ = el.set_attribute("lang", lang);
        let style = el.style();
        match body_stack(&body) {
            Some(stack) => {
                let _ = style.set_property("--font-body", stack);
            }
            None => {
                let _ = style.remove_property("--font-body");
            }
        }
        if mono == "system" {
            let _ = style.set_property(
                "--font-mono",
                "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
            );
        } else {
            let _ = style.remove_property("--font-mono");
        }
        // 100% leaves the theme's own scale in place.
        if text == 1.0 {
            let _ = style.remove_property("--text-scale");
        } else {
            let _ = style.set_property("--text-scale", &text.to_string());
        }
        let _ = style.set_property("--code-scale", &code.to_string());
    });
    // Syntax colours re-apply with the theme so a theme switch keeps the override.
    Effect::new(move |_| {
        let from = syntax_theme(prefs);
        let choice = theme.choice.get();
        crate::theme::set_syntax_theme(&from, &choice);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_steps() {
        assert_eq!(scale("100"), 1.0);
        assert_eq!(scale("125"), 1.25);
        assert_eq!(scale("90"), 0.9);
        assert_eq!(scale("junk"), 1.0);
        assert_eq!(scale("900"), 1.0);
        for (s, _) in SIZES {
            assert!(scale(s) > 0.0);
        }
    }

    #[test]
    fn density_pref_wins_over_theme() {
        use crate::theme::look::Density;
        assert_eq!(effective_density("", Density::Airy), "airy");
        assert_eq!(effective_density("compact", Density::Airy), "compact");
        assert_eq!(
            effective_density("junk", Density::Comfortable),
            "comfortable"
        );
    }

    #[test]
    fn languages_fall_back_to_english() {
        assert_eq!(known_language("ja"), "ja");
        assert_eq!(known_language("xx"), "en");
        assert_eq!(known_language(""), "en");
    }
}

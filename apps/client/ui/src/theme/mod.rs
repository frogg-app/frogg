//! Theme: palettes as CSS custom properties on `:root`, shape/type/depth tokens and theme CSS as
//! an injected stylesheet, the stored choice, layout breakpoints. Base tokens, motion keyframes
//! and fonts live in `styles/theme.css`; the contract is `styles/THEMING.md`.

pub mod checks;
pub mod layout;
pub mod layouts;
pub mod look;
pub mod pane_sizes;
pub mod themes;
pub mod tokens;

use leptos::prelude::*;
use wasm_bindgen::JsCast;

pub use layouts::LayoutSpec;
pub use themes::{alpha, resolve, ThemeChoice, ThemeDef, ThemeSpec, THEMES};

use crate::state::storage;

const KEY: &str = "frogg.next.theme";
const SHELL_KEY: &str = "frogg.next.chrome";
/// The layout chosen per theme: `{ themeId: layoutId }`.
const LAYOUT_KEY: &str = "frogg.next.layout";
const OLD_LAYOUT_KEY: &str = "frogg.next.layouts";
/// Colour overrides of the themes not active now: `{ themeId: { key: "#rrggbb" } }`.
const OVERRIDES_KEY: &str = "frogg.next.themeOverrides";
/// Themes the user imported: a list of `ThemeSpec`.
const USER_THEMES_KEY: &str = "frogg.next.userThemes";
/// Layouts the user made or imported: a list of `LayoutSpec`.
const USER_LAYOUTS_KEY: &str = "frogg.next.userLayouts";

/// Glide: sliding selection indicators (tabs, segments), ms on the `--ease` curve.
pub const GLIDE_MS: u32 = 200;
/// Overlay motion durations (menus, popovers, palette, sheets).
pub const OVERLAY_IN_MS: u32 = 160;
/// Covers the longest overlay exit any theme runs (Material: 150ms).
pub const OVERLAY_OUT_MS: u32 = 150;
/// Toast timings (tokens.ts `toastMs`).
pub const TOAST_IN_MS: u32 = 200;
pub const TOAST_OUT_MS: u32 = 150;
pub const TOAST_LIFE_MS: u32 = 4200;

thread_local! {
    /// The themes plugins contribute now, kept so the user's own can be registered beside them.
    static PLUGIN_THEMES: std::cell::RefCell<Vec<(String, ThemeSpec)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The layouts they contribute.
    static PLUGIN_LAYOUTS: std::cell::RefCell<Vec<(String, LayoutSpec)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Layouts the user made or imported, oldest first.
pub fn user_layouts() -> Vec<LayoutSpec> {
    storage::get_json(USER_LAYOUTS_KEY).unwrap_or_default()
}

/// `id` as a user's own theme or layout is registered.
pub fn user_id(id: &str) -> String {
    format!("{}.{id}", themes::USER_OWNER)
}

/// Themes the user imported, oldest first.
pub fn user_themes() -> Vec<ThemeSpec> {
    storage::get_json(USER_THEMES_KEY).unwrap_or_default()
}

/// Registers the plugins' themes and layouts and the user's, and drops every other registered one.
fn register_all() {
    // Layouts first: themes name them.
    let mut arranged = PLUGIN_LAYOUTS.with(|p| p.borrow().clone());
    arranged.retain(|(owner, _)| owner != themes::USER_OWNER);
    arranged.extend(
        user_layouts()
            .into_iter()
            .map(|spec| (themes::USER_OWNER.to_owned(), spec)),
    );
    let ids: Vec<String> = arranged
        .iter()
        .filter_map(|(owner, spec)| layouts::register(owner, spec))
        .collect();
    layouts::retain_registered(&ids);
    let mut all = PLUGIN_THEMES.with(|p| p.borrow().clone());
    // No plugin may register under the user's owner id.
    all.retain(|(owner, _)| owner != themes::USER_OWNER);
    all.extend(
        user_themes()
            .into_iter()
            .map(|spec| (themes::USER_OWNER.to_owned(), spec)),
    );
    let ids: Vec<String> = all
        .iter()
        .filter_map(|(owner, spec)| themes::register(owner, spec))
        .collect();
    themes::retain_registered(&ids);
}

thread_local! {
    /// Settings → Appearance "Syntax colours": a theme id whose syntax palette replaces the
    /// active theme's; empty follows the theme.
    static SYNTAX_FROM: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// Sets the syntax palette source (empty = the active theme's) and re-applies `choice`.
pub fn set_syntax_theme(id: &str, choice: &ThemeChoice) {
    let changed = SYNTAX_FROM.with(|s| {
        let mut s = s.borrow_mut();
        let changed = *s != id;
        id.clone_into(&mut s);
        changed
    });
    if changed {
        apply(choice);
    }
}

/// The syntax palette for a theme given the override id: the override's when it names a known
/// theme with a palette, else the theme's own.
pub fn syntax_for(def: &ThemeDef, from: &str) -> themes::Pairs {
    if from.is_empty() {
        return def.syntax;
    }
    themes::all()
        .into_iter()
        .find(|t| t.id == from && !t.syntax.is_empty())
        .map(|t| t.syntax)
        .unwrap_or(def.syntax)
}

pub fn read_stored() -> ThemeChoice {
    if let Some(c) = storage::get_json::<ThemeChoice>(KEY) {
        return c;
    }
    let choice = ThemeChoice {
        id: first_run_theme(storage::get(PREFS_KEY).is_some() || storage::get(HOSTS_KEY).is_some())
            .to_owned(),
        ..Default::default()
    };
    storage::set_json(KEY, &choice);
    choice
}

/// Prefs or saved hosts written by an earlier version mean an existing install that never picked
/// a theme: it was on Material, so it stays there. Fresh settings get the default (Material too).
const PREFS_KEY: &str = "frogg.next.prefs";
const HOSTS_KEY: &str = "frogg-next.hosts.v1";

pub fn first_run_theme(existing_install: bool) -> &'static str {
    if existing_install {
        themes::MATERIAL.id
    } else {
        themes::DEFAULT_THEME_ID
    }
}

#[cfg(test)]
mod default_tests {
    #[test]
    fn existing_installs_keep_material() {
        assert_eq!(super::first_run_theme(true), "material");
        assert_eq!(super::first_run_theme(false), "material");
    }
}

/// The active theme choice; `set` switches live (no reload, unlike ui-next).
#[derive(Clone, Copy)]
pub struct ThemeStore {
    pub choice: RwSignal<ThemeChoice>,
    /// Bumped whenever the set of available themes changes (plugin themes come and go).
    pub catalog: RwSignal<u32>,
    /// The active theme's layout (the user's pick, else the theme's default).
    pub layout: RwSignal<&'static layouts::LayoutDef>,
}

/// `?theme=` and `?layout=` from the page address.
fn url_choice() -> (Option<String>, Option<String>) {
    let Some(params) = web_sys::window()
        .and_then(|w| w.location().search().ok())
        .and_then(|s| web_sys::UrlSearchParams::new_with_str(&s).ok())
    else {
        return (None, None);
    };
    let get = |k: &str| params.get(k).filter(|v| !v.is_empty());
    (get("theme"), get("layout"))
}

/// The layout the user picked for every theme; `None` is each theme's own default. Earlier versions
/// kept one per theme (`OLD_LAYOUT_KEY`): the one in use with `theme_id` carries over.
fn stored_layout(theme_id: &str) -> Option<String> {
    let picked = storage::get(LAYOUT_KEY).unwrap_or_else(|| {
        let old: std::collections::BTreeMap<String, String> =
            storage::get_json(OLD_LAYOUT_KEY).unwrap_or_default();
        let id = old.get(theme_id).cloned().unwrap_or_default();
        storage::set(LAYOUT_KEY, &id);
        id
    });
    Some(picked).filter(|l| !l.is_empty())
}

/// The layout shown with a theme: the user's pick, else the theme's default.
pub fn layout_for(theme_id: &str) -> &'static layouts::LayoutDef {
    let def = themes::find_theme(theme_id);
    layouts::pick(def.look.layouts, stored_layout(def.id).as_deref())
}

impl ThemeStore {
    pub fn init() -> Self {
        register_all();
        let mut choice = read_stored();
        // `?theme=<id>` and `?layout=<id>` (demos, links): switch and remember, as Settings would.
        let (q_theme, q_layout) = url_choice();
        if let Some(id) = q_theme.filter(|id| themes::THEMES.iter().any(|t| t.id == id)) {
            choice = ThemeChoice {
                id,
                ..Default::default()
            };
            storage::set_json(KEY, &choice);
        }
        if let Some(l) = q_layout {
            if layouts::find_layout(&l).is_some() {
                storage::set(LAYOUT_KEY, &l);
            }
        }
        apply(&choice);
        let layout = layout_for(&choice.id);
        Self {
            choice: RwSignal::new(choice),
            catalog: RwSignal::new(0),
            layout: RwSignal::new(layout),
        }
    }

    /// Every theme the picker offers: built-ins, then contributed ones. Tracks `catalog`.
    pub fn list(&self) -> Vec<&'static ThemeDef> {
        self.catalog.track();
        themes::all()
    }

    /// Replaces the contributed themes with `contributed` (owner id, spec). A stored choice of a
    /// theme that is not (yet) available falls back to Material without being forgotten, so it
    /// comes back when its plugin does.
    pub fn set_contributed(
        &self,
        contributed: &[(String, ThemeSpec)],
        arranged: &[(String, LayoutSpec)],
    ) {
        PLUGIN_THEMES.with(|p| *p.borrow_mut() = contributed.to_vec());
        PLUGIN_LAYOUTS.with(|p| *p.borrow_mut() = arranged.to_vec());
        self.refresh_catalog();
    }

    /// Re-registers the plugins' and the user's themes and re-applies the choice.
    fn refresh_catalog(&self) {
        register_all();
        self.catalog.update(|n| *n += 1);
        let choice = self.choice.get_untracked();
        apply(&choice);
        self.layout.set(layout_for(&choice.id));
    }

    pub fn set(&self, choice: ThemeChoice) {
        storage::set_json(KEY, &choice);
        apply(&choice);
        self.layout.set(layout_for(&choice.id));
        self.choice.set(choice);
    }

    /// Switches to theme `id`. Colour overrides stay with the theme they were made on.
    pub fn pick(&self, id: &str) {
        let mut stash: themes::OverrideStash = storage::get_json(OVERRIDES_KEY).unwrap_or_default();
        let next = themes::switch_theme(&self.choice.get_untracked(), id, &mut stash);
        storage::set_json(OVERRIDES_KEY, &stash);
        self.set(next);
    }

    /// Adds a theme from pasted JSON (`themes::parse_user_theme`) with the layouts it brings, and
    /// switches to it. Returns its label.
    pub fn import_theme(&self, json: &str) -> Result<String, String> {
        self.save_user_theme(themes::parse_user_theme(json)?)
    }

    /// Keeps `spec` as one of the user's themes, replacing the one with its id, and switches to
    /// it. Its `custom_layouts` become the user's layouts.
    pub fn save_user_theme(&self, mut spec: ThemeSpec) -> Result<String, String> {
        let mut mine = user_themes();
        mine.retain(|t| t.id != spec.id);
        if mine.len() >= themes::MAX_USER_THEMES {
            return Err(format!(
                "You already have {} themes of your own; remove one first.",
                themes::MAX_USER_THEMES
            ));
        }
        let arranged = merged_layouts(std::mem::take(&mut spec.custom_layouts))?;
        let id = user_id(&spec.id);
        let label = spec.label.trim().to_owned();
        mine.push(spec);
        storage::set_json(USER_LAYOUTS_KEY, &arranged);
        storage::set_json(USER_THEMES_KEY, &mine);
        // The theme opens in its own layout.
        storage::set(LAYOUT_KEY, "");
        self.refresh_catalog();
        self.pick(&id);
        Ok(label)
    }

    /// Keeps a layout as one of the user's, replacing the one with its id, and switches the
    /// app to it. Returns its label.
    pub fn save_user_layout(&self, spec: LayoutSpec) -> Result<String, String> {
        let (id, label) = (user_id(&spec.id), spec.label.trim().to_owned());
        let arranged = merged_layouts(vec![spec])?;
        storage::set_json(USER_LAYOUTS_KEY, &arranged);
        self.refresh_catalog();
        self.set_layout(Some(&id));
        Ok(label)
    }

    /// Removes one of the user's layouts by its full id; themes using it fall back to their own.
    pub fn remove_user_layout(&self, full_id: &str) {
        let mut mine = user_layouts();
        mine.retain(|l| user_id(&l.id) != full_id);
        storage::set_json(USER_LAYOUTS_KEY, &mine);
        self.refresh_catalog();
    }

    /// Removes one of the user's themes by its full id (`user.<id>`); the choice falls back to
    /// the default theme if it was active.
    pub fn remove_user_theme(&self, full_id: &str) {
        let prefix = format!("{}.", themes::USER_OWNER);
        let Some(id) = full_id.strip_prefix(&prefix) else {
            return;
        };
        let mut mine = user_themes();
        mine.retain(|t| t.id != id);
        storage::set_json(USER_THEMES_KEY, &mine);
        if self.choice.with_untracked(|c| c.id == full_id) {
            self.pick(themes::DEFAULT_THEME_ID);
        }
        self.refresh_catalog();
    }

    /// Every layout. Tracks the catalog.
    pub fn layouts(&self) -> Vec<&'static layouts::LayoutDef> {
        self.catalog.track();
        layouts::all()
    }

    /// The layout the user picked for every theme, while it exists. Tracks the layout and catalog.
    pub fn picked_layout(&self) -> Option<&'static layouts::LayoutDef> {
        self.catalog.track();
        self.layout.track();
        let id = self.choice.with(|c| c.id.clone());
        layouts::find_layout(&stored_layout(&id)?)
    }

    /// Uses a layout with every theme; `None` goes back to each theme's own.
    pub fn set_layout(&self, layout_id: Option<&str>) {
        if layout_id.is_some_and(|l| layouts::find_layout(l).is_none()) {
            return;
        }
        storage::set(LAYOUT_KEY, layout_id.unwrap_or_default());
        let layout = layout_for(&self.choice.with_untracked(|c| c.id.clone()));
        apply_layout(layout);
        self.layout.set(layout);
    }

    pub fn scheme(&self) -> &'static str {
        themes::find_theme(&self.choice.with(|c| c.id.clone())).scheme
    }
}

/// The user's layouts with `added` among them, each replacing the one with its id.
fn merged_layouts(added: Vec<LayoutSpec>) -> Result<Vec<LayoutSpec>, String> {
    let mut mine = user_layouts();
    for spec in added {
        if !themes::safe_name(&spec.id) || spec.label.trim().is_empty() {
            return Err("A layout needs an id (letters, digits, '-') and a label.".to_owned());
        }
        mine.retain(|l| l.id != spec.id);
        mine.push(spec);
    }
    if mine.len() > layouts::MAX_USER_LAYOUTS {
        return Err(format!(
            "You already have {} layouts of your own; remove one first.",
            layouts::MAX_USER_LAYOUTS
        ));
    }
    Ok(mine)
}

const LABEL_TINT_DARK: themes::Pairs = &[
    ("violet", "#a392d5"),
    ("sky", "#6aa6ce"),
    ("emerald", "#6cae96"),
    ("orange", "#cc8f64"),
    ("pink", "#d87da3"),
    ("indigo", "#9299d5"),
    ("teal", "#6cacab"),
    ("red", "#d88381"),
    ("amber", "#b29d64"),
    ("blue", "#7ba1d5"),
];

/// Writes every token of `choice` onto `:root` as `--kebab-name` (syntax as `--syn-*`, terminal as
/// `--term-*`, workspace labels as `--label-*`), sets `color-scheme`, and hands the shell colours
/// to what paints before the UI (desktop splash, window background).
pub fn apply(choice: &ThemeChoice) {
    let r = resolve(choice);
    let Some(root) = document().document_element() else {
        return;
    };
    let Ok(el) = root.dyn_into::<web_sys::HtmlElement>() else {
        return;
    };
    let style = el.style();
    for (k, v) in &r.color {
        let _ = style.set_property(&format!("--{}", themes::kebab(k)), v);
    }
    let syntax = SYNTAX_FROM.with(|s| syntax_for(r.def, &s.borrow()));
    for (k, v) in syntax {
        let _ = style.set_property(&format!("--syn-{}", themes::kebab(k)), v);
    }
    for (k, v) in r.def.terminal {
        let _ = style.set_property(&format!("--term-{}", themes::kebab(k)), v);
        // frogg-render's terminal reads ANSI slots by index (render.css `--term-0..15`).
        let index = match *k {
            "black" => Some(0),
            "blue" => Some(4),
            "white" => Some(7),
            "brightRed" => Some(9),
            "brightGreen" => Some(10),
            "brightYellow" => Some(11),
            "brightBlue" => Some(12),
            "brightMagenta" => Some(13),
            "brightWhite" => Some(15),
            _ => None,
        };
        if let Some(i) = index {
            let _ = style.set_property(&format!("--term-{i}"), v);
        }
    }
    for (k, v) in r.def.label_tint.unwrap_or(LABEL_TINT_DARK) {
        let _ = style.set_property(&format!("--label-{k}"), v);
    }
    let _ = style.set_property("color-scheme", r.def.scheme);
    let _ = el.set_attribute("data-scheme", r.def.scheme);
    let _ = el.set_attribute("data-theme", r.def.id);
    let token = |k: &str, d: &str| -> String {
        r.def
            .tokens
            .iter()
            .find(|(n, _)| *n == k)
            .map(|(_, v)| (*v).to_owned())
            .unwrap_or_else(|| d.to_owned())
    };
    let _ = el.set_attribute("data-corners", &token("corners", "cut"));
    let _ = el.set_attribute("data-ornaments", &token("ornaments", "on"));
    for (k, v) in themes::components_for(r.def, choice).attrs() {
        let _ = el.set_attribute(&format!("data-{k}"), v);
    }
    apply_layout(layout_for(r.def.id));
    inject_theme_css(r.def);
    storage::set_json(
        SHELL_KEY,
        &serde_json::json!({
            "bg": r.get("bg"),
            "faint": r.get("faint"),
            "accent": r.get("cyan"),
            "symbols": r.get("muted"),
        }),
    );
}

/// Writes a layout onto `<html>`: `data-layout`, `data-nav`, `data-sessions`, `data-side`,
/// `data-header`, `data-composer`, and the widths `--rail-w`, `--side-w`, `--tl-w`, `--tl-gutter`.
pub fn apply_layout(l: &layouts::LayoutDef) {
    let Some(el) = document()
        .document_element()
        .and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
    else {
        return;
    };
    for (k, v) in [
        ("layout", l.id),
        ("nav", l.nav.as_str()),
        ("sessions", l.sessions.as_str()),
        ("side", l.side.as_str()),
        ("header", l.header.as_str()),
        ("composer", l.composer.as_str()),
        ("usage", l.usage.as_str()),
        ("aside", if l.aside { "on" } else { "off" }),
        ("aside-place", l.aside_place.as_str()),
        ("surface", l.surface.as_str()),
        (
            "pages",
            if l.centred_pages() {
                "centred"
            } else {
                "start"
            },
        ),
        ("rail", if l.rail_w < 56 { "slim" } else { "wide" }),
        ("col-search", if l.column_search { "on" } else { "off" }),
        ("list", if l.quiet_list() { "quiet" } else { "full" }),
    ] {
        let _ = el.set_attribute(&format!("data-{k}"), v);
    }
    let style = el.style();
    let px = |n: u16| format!("{n}px");
    let _ = style.set_property("--rail-w", &px(l.rail_w));
    let _ = style.set_property("--side-w", &px(l.column_w));
    let tl = if l.timeline_w == 0 {
        "100%".to_owned()
    } else {
        px(l.timeline_w)
    };
    let _ = style.set_property("--tl-w", &tl);
    let _ = style.set_property("--tl-gutter", &px(l.gutter));
    let _ = style.set_property("--aside-w", &px(l.aside_w));
    let _ = style.remove_property("--composer-w");
    for (k, v) in pane_sizes::vars(l) {
        let _ = style.set_property(k, &v);
    }
}

/// Writes the theme's non-colour tokens and raw CSS into one `<style>` at the end of `<head>`, so
/// it follows the base styles; inline user prefs on `<html>` (fonts) still win over it.
fn inject_theme_css(def: &ThemeDef) {
    let doc = document();
    let Some(head) = doc.head() else {
        return;
    };
    let el = match doc.get_element_by_id("frogg-theme") {
        Some(el) => el,
        None => {
            let Ok(el) = doc.create_element("style") else {
                return;
            };
            el.set_id("frogg-theme");
            el
        }
    };
    el.set_text_content(Some(&theme_css(def)));
    // Re-append so it stays last even if styles were added after it.
    let _ = head.append_child(&el);
}

/// The stylesheet text for a theme: `:root:root { --token: value; … }` (peer-bubble tokens first,
/// so a contributed theme's own `tokens` override them) then its CSS.
pub fn theme_css(def: &ThemeDef) -> String {
    let mut out = String::from(":root:root {\n");
    for (k, v) in def.peer.iter().chain(def.tokens) {
        if matches!(*k, "corners" | "ornaments") {
            continue;
        }
        out.push_str(&format!("  --{k}: {v};\n"));
    }
    out.push_str("}\n");
    out.push_str(def.css);
    out
}

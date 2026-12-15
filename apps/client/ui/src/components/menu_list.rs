//! Shared menu and list rows (theme contract v2). Every popover menu (action menus, the session
//! popovers, composer chip menus, select menus, the branch menu) renders through `MenuList` and
//! `MenuRow`, and plain lists of rows through `ListRow`, so a theme restyles them all at once:
//! `data-menu` (plain / grouped / with-hints) and `data-row-hover` (wash / bar / none) on
//! `<html>` decide what shows and how hover looks. Extra `class`es keep each site's older
//! selectors working.

use leptos::prelude::*;

use super::{Ico, Icon};

/// Where a row shows its "selected" check, if anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Check {
    /// No check slot.
    #[default]
    None,
    /// A fixed-width slot before the title (composer chip menus).
    Lead,
    /// A check after everything else, shown only when selected (selects, session menus).
    Trail,
}

/// A menu's box: a `role="menu"` column. Sites put `MenuHead`, `MenuSep` and `MenuRow` in it.
#[component]
pub fn MenuList(
    #[prop(optional, into)] class: String,
    #[prop(optional, into)] role: Option<&'static str>,
    #[prop(optional, into)] style: Option<String>,
    children: Children,
) -> impl IntoView {
    view! {
        <div class=format!("mlist {class}") role=role.unwrap_or("menu") style=style>
            {children()}
        </div>
    }
}

/// A group heading inside a menu.
#[component]
pub fn MenuHead(
    #[prop(into)] text: String,
    #[prop(optional, into)] class: String,
) -> impl IntoView {
    view! { <div class=format!("t-label menu-head {class}")>{text}</div> }
}

/// A separator line inside a menu.
#[component]
pub fn MenuSep(#[prop(optional, into)] class: String) -> impl IntoView {
    view! { <div class=format!("menu-sep {class}") role="separator"></div> }
}

/// A keyboard hint footer (shown by themes whose `data-menu` is `grouped`).
#[component]
pub fn MenuKeys() -> impl IntoView {
    view! {
        <div class="menu-keys" aria-hidden="true">
            <span><kbd>"↑"</kbd><kbd>"↓"</kbd>" to move"</span>
            <span><kbd>"⏎"</kbd>" to pick"</span>
        </div>
    }
}

/// One row of a menu: optional icon, title, optional description line, optional trailing hint,
/// a check for the selected row, and danger / disabled / keyboard-active states.
#[component]
pub fn MenuRow(
    #[prop(into)] title: String,
    on_press: Callback<()>,
    #[prop(optional_no_strip)] icon: Option<Ico>,
    /// Reserve the icon column even without an icon, so labels line up.
    #[prop(optional)]
    icon_slot: bool,
    #[prop(optional_no_strip)] desc: Option<String>,
    #[prop(optional_no_strip)] hint: Option<String>,
    #[prop(optional)] check: Check,
    #[prop(default = 13.0)] check_size: f64,
    #[prop(optional)] selected: bool,
    #[prop(optional, into)] active: Signal<bool>,
    #[prop(optional)] danger: bool,
    #[prop(optional)] disabled: bool,
    #[prop(optional)] mono: bool,
    #[prop(optional, into)] class: String,
    #[prop(optional, into)] role: Option<&'static str>,
    #[prop(optional)] on_hover: Option<Callback<()>>,
) -> impl IntoView {
    view! {
        <button
            class=format!("menu-item mrow {class}")
            class:on=selected
            class:danger=danger
            class:disabled=disabled
            class:active=move || active.get()
            disabled=disabled
            role=role.unwrap_or("menuitem")
            aria-selected=(role == Some("option")).then(|| selected.to_string())
            on:mouseenter=move |_| {
                if let Some(h) = on_hover {
                    h.run(())
                }
            }
            on:click=move |_| on_press.run(())
        >
            {(check == Check::Lead).then(|| view! {
                <span class="mrow-check lead">{selected.then(|| view! { <Icon ico=Ico::Check size=12.0 /> })}</span>
            })}
            {(icon.is_some() || icon_slot).then(|| view! {
                <span class="mrow-ico">{icon.map(|ic| view! { <Icon ico=ic size=14.0 /> })}</span>
            })}
            <span class="mrow-body">
                <span class=if mono { "menu-label t-mono" } else { "menu-label" }>{title}</span>
                {desc.map(|d| view! { <span class="mrow-desc">{d}</span> })}
            </span>
            {hint.map(|h| view! { <span class="t-mono menu-hint">{h}</span> })}
            {(check == Check::Trail && selected).then(|| view! {
                <Icon ico=Ico::Check size=check_size class="opt-check mrow-check" />
            })}
        </button>
    }
}

/// One row of a list (sessions, settings nav, panel lists): lead, title over an optional
/// subline, trail. `class` keeps the site's own class; `title_class`/`sub_class`/`text_class`
/// keep its inner selectors.
#[component]
pub fn ListRow(
    #[prop(into)] title: ViewFn,
    #[prop(optional)] lead: Option<ViewFn>,
    #[prop(optional)] sub: Option<ViewFn>,
    #[prop(optional)] trail: Option<ViewFn>,
    #[prop(optional, into)] selected: Signal<bool>,
    #[prop(optional, into)] class: String,
    #[prop(optional, into)] lead_class: String,
    #[prop(optional, into)] text_class: String,
    #[prop(optional, into)] title_class: String,
    #[prop(optional, into)] sub_class: String,
    #[prop(optional, into)] style: Option<String>,
    on_press: Callback<()>,
) -> impl IntoView {
    view! {
        <button
            class=format!("lrow {class}")
            class:on=move || selected.get()
            aria-current=move || selected.get().then_some("true")
            style=style
            on:click=move |_| on_press.run(())
        >
            {lead.map(|l| view! { <span class=format!("lrow-lead {lead_class}")>{l.run()}</span> })}
            <span class=format!("lrow-text {text_class}")>
                <span class=format!("lrow-title {title_class}")>{title.run()}</span>
                {sub.map(|s| view! { <span class=format!("lrow-sub {sub_class}")>{s.run()}</span> })}
            </span>
            {trail.map(|t| t.run())}
        </button>
    }
}

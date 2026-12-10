//! Chip and Card (theme contract v2): plain wrappers whose look is the theme's, via `data-chip`
//! (outline / soft / text) and `data-card` (outlined / raised / flat) on `<html>`.

use leptos::prelude::*;

/// A small label chip.
#[component]
pub fn Chip(#[prop(optional, into)] class: String, children: Children) -> impl IntoView {
    view! { <span class=format!("kchip {class}")>{children()}</span> }
}

/// A content card.
#[component]
pub fn Card(#[prop(optional, into)] class: String, children: Children) -> impl IntoView {
    view! { <div class=format!("kcard {class}")>{children()}</div> }
}

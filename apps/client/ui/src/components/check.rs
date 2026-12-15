//! Checkbox and Switch (theme contract v2): themed replacements for native checkboxes. Both are
//! buttons with ARIA roles, so they sit inside a `<label>` and take the label's clicks. Their
//! corners follow `data-shape` (a pill switch under `round`/`pill`); styles/variants.css.

use leptos::prelude::*;

use super::{Ico, Icon};

#[component]
pub fn Checkbox(
    #[prop(into)] checked: Signal<bool>,
    on_change: Callback<bool>,
    #[prop(optional, into)] aria_label: Option<String>,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    view! {
        <button
            type="button"
            class="kcheck"
            class:on=move || checked.get()
            role="checkbox"
            aria-checked=move || checked.get().to_string()
            aria-label=aria_label
            disabled=move || disabled.get()
            on:click=move |ev| {
                ev.stop_propagation();
                on_change.run(!checked.get_untracked());
            }
        >
            <Icon ico=Ico::Check size=11.0 />
        </button>
    }
}

/// An on/off switch; the same look as the settings toggle.
#[component]
pub fn Switch(
    #[prop(into)] value: Signal<bool>,
    on_change: Callback<bool>,
    #[prop(optional, into)] aria_label: Option<String>,
    #[prop(optional, into)] disabled: Signal<bool>,
) -> impl IntoView {
    view! {
        <button
            type="button"
            class="toggle switch"
            class:on=move || value.get()
            role="switch"
            aria-checked=move || value.get().to_string()
            aria-label=aria_label
            disabled=move || disabled.get()
            on:click=move |ev| {
                ev.stop_propagation();
                on_change.run(!value.get_untracked());
            }
        >
            <span class="toggle-knob"></span>
        </button>
    }
}

//! A dropdown select (ui-next `Select.tsx`): a field showing the current option and a
//! popover list; options can carry a hint line.

use leptos::prelude::*;

use super::{Floating, Ico, Icon};

#[derive(Debug, Clone, PartialEq)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
    pub hint: Option<String>,
}

impl SelectOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            hint: None,
        }
    }
}

/// Rows rendered at most in a searchable list; the rest are reached by typing.
pub const MAX_ROWS: usize = 80;

/// Options whose label or value contains `query` (case-insensitive), in order.
pub fn filter_options<'a>(options: &'a [SelectOption], query: &str) -> Vec<&'a SelectOption> {
    let q = query.trim().to_lowercase();
    options
        .iter()
        .filter(|o| {
            q.is_empty()
                || o.label.to_lowercase().contains(&q)
                || o.value.to_lowercase().contains(&q)
        })
        .collect()
}

#[component]
pub fn Select(
    options: Vec<SelectOption>,
    #[prop(into)] value: Signal<String>,
    on_change: Callback<String>,
    #[prop(optional, into)] placeholder: String,
    #[prop(optional)] mono: bool,
    /// Compact chip look instead of a full-width field.
    #[prop(optional)]
    chip: bool,
    /// A filter box above the list, for long lists such as branches. Arrow keys move the
    /// highlight, Enter picks it, Escape closes; at most [`MAX_ROWS`] rows render.
    #[prop(optional)]
    searchable: bool,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    let active = RwSignal::new(0usize);
    let search_ref = NodeRef::<leptos::html::Input>::new();
    let options = StoredValue::new(options);
    Effect::new(move |_| {
        if open.get() {
            query.set(String::new());
            let v = value.get_untracked();
            let i = options.with_value(|o| o.iter().position(|x| x.value == v).unwrap_or(0));
            active.set(if i < MAX_ROWS { i } else { 0 });
            if let Some(el) = search_ref.get() {
                let _ = el.focus();
            }
        }
    });
    let current = move || {
        let v = value.get();
        options.with_value(|o| o.iter().find(|x| x.value == v).map(|x| x.label.clone()))
    };
    // The options currently shown (capped when searchable) and the total match count.
    let shown = move || -> (Vec<SelectOption>, usize) {
        let q = query.get();
        options.with_value(|o| {
            let hits = filter_options(o, &q);
            let total = hits.len();
            let cap = if searchable { MAX_ROWS } else { usize::MAX };
            (hits.into_iter().take(cap).cloned().collect(), total)
        })
    };
    let pick = move |v: String| {
        open.set(false);
        on_change.run(v);
    };
    view! {
        <div class="select-wrap">
            <button
                class=format!(
                    "select {}{}",
                    if chip { "chip" } else { "field-box" },
                    if mono { " t-mono" } else { "" },
                )
                aria-haspopup="listbox"
                on:click=move |_| open.update(|o| *o = !*o)
            >
                <span class="select-text" class:placeholder=move || current().is_none()>
                    {move || current().unwrap_or_else(|| placeholder.clone())}
                </span>
                <Icon ico=Ico::ChevronDown size=14.0 />
            </button>
            <Floating open=open on_close=Callback::new(move |_| open.set(false)) class="select-menu">
                {searchable.then(|| view! {
                    <input
                        class="select-search field-box"
                        node_ref=search_ref
                        placeholder="Filter…"
                        prop:value=move || query.get()
                        on:input=move |e| {
                            query.set(event_target_value(&e));
                            active.set(0);
                        }
                        on:keydown=move |e| {
                            let n = untrack(shown).0.len();
                            match e.key().as_str() {
                                "ArrowDown" => {
                                    e.prevent_default();
                                    if n > 0 {
                                        active.update(|a| *a = (*a + 1) % n);
                                    }
                                }
                                "ArrowUp" => {
                                    e.prevent_default();
                                    if n > 0 {
                                        active.update(|a| *a = (*a + n - 1) % n);
                                    }
                                }
                                "Enter" => {
                                    e.prevent_default();
                                    let hit = untrack(shown).0.get(active.get_untracked()).map(|o| o.value.clone());
                                    if let Some(v) = hit {
                                        pick(v);
                                    }
                                }
                                "Escape" => {
                                    e.prevent_default();
                                    e.stop_propagation();
                                    open.set(false);
                                }
                                _ => {}
                            }
                        }
                    />
                })}
                <div role="listbox">
                    {move || {
                        let (rows, total) = shown();
                        let more = total.saturating_sub(rows.len());
                        let cur = value.get_untracked();
                        let list = rows
                            .into_iter()
                            .enumerate()
                            .map(|(i, o)| {
                                let v = o.value.clone();
                                let on = o.value == cur;
                                view! {
                                    <button
                                        class="opt"
                                        class:on=on
                                        class:active=move || searchable && active.get() == i
                                        role="option"
                                        aria-selected=if on { "true" } else { "false" }
                                        on:mouseenter=move |_| active.set(i)
                                        on:click=move |_| pick(v.clone())
                                    >
                                        <span class="opt-body">
                                            <span class=if mono { "opt-label t-mono" } else { "opt-label" }>
                                                {o.label.clone()}
                                            </span>
                                            {o.hint.clone().map(|h| view! { <span class="opt-hint">{h}</span> })}
                                        </span>
                                        {on.then(|| view! { <Icon ico=Ico::Check size=14.0 class="opt-check" /> })}
                                    </button>
                                }
                            })
                            .collect_view();
                        view! {
                            {list}
                            {(searchable && total == 0).then(|| view! { <div class="opt-more">"No matches"</div> })}
                            {(more > 0).then(|| view! { <div class="opt-more">{format!("{more} more · type to filter")}</div> })}
                        }
                    }}
                </div>
            </Floating>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_is_case_insensitive_and_keeps_order() {
        let o = vec![
            SelectOption::new("a", "Main"),
            SelectOption::new("b", "feature/x"),
            SelectOption::new("c", "maintenance"),
        ];
        let hits: Vec<_> = filter_options(&o, " MAIN ")
            .iter()
            .map(|x| x.value.as_str())
            .collect();
        assert_eq!(hits, ["a", "c"]);
        assert_eq!(filter_options(&o, "").len(), 3);
    }
}

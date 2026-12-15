//! A dropdown select (ui-next `Select.tsx`): a field showing the current option and a
//! popover list; options can carry a hint line. Themes pick the trigger look with
//! `data-select` (field / chip / inline-text) and the menu look with `data-select-menu`
//! (list / cards) and `data-menu` (group headings and key footer when `grouped`).

use leptos::prelude::*;

use super::{Check, Floating, Ico, Icon, MenuHead, MenuKeys, MenuRow, MenuSep, Switch};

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
    /// Group headings: `(index of the first option in the group, heading)`.
    #[prop(optional)]
    sections: Vec<(usize, String)>,
    /// Arrow keys and Enter work without a search box, and a key hint footer is rendered
    /// (themes show it with `data-menu="grouped"`).
    #[prop(optional)]
    keys: bool,
    /// Extra class on the popover (e.g. `model-menu`).
    #[prop(optional, into)]
    menu_class: String,
    /// Unfiltered, at most this many rows show (plus the selected one); the caller offers the
    /// rest (the model picker's "More models").
    #[prop(optional, into)]
    limit: Option<Signal<usize>>,
    /// Rows under the options (the model picker's thinking switch and "More models").
    #[prop(optional_no_strip)]
    footer: Option<ViewFn>,
) -> impl IntoView {
    let sections = StoredValue::new(sections);
    let footer = StoredValue::new(footer);
    let nav = searchable || keys;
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
    // The options currently shown (capped when searchable, or to `limit` unfiltered) and the
    // count the "N more" line reports (none when `limit` hides them: the caller offers those).
    let shown = move || -> (Vec<SelectOption>, usize) {
        let q = query.get();
        let lim = limit.map(|l| l.get()).filter(|_| q.trim().is_empty());
        options.with_value(|o| {
            let hits = filter_options(o, &q);
            let total = hits.len();
            if let Some(n) = lim.filter(|n| *n < total) {
                let cur = value.get_untracked();
                let rows: Vec<SelectOption> = hits
                    .into_iter()
                    .enumerate()
                    .filter(|(i, x)| *i < n || x.value == cur)
                    .map(|(_, x)| x.clone())
                    .collect();
                let len = rows.len();
                return (rows, len);
            }
            let cap = if searchable { MAX_ROWS } else { usize::MAX };
            (hits.into_iter().take(cap).cloned().collect(), total)
        })
    };
    let pick = move |v: String| {
        open.set(false);
        on_change.run(v);
    };
    // Without a search box to type in, the list takes the arrow keys while open.
    let keys_handle = window_event_listener(leptos::ev::keydown, move |e| {
        if !keys || searchable || !open.get_untracked() {
            return;
        }
        let n = untrack(shown).0.len();
        match e.key().as_str() {
            "ArrowDown" if n > 0 => {
                e.prevent_default();
                active.update(|a| *a = (*a + 1) % n);
            }
            "ArrowUp" if n > 0 => {
                e.prevent_default();
                active.update(|a| *a = (*a + n - 1) % n);
            }
            "Enter" => {
                e.prevent_default();
                let hit = untrack(shown)
                    .0
                    .get(active.get_untracked())
                    .map(|o| o.value.clone());
                if let Some(v) = hit {
                    pick(v);
                }
            }
            _ => {}
        }
    });
    on_cleanup(move || keys_handle.remove());
    view! {
        <div class="select-wrap">
            <button
                class=format!(
                    "select {}{}",
                    if chip { "chip" } else { "field-box" },
                    if mono { " t-mono" } else { "" },
                )
                aria-haspopup="listbox"
                title=move || chip.then(current).flatten()
                on:click=move |_| open.update(|o| *o = !*o)
            >
                <span class="select-text" class:placeholder=move || current().is_none()>
                    {move || current().unwrap_or_else(|| placeholder.clone())}
                </span>
                <Icon ico=Ico::ChevronDown size=14.0 />
            </button>
            <Floating open=open on_close=Callback::new(move |_| open.set(false)) class=format!("select-menu {menu_class}")>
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
                        // Headings only for the unfiltered list.
                        let heads = if query.with(|q| q.trim().is_empty()) {
                            sections.get_value()
                        } else {
                            Vec::new()
                        };
                        let list = rows
                            .into_iter()
                            .enumerate()
                            .map(|(i, o)| {
                                let v = o.value.clone();
                                let on = o.value == cur;
                                let head = heads
                                    .iter()
                                    .find(|(at, _)| *at == i)
                                    .map(|(_, h)| view! { <MenuHead text=h.clone() class="opt-head" /> });
                                view! {
                                    {head}
                                    <MenuRow
                                        title=o.label.clone()
                                        desc=o.hint.clone()
                                        mono=mono
                                        check=Check::Trail
                                        check_size=14.0
                                        selected=on
                                        active=Signal::derive(move || nav && active.get() == i)
                                        class="opt"
                                        role="option"
                                        on_hover=Callback::new(move |_| active.set(i))
                                        on_press=Callback::new(move |_| pick(v.clone()))
                                    />
                                }
                            })
                            .collect_view();
                        view! {
                            {list}
                            {(searchable && total == 0).then(|| view! { <div class="opt-more">"No matches"</div> })}
                            {(more > 0).then(|| view! { <div class="opt-more">{format!("{more} more · type to filter")}</div> })}
                            {footer.with_value(|f| f.as_ref().map(|f| f.run()))}
                            {keys.then(|| view! { <MenuKeys /> })}
                        }
                    }}
                </div>
            </Floating>
        </div>
    }
}

/// Models above this count get a search box in the model picker.
pub const MODEL_SEARCH_AT: usize = 12;

/// The model picker lists this many models until "More models" shows the rest (only when at
/// least two more would be hidden).
pub const MODEL_VISIBLE: usize = 5;

/// The model picker's "Extended thinking" switch: on when the session's thinking level is one
/// other than off. `set` gets the level to apply.
#[derive(Clone, Copy)]
pub struct ThinkingSwitch {
    pub on: Signal<bool>,
    /// `(off level, on level)`.
    pub levels: (StoredValue<String>, StoredValue<String>),
    pub set: Callback<String>,
}

fn is_off_level(o: &SelectOption) -> bool {
    let off = |s: &str| {
        matches!(
            s.trim().to_lowercase().as_str(),
            "off" | "none" | "disabled" | "no thinking" | "no-thinking"
        )
    };
    off(&o.value) || off(&o.label)
}

/// For a provider's thinking levels: `(the off level, the level switching on picks)`, or
/// `None` when the levels have no off and on to switch between. On is the default level when it
/// is not off, else the first level that is not off.
pub fn thinking_levels(levels: &[SelectOption], default: Option<&str>) -> Option<(String, String)> {
    let off = levels.iter().find(|o| is_off_level(o))?;
    let on = default
        .and_then(|d| levels.iter().find(|o| o.value == d && !is_off_level(o)))
        .or_else(|| levels.iter().find(|o| !is_off_level(o)))?;
    Some((off.value.clone(), on.value.clone()))
}

/// Whether `level` is a thinking level other than off.
pub fn thinking_on(levels: &[SelectOption], level: &str) -> bool {
    levels
        .iter()
        .find(|o| o.value == level)
        .is_some_and(|o| !is_off_level(o))
}

impl ThinkingSwitch {
    /// The switch for `levels` with the current level `current`; `None` when there is nothing to
    /// switch.
    pub fn new(
        levels: &[SelectOption],
        default: Option<&str>,
        current: Signal<String>,
        set: Callback<String>,
    ) -> Option<Self> {
        let (off, on) = thinking_levels(levels, default)?;
        let all = StoredValue::new(levels.to_vec());
        Some(Self {
            on: Signal::derive(move || all.with_value(|l| thinking_on(l, &current.get()))),
            levels: (StoredValue::new(off), StoredValue::new(on)),
            set,
        })
    }
}

/// The one model picker (composer chip, clean-cut dialog, new session): models grouped under
/// their provider, each with its description when the provider gives one. Every theme gets the
/// same DOM; `data-menu` / `data-select-menu` decide whether headings, descriptions as cards and
/// the key footer show.
#[component]
pub fn ModelPicker(
    /// `(provider label, its models)`; option `hint` is the model's description.
    groups: Vec<(String, Vec<SelectOption>)>,
    #[prop(into)] value: Signal<String>,
    on_change: Callback<String>,
    #[prop(optional, into)] placeholder: String,
    #[prop(optional)] chip: bool,
    /// The "Extended thinking" row, when the session's provider has levels to switch.
    #[prop(optional_no_strip)]
    thinking: Option<ThinkingSwitch>,
) -> impl IntoView {
    let mut options = Vec::new();
    let mut sections = Vec::new();
    for (g, ms) in groups {
        sections.push((options.len(), g));
        options.extend(ms);
    }
    let searchable = options.len() > MODEL_SEARCH_AT;
    // A long list shows its first models; "More models" shows the rest.
    let expanded = RwSignal::new(false);
    let hides = options.len() > MODEL_VISIBLE + 1;
    let limit = Signal::derive(move || {
        if hides && !expanded.get() {
            MODEL_VISIBLE
        } else {
            usize::MAX
        }
    });
    let footer = (hides || thinking.is_some()).then(|| {
        ViewFn::from(move || {
            let think = thinking.map(|t| {
                let toggle = Callback::new(move |v: bool| {
                    let level = if v { t.levels.1 } else { t.levels.0 };
                    t.set.run(level.get_value());
                });
                view! {
                    <div class="model-extra model-think" on:click=move |_| toggle.run(!t.on.get_untracked())>
                        <span class="model-extra-t">"Extended thinking"</span>
                        <Switch value=t.on on_change=toggle aria_label="Extended thinking" />
                    </div>
                }
            });
            let more = move || {
                (hides && !expanded.get()).then(|| view! {
                    <button type="button" class="model-extra model-more" on:click=move |_| expanded.set(true)>
                        <span class="model-extra-t">"More models"</span>
                        <Icon ico=Ico::ChevronRight size=14.0 />
                    </button>
                })
            };
            view! {
                <MenuSep class="model-extra-sep" />
                {think}
                {more}
            }
            .into_any()
        })
    });
    view! {
        <Select
            options=options
            value=value
            on_change=on_change
            placeholder=placeholder
            mono=true
            chip=chip
            searchable=searchable
            sections=sections
            keys=true
            menu_class="model-menu"
            limit=limit
            footer=footer
        />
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

    #[test]
    fn thinking_levels_need_an_off_and_an_on() {
        let l = |v: &[(&str, &str)]| -> Vec<SelectOption> {
            v.iter().map(|(a, b)| SelectOption::new(*a, *b)).collect()
        };
        let lv = l(&[("off", "Off"), ("low", "Low"), ("high", "High")]);
        assert_eq!(
            thinking_levels(&lv, Some("high")),
            Some(("off".into(), "high".into()))
        );
        assert_eq!(
            thinking_levels(&lv, Some("off")),
            Some(("off".into(), "low".into()))
        );
        assert_eq!(
            thinking_levels(&lv, None),
            Some(("off".into(), "low".into()))
        );
        assert!(thinking_on(&lv, "low"));
        assert!(!thinking_on(&lv, "off"));
        assert_eq!(
            thinking_levels(&l(&[("low", "Low"), ("high", "High")]), None),
            None
        );
        assert_eq!(thinking_levels(&l(&[("x", "None")]), None), None);
    }
}

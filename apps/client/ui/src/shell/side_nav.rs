//! The parts a layout adds around the shared panels (theme::layouts): the sidebar's head with
//! the tool switcher (`nav: sidebar`), the column's palette search (`nav: palette` and the slim
//! rail), the column foot carrying the status line, and the button that opens the drawer when
//! the column is not docked. None of them reimplements a panel: tools switch through
//! `UiState::set_tool`, the status foot is the shared `StatusBar`, search is the palette.

use leptos::prelude::*;

use super::status_bar::StatusBar;
use super::tools::{badge, meta, shown_groups};
use crate::components::{Ico, Icon};
use crate::state::Tool;
use crate::views::panels::plugins_hub::open_sig;

/// The sidebar's collapse flag; a folded column opens as a drawer like a focus layout's.
pub fn folded() -> RwSignal<bool> {
    crate::state::get().ui.column_folded
}

/// Opens the command palette.
fn palette() {
    crate::state::get().ui.palette_open.set(true);
}

/// The sidebar's head: brand, search, fold; New session; the main tools (the rest under More,
/// and all of them in the palette).
#[component]
pub fn SideNav() -> impl IntoView {
    let app = crate::state::get();
    let ui = app.ui;
    let fold = folded();
    let more = RwSignal::new(false);
    let groups = Memo::new(move |_| {
        shown_groups(&app).map(|g| {
            g.into_iter()
                .map(|t| t.id)
                .filter(|t| *t != Tool::Settings)
                .collect::<Vec<_>>()
        })
    });
    // Past sessions and what waits for an answer stay in sight; the rest folds under More, which
    // shows while one of its tools is open.
    let parts = Memo::new(move |_| {
        let [work, host, app] = groups.get();
        let (main, rest): (Vec<Tool>, Vec<Tool>) = host
            .into_iter()
            .chain(app)
            .partition(|t| matches!(t, Tool::Archive | Tool::Inbox));
        ([work, main].concat(), rest)
    });
    let in_more = Memo::new(move |_| parts.with(|p| p.1.contains(&ui.tool.get())));
    let row = move |id: Tool| {
        let m = meta(id);
        let on = Memo::new(move |_| ui.tool.get() == id);
        view! {
            <button
                class="snav-row"
                class:on=move || on.get()
                aria-current=move || on.get().then_some("page")
                on:click=move |_| {
                    // A second click on the open tool goes back to the sessions list; from a plugin's
                    // page or open session, to the list of plugins first.
                    let in_plugin = id == Tool::Plugins
                        && (untrack(|| ui.in_plugin()).is_some()
                            || open_sig().with_untracked(Option::is_some));
                    let leave = on.get_untracked() && !in_plugin;
                    ui.pick_tool(if leave { Tool::Sessions } else { id });
                }
            >
                <span class="snav-ico">
                    <Icon ico=m.icon size=16.0 />
                    {super::tools::work_ring(id)}
                </span>
                <span class="snav-t">{move || super::tools::name(id)}</span>
                {move || badge(&app, id).map(|n| view! { <span class="snav-badge t-mono">{n}</span> })}
            </button>
        }
    };
    view! {
        <div class="snav">
            <div class="snav-top">
                <button class="snav-brand t-display" on:click=move |_| ui.set_tool(Tool::Sessions)>
                    "Frogg"
                </button>
                <button class="icon-btn snav-ib" aria-label="Search (Ctrl+K)" on:click=move |_| palette()>
                    <Icon ico=Ico::Search size=16.0 />
                </button>
                <button
                    class="icon-btn snav-ib"
                    aria-label=move || if fold.get() { "Show sidebar" } else { "Hide sidebar" }
                    on:click=move |_| {
                        fold.update(|f| *f = !*f);
                        ui.list_open.set(false);
                    }
                >
                    <Icon ico=Ico::PanelLeftClose size=16.0 />
                </button>
            </div>
            <button class="snav-new" on:click=move |_| ui.set_new_session(true, None)>
                <span class="snav-plus"><Icon ico=Ico::Plus size=14.0 stroke=2.2 /></span>
                <span>"New session"</span>
            </button>
            {move || parts.get().0.iter().map(|t| row(*t)).collect_view()}
            <Show when=move || more.get() || in_more.get()>
                {move || parts.get().1.iter().map(|t| row(*t)).collect_view()}
            </Show>
            <button class="snav-row snav-more" on:click=move |_| more.update(|m| *m = !*m)>
                <Icon ico=Signal::derive(move || if more.get() { Ico::ChevronDown } else { Ico::MoreHorizontal }) size=16.0 />
                <span class="snav-t">{move || if more.get() { "Less" } else { "More" }}</span>
            </button>
            <Show when=move || ui.tool.get() == Tool::Sessions>
                <div class="snav-h t-label">"Recents"</div>
            </Show>
        </div>
    }
}

/// The column's search box: opens the command palette (sessions, tools, actions).
#[component]
pub fn ColumnSearch() -> impl IntoView {
    view! {
        <button class="col-search" on:click=move |_| palette()>
            <Icon ico=Ico::Search size=14.0 />
            <span class="col-search-t">"Search"</span>
            <span class="col-search-k t-mono">{crate::state::kbd::kbd("⌘K")}</span>
        </button>
    }
}

/// The column foot: the shared status line, then Settings.
#[component]
pub fn ColumnFoot() -> impl IntoView {
    let ui = crate::state::get().ui;
    view! {
        <div class="col-foot">
            <StatusBar />
            <button class="icon-btn col-foot-gear" aria-label="Settings" on:click=move |_| ui.set_tool(Tool::Settings)>
                <Icon ico=Ico::Settings size=16.0 />
            </button>
        </div>
    }
}

/// Opens the column as a drawer over the main pane (focus layouts, a folded sidebar).
#[component]
pub fn DrawerToggle() -> impl IntoView {
    let ui = crate::state::get().ui;
    view! {
        <button
            class="icon-btn drawer-toggle"
            aria-label="Show sidebar"
            on:click=move |_| ui.list_open.update(|o| *o = !*o)
        >
            <Icon ico=Ico::PanelLeftOpen size=16.0 />
        </button>
    }
}

/// The split layout's right pane: the session checkout's changes or the terminals, the same
/// panels the Source control and Terminals tools show. A changed file opens its diff in the main
/// pane (with a way back to the conversation); a terminal opens in the pane itself.
#[component]
pub fn Aside() -> impl IntoView {
    use crate::views::panels as p;
    let ui = crate::state::get().ui;
    let tab = RwSignal::new("changes".to_owned());
    let diff = ui.aside_diff;
    // The pane's ScmPanel opens a file through the shared `diff_path` (its row's own click runs
    // first); the shell then shows that diff in the main pane over the conversation.
    let on_body_click = move |e: web_sys::MouseEvent| {
        use wasm_bindgen::JsCast;
        let in_file_row = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|el| el.closest(".pn-row.tight").ok().flatten())
            .is_some();
        if in_file_row {
            diff.set(ui.diff_path.get_untracked());
        }
    };
    // Terminals open inside the pane: the list, or the open terminal with a way back to it.
    let term = RwSignal::new(None::<String>);
    // A terminal row (not its kill button) opens through the shared `terminal_id`, which may
    // already hold that id; a new terminal sets it once created (the effect below).
    let on_terms_click = move |e: web_sys::MouseEvent| {
        use wasm_bindgen::JsCast;
        let el = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok());
        let row = el.as_ref().is_some_and(|el| {
            el.closest(".pn-row").ok().flatten().is_some()
                && el.closest("button").ok().flatten().is_none()
        });
        if row && tab.get_untracked() == "terminals" {
            if let Some(id) = ui.terminal_id.get_untracked() {
                term.set(Some(id));
            }
        }
    };
    // Opening a session (another one, or its row again) returns to its conversation.
    Effect::new(move |prev: Option<(Option<String>, u64)>| {
        let now = (ui.selected.get(), ui.reopened.get());
        if prev.is_some() && prev.as_ref() != Some(&now) {
            diff.set(None);
        }
        now
    });
    on_cleanup(move || diff.set(None));
    Effect::new(move |prev: Option<Option<String>>| {
        let id = ui.terminal_id.get();
        if prev.is_some() && prev.as_ref() != Some(&id) && tab.get_untracked() == "terminals" {
            term.set(id.clone());
        }
        id
    });
    view! {
        <div class="aside">
            <div class="aside-head">
                <crate::components::Seg
                    options=vec![
                        ("changes".to_owned(), "Changes".to_owned()),
                        ("terminals".to_owned(), "Terminals".to_owned()),
                    ]
                    value=Signal::derive(move || tab.get())
                    on_change=Callback::new(move |v: String| tab.set(v))
                />
            </div>
            <div class="aside-body" on:click=move |e: web_sys::MouseEvent| { on_body_click(e.clone()); on_terms_click(e); }>
                {move || {
                    if tab.get() != "terminals" {
                        return view! { <p::scm::ScmPanel /> }.into_any();
                    }
                    match term.get() {
                        Some(id) => {
                            let back = Callback::new(move |_| {
                                term.set(None);
                                ui.terminal_id.set(None);
                            });
                            view! {
                                <div class="aside-term">
                                    <p::terminals::TerminalDetail id=id on_back=Some(back) />
                                </div>
                            }
                            .into_any()
                        }
                        None => view! { <p::terminals::TerminalsPanel /> }.into_any(),
                    }
                }}
            </div>
        </div>
    }
}

/// Over a diff the split pane opened: back to the session's conversation.
#[component]
pub fn AsideReturn() -> impl IntoView {
    let ui = crate::state::get().ui;
    view! {
        <button
            class="aside-return"
            on:click=move |_| {
                ui.aside_diff.set(None);
                ui.open_diff(None);
            }
        >
            <Icon ico=Ico::ArrowLeft size=14.0 />
            <span>"Back to conversation"</span>
        </button>
    }
}

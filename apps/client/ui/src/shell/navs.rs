//! The tool switchers of the layouts without a rail or sidebar, and the session tabs: tools along
//! the top (`nav: top`), a floating dock (`nav: dock`), the column's tool menu (`nav: palette`)
//! and recent sessions as tabs (`sessions: tabs`). Each lists the tools the rail lists, in the
//! user's order, and switches through `Ui::pick_tool`.

use leptos::html;
use leptos::prelude::*;

use super::tools::{badge, group_name, meta, name, shown_groups, work_ring};
use crate::components::{Floating, Ico, Icon, Logo, StatusGlyph};
use crate::state::{bucket_of, AppState, Session, Tool};

/// The shown tools by group, as ids so a badge change doesn't rebuild the bar.
fn groups(app: AppState) -> Memo<[Vec<Tool>; 3]> {
    Memo::new(move |_| shown_groups(&app).map(|g| g.into_iter().map(|t| t.id).collect()))
}

/// Opens a tool. Where its list is a drawer, a second press on the open tool puts the drawer away.
fn pick(app: AppState, tool: Tool) {
    let ui = app.ui;
    if ui.tool.get_untracked() == tool && ui.list_open.get_untracked() {
        ui.pick_tool(tool);
        ui.list_open.set(false);
    } else {
        ui.pick_tool(tool);
    }
}

/// A tool's icon with its badge, and its name where the bar shows names.
#[component]
fn NavItem(tool: Tool, #[prop(optional)] named: bool) -> impl IntoView {
    let app = crate::state::get();
    let on = Memo::new(move |_| app.ui.tool.get() == tool);
    view! {
        <button
            class="nv-item"
            class:on=move || on.get()
            class:named=named
            data-tool=tool.id()
            title=move || name(tool)
            aria-label=move || name(tool)
            aria-current=move || on.get().then_some("page")
            on:click=move |_| pick(app, tool)
        >
            <span class="nv-ico">
                <Icon ico=meta(tool).icon size=17.0 />
                {work_ring(tool)}
                {move || badge(&app, tool).map(|n| view! { <span class="badge">{n}</span> })}
            </span>
            {named.then(|| view! { <span class="nv-t">{move || name(tool)}</span> })}
        </button>
    }
}

fn new_session() {
    crate::state::get().ui.set_new_session(true, None);
}

/// Tools along the top of the window.
#[component]
pub fn TopNav() -> impl IntoView {
    let app = crate::state::get();
    let groups = groups(app);
    let items = move |g: usize, named: bool| {
        move || {
            groups.with(|all| {
                all[g]
                    .iter()
                    .map(|t| view! { <NavItem tool=*t named=named /> })
                    .collect_view()
            })
        }
    };
    view! {
        <nav class="nv-top" aria-label="Tools">
            <span class="nv-logo">
                <Logo size=20.0 motion=Signal::derive(move || app.prefs.text("logoMotion")) />
            </span>
            <div class="nv-scroll">
                {items(0, true)}
                <span class="nv-sep"></span>
                {items(1, false)}
            </div>
            <span class="spacer"></span>
            <button class="nv-item" aria-label="New session" title="New session" on:click=move |_| new_session()>
                <span class="nv-ico"><Icon ico=Ico::Plus size=17.0 /></span>
            </button>
            {items(2, false)}
        </nav>
    }
}

/// Tools in a floating dock under the main pane.
#[component]
pub fn Dock() -> impl IntoView {
    let app = crate::state::get();
    let groups = groups(app);
    let items = move |g: usize| {
        move || {
            groups.with(|all| {
                all[g]
                    .iter()
                    .map(|t| view! { <NavItem tool=*t /> })
                    .collect_view()
            })
        }
    };
    view! {
        <div class="nv-dock-slot">
            <nav class="nv-dock" aria-label="Tools">
                <button class="nv-item nv-new" aria-label="New session" title="New session" on:click=move |_| new_session()>
                    <span class="nv-ico"><Icon ico=Ico::Plus size=17.0 /></span>
                </button>
                {items(0)}
                <span class="nv-sep"></span>
                {items(1)}
                <span class="nv-sep"></span>
                {items(2)}
            </nav>
        </div>
    }
}

/// The column's head where the layout has no other tool switcher: the open tool, dropping a menu
/// of all of them, and New session.
#[component]
pub fn ToolSwitch() -> impl IntoView {
    let app = crate::state::get();
    let groups = groups(app);
    let open = RwSignal::new(false);
    let close = Callback::new(move |_| open.set(false));
    let current = Memo::new(move |_| app.ui.tool.get());
    view! {
        <div class="nv-switch">
            <div class="nv-switch-wrap">
                <button
                    class="nv-switch-btn"
                    aria-haspopup="menu"
                    aria-expanded=move || open.get().to_string()
                    on:click=move |_| open.update(|o| *o = !*o)
                >
                    {move || view! { <Icon ico=meta(current.get()).icon size=16.0 /> }}
                    <span class="nv-switch-t">{move || name(current.get())}</span>
                    <Icon ico=Ico::ChevronDown size=13.0 />
                </button>
                <Floating open=open on_close=close class="menu nv-switch-menu">
                    {move || groups.get().into_iter().enumerate().map(|(g, tools)| view! {
                        <div class="t-label nv-switch-g">{move || group_name(g)}</div>
                        {tools.into_iter().map(|t| view! {
                            <button
                                class="menu-item"
                                class:on=move || current.get() == t
                                role="menuitem"
                                on:click=move |_| { close.run(()); app.ui.pick_tool(t); }
                            >
                                <Icon ico=meta(t).icon size=15.0 />
                                <span class="menu-label">{move || name(t)}</span>
                                {move || badge(&app, t).map(|n| view! { <span class="snav-badge t-mono">{n}</span> })}
                            </button>
                        }).collect_view()}
                    }).collect_view()}
                </Floating>
            </div>
            <button class="icon-btn" aria-label="New session" title="New session" on:click=move |_| new_session()>
                <Icon ico=Ico::Plus size=16.0 />
            </button>
        </div>
    }
}

/// Most tabs shown; the drawer has every session.
const MAX_TABS: usize = 12;

/// The sessions that get a tab: the most recent of `all` (newest first), and `open` wherever it
/// comes. Ordered by when they were created, so a tab stays put while its session works.
fn tabbed(all: &[Session], open: Option<&str>) -> Vec<Session> {
    let mut tabs: Vec<Session> = all.iter().take(MAX_TABS).cloned().collect();
    if let Some(id) = open.filter(|id| tabs.iter().all(|s| s.agent.id != *id)) {
        if let Some(s) = all.iter().find(|s| s.agent.id == id) {
            tabs.pop();
            tabs.push(s.clone());
        }
    }
    tabs.sort_by(|a, b| {
        (&b.agent.created_at, &b.agent.id).cmp(&(&a.agent.created_at, &a.agent.id))
    });
    tabs
}

/// Recent sessions as tabs over the main pane, with the full list and New session beside them.
#[component]
pub fn SessionTabs() -> impl IntoView {
    let app = crate::state::get();
    let ui = app.ui;
    let tabs = Memo::new(move |_| {
        let mut all = crate::state::plugin_sessions::listed(app.active_host().as_deref());
        all.sort_by(|a, b| b.agent.updated_at.cmp(&a.agent.updated_at));
        tabbed(&all, ui.selected.get().as_deref())
    });
    let ids =
        Memo::new(move |_| tabs.with(|t| t.iter().map(|s| s.agent.id.clone()).collect::<Vec<_>>()));
    let strip = NodeRef::<html::Div>::new();
    // Keeps the open session's tab in view.
    Effect::new(move |_| {
        ids.track();
        ui.selected.track();
        request_animation_frame(move || {
            use wasm_bindgen::JsCast;
            let Some(strip) = strip.try_get_untracked().flatten() else {
                return;
            };
            let tab = strip
                .query_selector(".st-tab.on")
                .ok()
                .flatten()
                .and_then(|t| t.dyn_into::<web_sys::HtmlElement>().ok());
            if let Some(tab) = tab {
                let (at, w) = (tab.offset_left() - strip.offset_left(), tab.offset_width());
                if at < strip.scroll_left() {
                    strip.set_scroll_left(at);
                } else if at + w > strip.scroll_left() + strip.client_width() {
                    strip.set_scroll_left(at + w - strip.client_width());
                }
            }
        });
    });
    view! {
        <div class="st">
            <button
                class="icon-btn st-all"
                aria-label="All sessions"
                title="All sessions"
                aria-expanded=move || ui.list_open.get().to_string()
                on:click=move |_| {
                    if ui.list_open.get_untracked() {
                        ui.list_open.set(false);
                    } else {
                        ui.set_tool(Tool::Sessions);
                    }
                }
            >
                <Icon ico=Ico::Layers size=15.0 />
            </button>
            <div class="st-strip" node_ref=strip>
                <For each=move || ids.get() key=String::clone children=move |id| {
                    let key = StoredValue::new(id);
                    let session = Memo::new(move |_| {
                        tabs.with(|t| key.with_value(|k| t.iter().find(|s| s.agent.id == *k).cloned()))
                    });
                    let title = move || session.with(|s| s.as_ref().map(|s| s.agent.title_or_untitled()));
                    let on = move || {
                        key.with_value(|k| ui.selected.with(|s| s.as_ref() == Some(k)))
                            && (ui.tool.get().is_chat_tool() || ui.in_plugin().is_some())
                    };
                    view! {
                        <button
                            class="st-tab"
                            class:on=on
                            title=title
                            aria-current=move || on().then_some("page")
                            on:click=move |_| ui.open_chat(key.get_value())
                        >
                            {move || session.with(|s| s.as_ref().map(|s| bucket_of(&s.agent)))
                                .map(|b| view! { <StatusGlyph bucket=b size=7.0 /> })}
                            <span class="st-t">{title}</span>
                        </button>
                    }
                } />
            </div>
            <button class="icon-btn" aria-label="New session" title="New session" on:click=move |_| new_session()>
                <Icon ico=Ico::Plus size=15.0 />
            </button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn session(n: usize) -> Session {
        let a = json!({"id": format!("s{n}"), "provider": "claude", "cwd": "/x", "status": "idle",
            "createdAt": format!("2026-12-{:02}", n + 1), "updatedAt": "t"});
        Session::from_entry(&a, None).unwrap()
    }

    #[test]
    fn the_open_session_always_has_a_tab_and_tabs_keep_creation_order() {
        let all: Vec<Session> = (0..20).map(session).collect();
        let ids = |v: Vec<Session>| v.into_iter().map(|s| s.agent.id).collect::<Vec<_>>();
        let t = ids(tabbed(&all, Some("s19")));
        assert_eq!(t.len(), MAX_TABS);
        assert_eq!(t[0], "s19");
        let mut shuffled = all[..5].to_vec();
        shuffled.reverse();
        assert_eq!(ids(tabbed(&all[..5], None)), ids(tabbed(&shuffled, None)));
        assert_eq!(tabbed(&[], Some("gone")).len(), 0);
    }
}

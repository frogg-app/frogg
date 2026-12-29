//! Phone bottom tabs (ui-next `PhoneTabs.tsx`): five tools plus More, one chamfered pill gliding
//! between them; More opens every tool as a full-screen grouped menu sliding in from the right.

use leptos::html;
use leptos::prelude::*;

use super::tools::{badge, group_name, name, shown_groups};
use crate::components::glide::{glide_style, use_glide};
use crate::components::{Ico, Icon, ListRow};
use crate::state::Tool;

/// (tool, icon, string key)
const TABS: [(Option<Tool>, Ico, &str); 6] = [
    (Some(Tool::Sessions), Ico::Layers, "tool.sessions"),
    (Some(Tool::Search), Ico::Search, "tool.search"),
    (Some(Tool::Scm), Ico::FolderGit2, "tabs.source"),
    (Some(Tool::Inbox), Ico::Bell, "tool.inbox"),
    (Some(Tool::Settings), Ico::Settings, "tool.settings"),
    (None, Ico::Menu, "tabs.more"),
];

#[component]
pub fn PhoneTabs() -> impl IntoView {
    let app = crate::state::get();
    let more = RwSignal::new(false);
    let in_tabs = move || {
        let t = app.ui.tool.get();
        TABS.iter().any(|(id, _, _)| *id == Some(t))
    };
    let active = Signal::derive(move || {
        if more.get() || !in_tabs() {
            "more".to_owned()
        } else {
            app.ui.tool.get().id().to_owned()
        }
    });
    let bar = NodeRef::<html::Div>::new();
    let (rect, animate) = use_glide(bar, active, Signal::derive(|| 0));
    let pick = move |id: Option<Tool>| match id {
        None => more.update(|m| *m = !*m),
        Some(t) => {
            more.set(false);
            app.ui.pick_tool(t);
        }
    };
    view! {
        <Show when=move || more.get()>
            <ToolMenu on_pick=Callback::new(move |t: Tool| pick(Some(t))) on_close=Callback::new(move |_| more.set(false)) />
        </Show>
        <div class="tabs" node_ref=bar>
            <div class="tab-pill cut" style=move || glide_style(rect.get(), animate.get())></div>
            {TABS
                .iter()
                .map(|(id, ico, label)| {
                    let id = *id;
                    let label: &'static str = label;
                    let key = id.map(|t| t.id()).unwrap_or("more");
                    let on = move || active.get() == key;
                    view! {
                        <button class="tab" class:on=on data-glide=key on:click=move |_| pick(id)>
                            <Icon ico=*ico size=18.0 />
                            <span class="tab-l">{move || crate::i18n::t(label)}</span>
                            // More carries the badge of the one tool in it that has one.
                            {move || badge(&app, id.unwrap_or(Tool::Plugins)).map(|n| view! { <span class="badge tab-badge">{n}</span> })}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

#[component]
fn ToolMenu(on_pick: Callback<Tool>, on_close: Callback<()>) -> impl IntoView {
    let app = crate::state::get();
    view! {
        <div class="tool-menu">
            <div class="tool-menu-head">
                <span class="t-display tool-menu-title">{move || crate::i18n::t("menu.all_tools")}</span>
                <button class="icon-btn" aria-label=move || crate::i18n::t("menu.close") on:click=move |_| on_close.run(())>
                    <Icon ico=Ico::X size=20.0 />
                </button>
            </div>
            <div class="tool-menu-body">
                {move || {
                    shown_groups(&app)
                        .into_iter()
                        .enumerate()
                        .map(|(i, g)| {
                            view! {
                                <div class="tm-group">
                                    <span class="t-label tm-group-t">{move || group_name(i)}</span>
                                    {g
                                        .into_iter()
                                        .map(|m| {
                                            let id = m.id;
                                            let ico = m.icon;
                                            view! {
                                                <ListRow
                                                    class="tm-row cut"
                                                    selected=Signal::derive(move || app.ui.tool.get() == id)
                                                    lead=ViewFn::from(move || view! {
                                                        <Icon ico=ico size=18.0 />
                                                        {super::tools::work_ring(id)}
                                                    })
                                                    lead_class="tm-icon cut"
                                                    title=ViewFn::from(move || name(id))
                                                    title_class="tm-label"
                                                    trail=ViewFn::from(move || view! {
                                                        {move || badge(&app, id).map(|n| view! { <span class="badge">{n}</span> })}
                                                        <Icon ico=Ico::ChevronRight size=16.0 class="tm-chev" />
                                                    })
                                                    on_press=Callback::new(move |_| on_pick.run(id))
                                                />
                                            }
                                        })
                                        .collect_view()}
                                </div>
                            }
                        })
                        .collect_view()
                }}
            </div>
        </div>
    }
}

//! Session header chip for the Frogg Development plugin (see `state::devserver`): start the
//! session worktree's dev script on the daemon, watch it boot, open it, read its logs in the
//! terminal pane, and stop it.

use leptos::prelude::*;

use crate::components::{Ico, Icon, Menu, MenuItem};
use crate::state::devserver;

#[component]
pub fn DevServerChip(session: Memo<Option<crate::state::Session>>) -> impl IntoView {
    let d = devserver::get();
    let menu = RwSignal::new(false);
    let ids = move || {
        session
            .get()
            .map(|s| (s.agent.id.clone(), s.agent.title_or_untitled()))
    };
    let server = move || ids().and_then(|(id, t)| d.for_session(&id, &t));
    let open_logs = move |tid: Option<String>| {
        if let Some(tid) = tid {
            let ui = crate::state::get().ui;
            ui.set_tool(crate::state::ui::Tool::Terminals);
            ui.open_terminal(Some(tid));
        }
    };
    move || {
        if !d.enabled.get() {
            return None;
        }
        let (id, _) = ids()?;
        Some(match server() {
            None => {
                if !d.available(&id) {
                    return None;
                }
                let id2 = id.clone();
                view! {
                    <button class="dev-chip" title="Start this session's dev server" on:click=move |_| d.start(id2.clone())>
                        <Icon ico=Ico::Play size=11.0 />
                        <span>"Dev server"</span>
                    </button>
                }
                .into_any()
            }
            Some(srv) if srv.status == "failed" => {
                let title = srv
                    .error
                    .clone()
                    .unwrap_or_else(|| "The dev server stopped with an error".into());
                let tid = srv.terminal_id.clone();
                let ws = srv.workspace.clone();
                let id2 = id.clone();
                let mut items = vec![MenuItem::new("Start again", move || {
                    d.dismiss(&ws);
                    d.start(id2.clone());
                })
                .icon(Ico::Play)];
                if tid.is_some() {
                    items.push(
                        MenuItem::new("Show logs", move || open_logs(tid.clone()))
                            .icon(Ico::Terminal),
                    );
                }
                view! {
                    <span class="dev-chip failed" title=title>
                        <span class="dev-dot"></span>
                        <span>"Dev server failed"</span>
                        <button class="dev-more" aria-label="Dev server actions" on:click=move |_| menu.update(|m| *m = !*m)>
                            <Icon ico=Ico::ChevronDown size=11.0 />
                        </button>
                        <Menu open=menu on_close=Callback::new(move |_| menu.set(false)) items=items align_right=true />
                    </span>
                }
                .into_any()
            }
            Some(srv) if srv.status == "booting" => {
                let tid = srv.terminal_id.clone();
                view! {
                    <button class="dev-chip booting" title="Show logs" on:click=move |_| open_logs(tid.clone())>
                        <span class="dev-dot"></span>"Booting dev server…"
                    </button>
                }
                .into_any()
            }
            Some(srv) => {
                let url = srv.url.clone();
                let open_url = url.clone();
                let copy_url = url.clone();
                let tid = srv.terminal_id.clone();
                let mut items = Vec::new();
                if !url.is_empty() {
                    items.push(
                        MenuItem::new("Open", move || {
                            if let Some(w) = web_sys::window() {
                                let _ = w.open_with_url_and_target(&open_url, "_blank");
                            }
                        })
                        .icon(Ico::ExternalLink),
                    );
                    items.push(
                        MenuItem::new("Copy link", move || {
                            if let Some(w) = web_sys::window() {
                                let _ = w.navigator().clipboard().write_text(&copy_url);
                            }
                        })
                        .icon(Ico::Copy),
                    );
                }
                if tid.is_some() {
                    items.push(
                        MenuItem::new("Show logs", move || open_logs(tid.clone()))
                            .icon(Ico::Terminal),
                    );
                }
                if !srv.by_agent {
                    let srv2 = srv.clone();
                    items.push(
                        MenuItem::new("Stop", move || d.stop(&srv2))
                            .icon(Ico::Square)
                            .danger(),
                    );
                }
                view! {
                    <span class="dev-chip running">
                        <span class="dev-dot"></span>
                        <a href=url.clone() target="_blank" rel="noopener" title=url.clone()>"Dev server"</a>
                        {srv.by_agent.then(|| view! { <span class="dev-by">"by agent"</span> })}
                        <button class="dev-more" aria-label="Dev server actions" on:click=move |_| menu.update(|m| *m = !*m)>
                            <Icon ico=Ico::ChevronDown size=11.0 />
                        </button>
                        <Menu open=menu on_close=Callback::new(move |_| menu.set(false)) items=items align_right=true />
                    </span>
                }
                .into_any()
            }
        })
    }
}

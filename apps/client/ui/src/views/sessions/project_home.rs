//! A project's home: what the main pane shows when the session list is scoped to a project and no
//! session is open. Every tool works here without a session or a provider: files, terminals,
//! source control and scripts all point at the project's root; New session is one action of many.

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::menus::{self as menus_mod, At, PopMenu};
use super::menus::{is_chat, project_id_of};
use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::i18n::{t as tr, t_with};
use crate::state::checkout::online;
use crate::state::files::{self, Listing};
use crate::state::plugin_sessions;
use crate::state::projects::{self, Project};
use crate::state::sessions::paths;
use crate::state::{scm, terminals, Tool};

/// Runs a project action: a session, a terminal, or a tool pointed at the project's root.
#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    NewSession,
    NewTerminal,
    Files,
    Scm,
    Scripts,
}

pub fn run(act: Act, p: &Project) {
    let ui = crate::state::get().ui;
    // Focus the project first: the tools follow the focused project's root.
    if crate::state::sessions::get().scope.get_untracked() != p.project_id
        || ui.selected.get_untracked().is_some()
    {
        ui.open_project(p.project_id.clone());
    }
    match act {
        Act::NewSession => ui.new_session_in(p.project_id.clone()),
        Act::Files => {
            files::store().browse.set(None);
            ui.set_tool(Tool::Files);
        }
        Act::Scm => ui.set_tool(Tool::Scm),
        Act::Scripts => {
            ui.set_tool(Tool::Settings);
            ui.open_settings(Some("scripts".into()));
        }
        Act::NewTerminal => {
            let root = p.project_root_path.clone();
            spawn_local(async move {
                if let Some(id) = terminals::store().create(root).await {
                    ui.open_session_terminal(Some(id));
                }
            });
        }
    }
}

#[component]
pub fn ProjectHome(id: String) -> impl IntoView {
    let app = crate::state::get();
    let d = projects::get();
    let id2 = id.clone();
    let project = Memo::new(move |_| projects::project(&id2));
    let root = Memo::new(move |_| project.get().map(|p| p.project_root_path));
    let f = files::store();
    let s = scm::store();
    let t = terminals::store();
    Effect::new(move |_| {
        if let (Some(r), true) = (root.get(), online()) {
            f.browse.set(None);
            f.set_root(r.clone());
            s.watch(r.clone());
            t.watch(vec![r.clone()], Some(r));
        }
    });
    let id3 = id.clone();
    // The project's sessions, and how many more a plugin started and the list hides.
    let sessions = Memo::new(move |_| {
        let host = app.active_host().unwrap_or_default();
        let (hidden, own): (Vec<_>, Vec<_>) = app
            .sessions()
            .into_iter()
            .filter(|s| !is_chat(s, &d) && project_id_of(s, &d).as_deref() == Some(id3.as_str()))
            .partition(|s| plugin_sessions::is_hidden(&host, &s.agent.id));
        (own, hidden.len())
    });
    let host = move || {
        app.hosts
            .active()
            .map(|h| h.name)
            .or_else(|| app.conn.active_link().server_name)
            .unwrap_or_else(|| "host".into())
    };
    let go = move |a: Act| {
        if let Some(p) = project.get_untracked() {
            run(a, &p);
        }
    };
    let act = move |a: Act| Callback::new(move |_: ()| go(a));
    let more_at = RwSignal::new(None::<At>);
    let more = Signal::derive(move || {
        project
            .get()
            .map(|p| super::project_sheets::project_menu(&p, false))
            .unwrap_or_default()
    });
    let top = Memo::new(move |_| {
        f.dirs.with(|d| match d.get(".") {
            Some(Listing::Entries(e)) => {
                let mut e = e.clone();
                files::sort_entries(&mut e);
                Some(Ok(e))
            }
            Some(Listing::Error(e)) => Some(Err(e.clone())),
            _ => None,
        })
    });
    let terms = Memo::new(move |_| {
        root.get()
            .and_then(|r| t.groups.with(|g| g.get(&r).cloned()))
            .unwrap_or_default()
    });
    let status = Memo::new(move |_| s.status.get().filter(|_| s.cwd.get() == root.get()));
    let changed = Memo::new(move |_| s.files.with(|f| f.as_ref().map(Vec::len)));

    view! {
        <div class="home phome">
            {move || project.get().map(|p| {
                let name = p.name();
                let eyebrow = {
                    let r = paths::tilde(&p.project_root_path);
                    move || {
                        let mut parts = vec![format!("{} · {}:{r}", tr("proj.eyebrow"), host())];
                        if let Some(b) = status.get().and_then(|s| s.current_branch) {
                            parts.push(b);
                        }
                        parts.join(" · ")
                    }
                };
                view! {
                    <div class="home-head phome-head">
                        <span class="t-label">{eyebrow}</span>
                        <span class="t-display home-title">{name}</span>
                        <div class="phome-actions">
                            <Button label=Signal::derive(|| tr("proj.new_session").to_owned()) kind=ButtonKind::Primary icon=Ico::Plus on_press=act(Act::NewSession) />
                            <Button label=Signal::derive(|| tr("proj.files").to_owned()) icon=Ico::Files on_press=act(Act::Files) />
                            <Button label=Signal::derive(|| tr("proj.new_terminal").to_owned()) icon=Ico::SquareTerminal on_press=act(Act::NewTerminal) />
                            <Button label=Signal::derive(|| tr("proj.scm").to_owned()) icon=Ico::GitBranch on_press=act(Act::Scm) />
                            <Button label=Signal::derive(|| tr("proj.scripts").to_owned()) icon=Ico::Play on_press=act(Act::Scripts) />
                            <button
                                class="icon-btn phome-more"
                                aria-label=move || tr("proj.more")
                                title=move || tr("proj.more")
                                on:click=move |ev| more_at.set(Some(menus_mod::below(&ev, true, 240.0)))
                            >
                                <Icon ico=Ico::MoreHorizontal size=15.0 />
                            </button>
                            <PopMenu at=more_at entries=more width=240.0 />
                        </div>
                    </div>
                }
            })}
            <div class="home-body phome-body" class:phone=move || app.viewport.phone()>
                <div class="phome-grid">
                    <button class="phome-card cut flip" style="--c:12px" on:click=move |_| go(Act::Files)>
                        <span class="phome-card-h"><Icon ico=Ico::Files size=15.0 class="cyan2" /><span class="t-label">{move || tr("proj.files")}</span></span>
                        <div class="phome-files">
                            {move || match top.get() {
                                None => view! { <span class="phome-faint">{tr("proj.loading")}</span> }.into_any(),
                                Some(Err(e)) => view! { <span class="phome-faint">{e}</span> }.into_any(),
                                Some(Ok(list)) if list.is_empty() => view! { <span class="phome-faint">{tr("proj.empty_folder")}</span> }.into_any(),
                                Some(Ok(list)) => list.into_iter().take(8).map(|e| {
                                    let dir = e.is_dir();
                                    view! {
                                        <span class="phome-file t-mono">
                                            <Icon ico=if dir { Ico::Folder } else { Ico::File } size=13.0 class=if dir { "amber" } else { "faint" } />
                                            {e.name}
                                        </span>
                                    }
                                }).collect_view().into_any(),
                            }}
                        </div>
                    </button>
                    <button class="phome-card cut flip" style="--c:12px" on:click=move |_| go(Act::NewTerminal)>
                        <span class="phome-card-h"><Icon ico=Ico::SquareTerminal size=15.0 class="cyan2" /><span class="t-label">{move || tr("tool.terminals")}</span></span>
                        {move || {
                            let list = terms.get();
                            if list.is_empty() {
                                view! { <span class="phome-faint">{tr("proj.no_terminals")}</span> }.into_any()
                            } else {
                                list.into_iter().map(|x| {
                                    let tid = x.id.clone();
                                    view! {
                                        <span class="phome-file t-mono" on:click=move |ev| {
                                            ev.stop_propagation();
                                            app.ui.open_session_terminal(Some(tid.clone()));
                                        }>
                                            <Icon ico=Ico::Terminal size=13.0 class="mint" />{x.label()}
                                        </span>
                                    }
                                }).collect_view().into_any()
                            }
                        }}
                    </button>
                    <button class="phome-card cut flip" style="--c:12px" on:click=move |_| go(Act::Scm)>
                        <span class="phome-card-h"><Icon ico=Ico::GitBranch size=15.0 class="cyan2" /><span class="t-label">{move || tr("proj.scm")}</span></span>
                        {move || match status.get() {
                            None => view! { <span class="phome-faint">{tr("proj.checking")}</span> }.into_any(),
                            Some(st) if !st.is_git => view! { <span class="phome-faint">{tr("proj.not_git")}</span> }.into_any(),
                            Some(st) => {
                                let n = changed.get().unwrap_or(0);
                                let ab = st.ahead_behind.map(|a| format!(" · ↑{} ↓{}", a.ahead, a.behind)).unwrap_or_default();
                                view! {
                                    <span class="phome-scm t-mono">
                                        {st.current_branch.unwrap_or_else(|| tr("proj.detached").into())}
                                        <span class="phome-faint">{format!(" · {}{ab}", t_with("proj.changed", &[("n", &n.to_string())]))}</span>
                                    </span>
                                }.into_any()
                            }
                        }}
                    </button>
                    <div class="phome-card cut flip" style="--c:12px">
                        <span class="phome-card-h"><Icon ico=Ico::MessageSquare size=15.0 class="cyan2" /><span class="t-label">{move || tr("tool.sessions")}</span></span>
                        {move || {
                            let (list, hidden) = sessions.get();
                            if list.is_empty() {
                                view! {
                                    <span class="phome-none">
                                        <span class="phome-faint">{if hidden > 0 { super::hidden_text(hidden) } else { tr("proj.none_yet").to_owned() }}</span>
                                        <Button label=Signal::derive(|| tr("proj.start_one").to_owned()) icon=Ico::Plus on_press=act(Act::NewSession) />
                                    </span>
                                }.into_any()
                            } else {
                                list.into_iter().take(6).map(|s| {
                                    let sid = s.agent.id.clone();
                                    let title = s.agent.title.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| tr("proj.untitled").into());
                                    view! {
                                        <button class="phome-file" on:click=move |_| app.ui.open_chat(sid.clone())>
                                            <Icon ico=Ico::MessageSquare size=13.0 class="faint" />{title}
                                        </button>
                                    }
                                }).collect_view().into_any()
                            }
                        }}
                    </div>
                </div>
            </div>
        </div>
    }
}

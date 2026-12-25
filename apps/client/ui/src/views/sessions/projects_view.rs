//! The Projects tool: every project on the host as a card (name, host:path, branch and changes,
//! sessions and whether any is working, terminals, last activity) with its quick actions. Works
//! with no providers: nothing here needs an agent. A card opens the project's home.

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::menus::{self, is_chat, project_id_of, At, PopMenu};
use super::project_home::{run, Act};
use super::project_sheets;
use super::ProjectAvatar;
use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::i18n::{t as tr, t_with};
use crate::shell::panel_head::PanelHead;
use crate::state::fleet;
use crate::state::plugin_sessions;
use crate::state::projects::{self, local, Project};
use crate::state::scm::Status;
use crate::state::sessions::{self as list, ago, paths, SessionExt, Sheet};
use crate::state::terminals;
use crate::state::{bucket_of, Bucket};
use std::collections::HashMap;

/// One card's figures, derived from the sessions and workspaces the host already sent.
#[derive(Clone, PartialEq)]
struct Card {
    project: Project,
    /// The project's host when it is not the active one ("All hosts").
    host: Option<String>,
    sessions: usize,
    working: usize,
    needs: bool,
    branch: Option<String>,
    is_git: bool,
    dirty: bool,
    adds: u64,
    dels: u64,
    last: Option<String>,
}

/// The Projects tool: the cards, or one project's own view when a card was opened.
#[component]
pub fn ProjectsTool() -> impl IntoView {
    let ui = crate::state::get().ui;
    let open = Memo::new(move |_| ui.project_view.get());
    move || match open.get() {
        Some(id) => view! {
            <div class="fill pj-view">
                <div class="pj-view-bar">
                    <button
                        class="icon-btn"
                        aria-label=move || tr("tool.projects")
                        title=move || tr("tool.projects")
                        on:click=move |_| ui.project_view.set(None)
                    >
                        <Icon ico=Ico::ArrowLeft size=15.0 />
                    </button>
                    <span class="t-label">{move || tr("tool.projects")}</span>
                </div>
                <super::project_home::ProjectHome id=id />
            </div>
        }
        .into_any(),
        None => view! { <ProjectsPanel /> }.into_any(),
    }
}

#[component]
pub fn ProjectsPanel() -> impl IntoView {
    let app = crate::state::get();
    let d = projects::get();
    let t = terminals::store();
    let q = RwSignal::new(String::new());
    // Each root's Git status, fetched once per root (a project with no sessions has no checkout
    // on record, so the branch comes from here).
    let git = RwSignal::new(HashMap::<String, Status>::new());

    let visible = Memo::new(move |_| {
        let host = app.active_host();
        d.projects.with(|ps| local::visible(host.as_deref(), ps))
    });
    // Terminal counts follow each project's root.
    Effect::new(move |_| {
        let roots: Vec<String> = visible
            .get()
            .into_iter()
            .map(|p| p.project_root_path)
            .filter(|r| !r.is_empty())
            .collect();
        if crate::state::checkout::online() && !roots.is_empty() {
            t.watch(roots.clone(), None);
            let Ok(c) = projects::need() else { return };
            for r in roots {
                if git.with_untracked(|g| g.contains_key(&r)) {
                    continue;
                }
                let c = c.clone();
                spawn_local(async move {
                    if let Ok(v) = c.get_checkout_status(&r).await {
                        let st: Status = serde_json::from_value(v).unwrap_or_default();
                        git.update(|g| {
                            g.insert(r, st);
                        });
                    }
                });
            }
        }
    });
    let cards = Memo::new(move |_| {
        let sessions = plugin_sessions::listed(app.active_host().as_deref());
        let ws = d.workspaces.get();
        let gs = git.get();
        visible
            .get()
            .into_iter()
            .map(|p| {
                let mine: Vec<_> = sessions
                    .iter()
                    .filter(|s| {
                        !is_chat(s, &d)
                            && project_id_of(s, &d).as_deref() == Some(p.project_id.as_str())
                    })
                    .collect();
                let (adds, dels) = ws
                    .values()
                    .filter(|w| w.project_id.as_deref() == Some(p.project_id.as_str()))
                    .filter_map(|w| w.diff_stat)
                    .fold((0, 0), |(a, r), s| (a + s.additions, r + s.deletions));
                let newest = mine
                    .iter()
                    .max_by(|a, b| a.agent.updated_at.cmp(&b.agent.updated_at));
                let st = gs.get(&p.project_root_path);
                Card {
                    is_git: st.map(|s| s.is_git).unwrap_or_else(|| p.is_git()),
                    dirty: st.is_some_and(|s| s.is_dirty),
                    sessions: mine.len(),
                    working: mine
                        .iter()
                        .filter(|s| bucket_of(&s.agent) == Bucket::Working)
                        .count(),
                    needs: mine
                        .iter()
                        .any(|s| s.agent.requires_attention == Some(true)),
                    branch: st
                        .and_then(|s| s.current_branch.clone())
                        .or_else(|| newest.and_then(|s| s.branch())),
                    last: newest.map(|s| s.agent.updated_at.clone()),
                    adds,
                    dels,
                    project: p,
                    host: None,
                }
            })
            .chain(other_cards())
            .collect::<Vec<_>>()
    });
    let shown = Memo::new(move |_| {
        let needle = q.get().trim().to_lowercase();
        cards
            .get()
            .into_iter()
            .filter(|c| {
                needle.is_empty()
                    || c.project.name().to_lowercase().contains(&needle)
                    || c.project.project_root_path.to_lowercase().contains(&needle)
            })
            .collect::<Vec<_>>()
    });
    let host_name = move || {
        app.hosts
            .active()
            .map(|h| h.name)
            .or_else(|| app.conn.active_link().server_name)
            .unwrap_or_else(|| "host".into())
    };
    let add = Callback::new(move |_: ()| list::get().open(Sheet::AddProject));

    view! {
        <div class="panel pn pj">
            <PanelHead title=tr("tool.projects") />
            <div class="pj-bar">
                <div class="pn-search-box pj-filter cut" style="--c:6px">
                    <Icon ico=Ico::Search size=13.0 class="faint" />
                    <input
                        class="pn-search-input"
                        placeholder=move || tr("proj.filter")
                        prop:value=move || q.get()
                        on:input=move |e| q.set(event_target_value(&e))
                    />
                </div>
                {move || (!fleet::on()).then(|| view! { <HostFilter /> })}
                <span class="spacer"></span>
                <Button label=Signal::derive(|| tr("proj.add").to_owned()) kind=ButtonKind::Primary icon=Ico::FolderPlus on_press=add />
            </div>
            <div class="panel-scroll pj-scroll">
                {move || {
                    let total = cards.with(Vec::len);
                    let list = shown.get();
                    if !d.loaded.get() && total == 0 {
                        view! { <span class="t-label pj-pad">{tr("proj.loading")}</span> }.into_any()
                    } else if total == 0 {
                        view! { <Empty host=Signal::derive(host_name) add=add /> }.into_any()
                    } else if list.is_empty() {
                        view! { <span class="faint pj-pad">{tr("proj.no_match")}</span> }.into_any()
                    } else {
                        view! {
                            <div class="pj-grid">
                                {list.into_iter().enumerate().map(|(i, c)| {
                                    let other = c.host.clone().map(|h| app.hosts.find(&h).map(|x| x.name).unwrap_or_else(|| "host".into()));
                                    let host = match other {
                                        Some(n) => Signal::derive(move || n.clone()),
                                        None => Signal::derive(host_name),
                                    };
                                    view! { <ProjectCard card=c index=i host=host /> }
                                }).collect_view()}
                            </div>
                        }.into_any()
                    }
                }}
            </div>
        </div>
    }
}

/// Host chips: the paired hosts, the active one lit. Projects belong to a host, so picking one
/// switches to it.
#[component]
fn HostFilter() -> impl IntoView {
    let app = crate::state::get();
    view! {
        <div class="pj-hosts" role="tablist" aria-label=move || tr("proj.add.host")>
            {move || {
                let active = app.active_host();
                app.hosts.hosts.get().into_iter().map(|h| {
                    let on = active.as_deref() == Some(h.id.as_str());
                    let id = h.id.clone();
                    view! {
                        <button
                            class="pj-host cut"
                            class:on=on
                            style="--c:5px"
                            role="tab"
                            aria-selected=on.to_string()
                            on:click=move |_| if !on { app.conn.activate(&id) }
                        >
                            <Icon ico=Ico::Server size=12.0 />
                            {h.name}
                        </button>
                    }
                }).collect_view()
            }}
        </div>
    }
}

#[component]
fn ProjectCard(card: Card, index: usize, host: Signal<String>) -> impl IntoView {
    let app = crate::state::get();
    let t = terminals::store();
    let p = StoredValue::new(card.project.clone());
    let root = card.project.project_root_path.clone();
    // The terminal store is the active host's; another host's card counts none.
    let mine = card.host.is_none();
    let terms = Memo::new(move |_| {
        if mine {
            t.groups.with(|g| g.get(&root).map(Vec::len).unwrap_or(0))
        } else {
            0
        }
    });
    let on_host = StoredValue::new(card.host.clone());
    let go = move |a: Act| {
        fleet::target(on_host.get_value().as_deref());
        run(a, &p.get_value())
    };
    let at = RwSignal::new(None::<At>);
    // Another host's card: its menu acts on the active host's stores, so it is left out and the
    // card's own actions switch host first.
    let elsewhere = card.host.is_some();
    let entries = Signal::derive(move || project_sheets::project_menu(&p.get_value(), false));
    let open = move |_| {
        fleet::target(on_host.get_value().as_deref());
        app.ui.open_project_view(p.get_value().project_id)
    };
    let name = card.project.name();
    let path = paths::tilde(&card.project.project_root_path);
    let state = if card.needs {
        ("pj-state needs", tr("proj.state.review").to_string())
    } else if card.working > 0 {
        (
            "pj-state working",
            t_with("proj.state.working", &[("n", &card.working.to_string())]),
        )
    } else if card.sessions > 0 {
        ("pj-state idle", tr("proj.state.idle").to_string())
    } else {
        ("pj-state none", tr("proj.state.none").to_string())
    };
    let git = card.is_git || card.branch.is_some();
    let dirty = card.dirty;
    let changes = (card.adds + card.dels > 0).then(|| (card.adds, card.dels));
    let quick = move |ico: Ico, label: &'static str, a: Act| {
        view! {
            <button
                class="icon-btn pj-q"
                aria-label=move || tr(label)
                title=move || tr(label)
                on:click=move |ev| { ev.stop_propagation(); go(a) }
            >
                <Icon ico=ico size=14.0 />
            </button>
        }
    };
    view! {
        <div
            class="pj-card cut flip"
            style=format!("--c:12px;animation-delay:calc({}ms * var(--motion))", (index.min(12)) * 28)
            role="button"
            tabindex="0"
            on:click=open
            on:contextmenu=move |ev: web_sys::MouseEvent| {
                if !elsewhere {
                    ev.prevent_default();
                    at.set(Some(super::menus::pointer(&ev)));
                }
            }
        >
            <div class="pj-head">
                <ProjectAvatar name=name.clone() small=false />
                <div class="pj-titles">
                    <span class="t-display pj-name">{name}</span>
                    <span class="t-mono pj-path">{move || format!("{}:{path}", host.get())}</span>
                </div>
                <span class=state.0>{state.1}</span>
            </div>
            <div class="pj-facts t-mono">
                <span class="pj-fact">
                    <Icon ico=Ico::GitBranch size=12.0 class=if git { "cyan2" } else { "faint" } />
                    {match (&card.branch, git) {
                        (Some(b), _) => b.clone(),
                        (None, true) => "git".into(),
                        (None, false) => tr("proj.not_repo").into(),
                    }}
                    {match changes {
                        Some((a, r)) => view! {
                            <span class="pj-diff"><span class="mint">{format!("+{a}")}</span><span class="coral">{format!("−{r}")}</span></span>
                        }.into_any(),
                        None if git && dirty => view! { <span class="pj-diff amber">{format!("· {}", tr("proj.changes"))}</span> }.into_any(),
                        None if git => view! { <span class="pj-diff faint">{format!("· {}", tr("proj.clean"))}</span> }.into_any(),
                        None => ().into_any(),
                    }}
                </span>
                <span class="pj-fact">
                    <Icon ico=Ico::MessageSquare size=12.0 class="faint" />
                    {t_with(if card.sessions == 1 { "proj.sessions_one" } else { "proj.sessions_n" }, &[("n", &card.sessions.to_string())])}
                </span>
                <span class="pj-fact">
                    <Icon ico=Ico::SquareTerminal size=12.0 class="faint" />
                    {move || { let n = terms.get(); t_with(if n == 1 { "proj.terminals_one" } else { "proj.terminals_n" }, &[("n", &n.to_string())]) }}
                </span>
                <span class="pj-fact pj-last">
                    {card.last.as_deref().map(ago).filter(|s| !s.is_empty()).map(|s| t_with("proj.active", &[("ago", &s)])).unwrap_or_else(|| tr("proj.no_activity").into())}
                </span>
            </div>
            <div class="pj-actions">
                <Button
                    label=Signal::derive(|| tr("proj.new_session").to_owned())
                    icon=Ico::Plus
                    on_press=Callback::new(move |_: ()| go(Act::NewSession))
                />
                <span class="spacer"></span>
                {quick(Ico::Files, "proj.files", Act::Files)}
                {quick(Ico::SquareTerminal, "proj.new_terminal", Act::NewTerminal)}
                {quick(Ico::GitBranch, "proj.scm", Act::Scm)}
                {(!elsewhere).then(|| view! { <button
                    class="icon-btn pj-q"
                    aria-label=move || tr("proj.more")
                    title=move || tr("proj.more")
                    on:click=move |ev| { ev.stop_propagation(); at.set(Some(menus::below(&ev, true, 220.0))) }
                >
                    <Icon ico=Ico::MoreHorizontal size=14.0 />
                </button> })}
                <PopMenu at=at entries=entries width=220.0 />
            </div>
        </div>
    }
}

#[component]
fn Empty(host: Signal<String>, add: Callback<()>) -> impl IntoView {
    view! {
        <div class="pj-empty">
            <span class="pj-empty-ico cut" style="--c:10px"><Icon ico=Ico::FolderPlus size=22.0 class="cyan2" /></span>
            <span class="t-display pj-empty-t">{move || tr("proj.empty.title")}</span>
            <span class="faint pj-empty-s">
                {move || t_with("proj.empty.body", &[("host", &host.get())])}
            </span>
            <Button label=Signal::derive(|| tr("proj.add").to_owned()) kind=ButtonKind::Primary icon=Ico::FolderPlus on_press=add />
        </div>
    }
}

/// "All hosts": the other online hosts' projects as cards, figures from the sessions each host
/// already sent (sessions match a project by its id or key).
fn other_cards() -> Vec<Card> {
    if !fleet::on() {
        return Vec::new();
    }
    let app = crate::state::get();
    fleet::projects()
        .get()
        .into_iter()
        .flat_map(|(host, ps)| {
            let sessions = plugin_sessions::listed(Some(&host));
            let listed = local::visible(Some(&host), &ps);
            listed
                .into_iter()
                .map(move |p| {
                    let mine: Vec<_> = sessions
                        .iter()
                        .filter(|s| {
                            s.project.as_ref().is_some_and(|sp| {
                                sp.project_key == p.project_id
                                    || p.project_key.as_deref() == Some(sp.project_key.as_str())
                            })
                        })
                        .collect();
                    let newest = mine
                        .iter()
                        .max_by(|a, b| a.agent.updated_at.cmp(&b.agent.updated_at));
                    Card {
                        is_git: p.is_git(),
                        dirty: false,
                        sessions: mine.len(),
                        working: mine
                            .iter()
                            .filter(|s| bucket_of(&s.agent) == Bucket::Working)
                            .count(),
                        needs: mine
                            .iter()
                            .any(|s| s.agent.requires_attention == Some(true)),
                        branch: newest.and_then(|s| s.branch()),
                        last: newest.map(|s| s.agent.updated_at.clone()),
                        adds: 0,
                        dels: 0,
                        host: Some(host.clone()),
                        project: p,
                    }
                })
                .collect::<Vec<_>>()
        })
        .collect()
}

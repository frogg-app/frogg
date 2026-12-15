//! Tasks (ui-next `TasksPanel.tsx`, `tasks/*`): the host's project to-dos as a filtered list in
//! the panel and a board by status in the main pane (phones switch between them), with a new
//! to-do sheet and a detail sheet.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

use super::util::Sheet;
use super::util::{Ask, Confirm};
use crate::components::{
    Brackets, Button, ButtonKind, Ico, Icon, Seg, Select, SelectOption, TextInput,
};
use crate::shell::panel_head::{GroupHead, PanelHead};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::checkout::online;
use crate::state::tasks::{
    in_preset, is_system_note, status_label, store, supported, Todo, TodoDetail, PRIORITIES,
    STATUSES,
};
use crate::state::{self};
use crate::theme::layout::FormFactor;

/// List order: what needs a person first, finished work last.
const LIST_ORDER: [&str; 7] = [
    "review",
    "blocked",
    "in_progress",
    "claimed",
    "ready",
    "backlog",
    "done",
];
const ALL: &str = "__all";

/// A starting point for a new to-do (ui-next `tasks/templates.ts`). The description is what an
/// agent reads when it claims the item, so each is a prompt skeleton.
struct Template {
    id: &'static str,
    label: &'static str,
    category: &'static str,
    priority: &'static str,
    title: &'static str,
    description: &'static str,
}

const TEMPLATES: [Template; 6] = [
    Template {
        id: "blank",
        label: "Blank",
        category: "",
        priority: "medium",
        title: "",
        description: "",
    },
    Template {
        id: "bug",
        label: "Bug fix",
        category: "bug",
        priority: "high",
        title: "Fix: ",
        description: "## What happens\n\n## What should happen\n\n## Steps to reproduce\n1. \n\n## Done when\n- The steps above no longer reproduce it\n- A test covers the case",
    },
    Template {
        id: "feature",
        label: "Feature",
        category: "feature",
        priority: "medium",
        title: "",
        description: "## Goal\n\n## Scope\n- \n\n## Out of scope\n- \n\n## Done when\n- \n- Typecheck and tests pass",
    },
    Template {
        id: "refactor",
        label: "Refactor",
        category: "refactor",
        priority: "low",
        title: "Refactor: ",
        description: "## What to change\n\n## Why\n\n## Constraints\n- No behaviour change\n\n## Done when\n- Existing tests pass unchanged",
    },
    Template {
        id: "investigate",
        label: "Investigate",
        category: "research",
        priority: "medium",
        title: "Investigate: ",
        description: "## Question\n\n## Where to look\n- \n\n## Report back\n- Findings with file and line references\n- A recommended next step",
    },
    Template {
        id: "docs",
        label: "Docs",
        category: "docs",
        priority: "low",
        title: "Document ",
        description: "## Page or file\n\n## What it should cover\n- \n\n## Done when\n- The page matches the code",
    },
];

/// Most urgent first; the daemon's order (most recently touched) breaks ties (ui-next
/// `TodoBoard.tsx` `byUrgency`).
fn by_urgency(mut items: Vec<(String, Todo)>) -> Vec<(String, Todo)> {
    let rank = |p: &str| match p {
        "urgent" => 0,
        "high" => 1,
        "medium" => 2,
        _ => 3,
    };
    items.sort_by_key(|(_, t)| rank(&t.priority));
    items
}

fn toast_err(title: String, e: String) {
    state::get()
        .toasts
        .push(Toast::new(ToastKind::Error, title).detail(e));
}

/// A move the user made (board arrows, the detail's column): a toast names the column with an
/// Undo, so a card leaving the view is never unexplained (ui-next `tasks/moves.ts`).
async fn move_todo(project: String, id: String, title: String, from: String, to: String) {
    if from == to {
        return;
    }
    if let Err(e) = store()
        .set_status(project.clone(), id.clone(), to.clone())
        .await
    {
        toast_err(format!("Couldn't move “{title}”"), e);
        return;
    }
    let undo = move || {
        let (p, i, back) = (project.clone(), id.clone(), from.clone());
        spawn_local(async move {
            if let Err(e) = store().set_status(p, i, back).await {
                toast_err("Couldn't undo the move".into(), e);
            }
        });
    };
    state::get().toasts.push(
        Toast::new(ToastKind::Ok, format!("Moved to {}", status_label(&to)))
            .detail(title)
            .action("Undo", undo),
    );
}

fn status_tint(s: &str) -> &'static str {
    match s {
        "ready" => "var(--cyan)",
        "claimed" => "var(--violet)",
        "in_progress" => "var(--cyan2)",
        "review" => "var(--amber)",
        "done" => "var(--mint)",
        "blocked" => "var(--coral)",
        _ => "var(--faint)",
    }
}

/// Loads projects and their to-dos while the host is online.
fn use_loader() {
    let t = store();
    Effect::new(move |_| {
        if online() && supported() {
            t.load_projects();
        }
    });
}

#[component]
pub fn TasksPanel() -> impl IntoView {
    use_loader();
    let app = state::get();
    let t = store();
    let creating = RwSignal::new(false);
    let view_mode = RwSignal::new("list".to_owned());
    let ok = Memo::new(move |_| online() && supported());
    let phone = move || app.viewport.form_factor.get() == FormFactor::Phone;
    let query = RwSignal::new(String::new());
    Effect::new(move |_| t.query.set(query.get()));
    // "Clear filters" clears the store; mirror it back into the field.
    Effect::new(move |_| {
        let q = t.query.get();
        if q != query.get_untracked() {
            query.set(q);
        }
    });
    view! {
        <div class="panel pn">
            <PanelHead title="Tasks">
                <button class="icon-btn" aria-label="Refresh to-dos" disabled=move || !ok.get() on:click=move |_| t.refresh()>
                    <Icon ico=Ico::RefreshCw size=14.0 class="faint" />
                </button>
                <button class="icon-btn" aria-label="New to-do" disabled=move || !ok.get() on:click=move |_| creating.set(true)>
                    <Icon ico=Ico::Plus size=17.0 class="faint" />
                </button>
            </PanelHead>
            {move || (!ok.get()).then(|| view! {
                <div class="pn-empty pn-muted">
                    {if online() {
                        "This host doesn't support project to-dos. Update its daemon to use Tasks."
                    } else {
                        "Connect to the host to load its to-dos."
                    }}
                </div>
            })}
            <Show when=move || ok.get()>
                <div class="pn-filters" class:hidden=move || !phone()>
                    {move || {
                        let mut opts = vec![SelectOption::new(ALL, "All projects")];
                        for p in t.projects.get().unwrap_or_default() {
                            let mut o = SelectOption::new(p.project_id, p.project_display_name);
                            o.hint = Some(p.project_root_path);
                            opts.push(o);
                        }
                        view! {
                            <Select
                                options=opts
                                value=Signal::derive(move || t.scope.get().unwrap_or_else(|| ALL.into()))
                                on_change=Callback::new(move |v: String| t.scope.set((v != ALL).then_some(v)))
                            />
                        }
                    }}
                    <div class="pn-search">
                        <Icon ico=Ico::Search size=13.0 class="faint" />
                        <TextInput value=query placeholder="Filter by title, description or category" />
                    </div>
                </div>
                {move || if phone() {
                    view! {
                        <FilterNote />
                        <div class="pn-views">
                            <Seg
                                options=vec![("list".into(), "List".into()), ("board".into(), "Board".into())]
                                value=view_mode
                                on_change=Callback::new(move |v| view_mode.set(v))
                            />
                        </div>
                        {move || t.errors.get().into_values().map(|e| view! { <div class="pn-error t-mono">{e}</div> }).collect_view()}
                        {move || if view_mode.get() == "board" {
                            view! { <Board /> }.into_any()
                        } else {
                            view! { <TodoList on_new=Callback::new(move |_| creating.set(true)) /> }.into_any()
                        }}
                    }.into_any()
                } else {
                    view! {
                        {move || t.errors.get().into_values().map(|e| view! { <div class="pn-error t-mono">{e}</div> }).collect_view()}
                        <TasksNav />
                    }.into_any()
                }}
            </Show>
            {move || phone().then(|| view! { <TodoDetailSheet /> })}
            <NewTodoSheet open=creating />
        </div>
    }
}

#[component]
fn FilterNote() -> impl IntoView {
    let t = store();
    // Says what the filters hide: the project and the text match, how many are left, and Clear
    // (ui-next `tasks/FilterNote.tsx`).
    move || {
        let (shown, total) = t.summary();
        let scope = t.scope.get();
        let query = t.query.get().trim().to_owned();
        if scope.is_none() && query.is_empty() {
            return None;
        }
        let project = scope.as_ref().map(|s| {
            t.project_name(s)
                .unwrap_or_else(|| "one project".to_owned())
        });
        let why = [project, (!query.is_empty()).then(|| format!("“{query}”"))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        Some(view! {
            <div class="pn-filter-note pn-filter-note-on">
                <Icon ico=Ico::Filter size=12.0 class="cyan2" />
                <span class="pn-filter-why">{format!("Showing {shown} of {total} · {why}")}</span>
                <button class="pn-link" on:click=move |_| {
                    t.scope.set(None);
                    t.query.set(String::new());
                }>"Clear filters"</button>
            </div>
        })
    }
}

#[component]
fn TodoList(on_new: Callback<()>) -> impl IntoView {
    let t = store();
    move || {
        let items = by_urgency(t.filtered());
        let multi = t.scope.get().is_none();
        if items.is_empty() {
            let loading = t.loading();
            let query = !t.query.get().trim().is_empty();
            return view! {
                <div class="pn-empty">
                    <span class="pn-muted">
                        {if loading {
                            "Loading to-dos…"
                        } else if query {
                            "Nothing matches the filter."
                        } else {
                            "No to-dos yet. Write one down and agents on this host can claim it."
                        }}
                    </span>
                    {(!loading && !query).then(|| view! {
                        <Button kind=ButtonKind::Primary label="New to-do" on_press=on_new />
                    })}
                </div>
            }
            .into_any();
        }
        view! {
            <div class="panel-scroll">
                {LIST_ORDER
                    .iter()
                    .filter_map(|k| {
                        let col: Vec<_> = items.iter().filter(|(_, x)| x.status == *k).cloned().collect();
                        if col.is_empty() {
                            return None;
                        }
                        let n = col.len();
                        Some(view! {
                            <div class="pn-group m-enter">
                                <GroupHead label=status_label(k) count=Signal::derive(move || n) />
                                <div class="pn-cards">
                                    {col
                                        .into_iter()
                                        .map(|(pid, todo)| {
                                            let name = multi.then(|| t.project_name(&pid)).flatten();
                                            view! { <TodoCard project=pid todo=todo project_name=name moves=false /> }
                                        })
                                        .collect_view()}
                                </div>
                            </div>
                        })
                    })
                    .collect_view()}
            </div>
        }
        .into_any()
    }
}

/// The board's columns. Claimed folds into In progress (the card shows who holds it) and Blocked
/// items stay in In progress with a badge, so five columns fit a laptop screen.
const COLUMNS: [(&str, &str); 5] = [
    ("backlog", "Backlog"),
    ("ready", "Ready"),
    ("in_progress", "In progress"),
    ("review", "Review"),
    ("done", "Done"),
];

fn column_of(status: &str) -> &'static str {
    match status {
        "backlog" => "backlog",
        "ready" => "ready",
        "review" => "review",
        "done" => "done",
        _ => "in_progress",
    }
}

/// Signal-strength bars for priority (Linear style); urgent is a filled alert.
#[component]
fn PriorityGlyph(priority: String) -> impl IntoView {
    let label = PRIORITIES
        .iter()
        .find(|p| p.0 == priority)
        .map(|p| p.1)
        .unwrap_or("Medium");
    if priority == "urgent" {
        return view! {
            <span class="tb-pri tb-pri-urgent" title=format!("{label} priority")>
                <Icon ico=Ico::AlertTriangle size=12.0 />
            </span>
        }
        .into_any();
    }
    let lit = match priority.as_str() {
        "low" => 1,
        "high" => 3,
        _ => 2,
    };
    view! {
        <span class="tb-pri" title=format!("{label} priority")>
            <svg width="12" height="12" viewBox="0 0 12 12" aria-hidden="true">
                {(0..3)
                    .map(|i| {
                        let h = 4 + i * 3;
                        view! {
                            <rect
                                x=1 + i * 4
                                y=11 - h
                                width="2.5"
                                height=h
                                rx="0.6"
                                class=if i < lit { "on" } else { "" }
                            />
                        }
                    })
                    .collect_view()}
            </svg>
        </span>
    }
    .into_any()
}

/// Who holds a to-do: an initial avatar with a live status dot, from the host's agent list.
fn claim_view(todo: &Todo) -> Option<(String, String, &'static str)> {
    let app = state::get();
    let c = todo.claims.first()?;
    let session = app
        .active_host()
        .and_then(|h| app.agents.get_untracked(&h, &c.agent_id));
    let name = session
        .as_ref()
        .map(|s| s.agent.title_or_untitled())
        .unwrap_or_else(|| {
            let id = c.agent_id.trim_start_matches("agent-");
            format!("Agent {}", id.chars().take(8).collect::<String>())
        });
    let state = if c.stale {
        "stopped"
    } else {
        match session.as_ref().map(|s| s.agent.status.as_str()) {
            Some("running") => "running",
            Some(_)
                if session
                    .as_ref()
                    .is_some_and(|s| !s.agent.pending_permissions.is_empty()) =>
            {
                "waiting"
            }
            _ => "idle",
        }
    };
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "A".into());
    Some((initial, name, state))
}

/// What is being dragged: (project, to-do id, title, status).
#[derive(Clone, Copy)]
struct Drag {
    item: RwSignal<Option<(String, String, String, String)>>,
    over: RwSignal<Option<&'static str>>,
}

#[component]
fn TodoCard(
    project: String,
    todo: Todo,
    project_name: Option<String>,
    #[prop(optional)] moves: bool,
) -> impl IntoView {
    let t = store();
    let drag = use_context::<Drag>();
    let (pid, id) = (project.clone(), todo.id.clone());
    let on = Signal::derive(move || t.open.get().is_some_and(|(p, x)| p == pid && x == id));
    let (pid, id) = (project.clone(), todo.id.clone());
    let lifted = Signal::derive(move || {
        drag.is_some_and(|d| {
            d.item
                .with(|x| x.as_ref().is_some_and(|x| x.0 == pid && x.1 == id))
        })
    });
    let claim = claim_view(&todo);
    let blocked = todo.status == "blocked";
    let claimed = todo.status == "claimed";
    let when = todo
        .updated_at
        .as_deref()
        .map(super::util::ago)
        .unwrap_or_default();
    let progress = todo.progress_count.unwrap_or(0.0) as u32;
    let has_plan = todo.plan_updated_at.is_some();
    let payload = (
        project.clone(),
        todo.id.clone(),
        todo.title.clone(),
        todo.status.clone(),
    );
    let (pid, id) = (project.clone(), todo.id.clone());
    view! {
        <div
            class="tb-card"
            class:on=move || on.get()
            class:lifted=move || lifted.get()
            class:tb-card-blocked=blocked
            role="button"
            tabindex="0"
            draggable=if moves { "true" } else { "false" }
            aria-label=todo.title.clone()
            on:click=move |_| t.open.set(Some((pid.clone(), id.clone())))
            on:dragstart=move |e| {
                if let Some(dt) = e.data_transfer() {
                    let _ = dt.set_data("text/plain", &payload.1);
                    dt.set_effect_allowed("move");
                }
                if let Some(d) = drag {
                    d.item.set(Some(payload.clone()));
                }
            }
            on:dragend=move |_| {
                if let Some(d) = drag {
                    d.item.set(None);
                    d.over.set(None);
                }
            }
        >
            <Brackets on=on />
            <div class="tb-card-title">{todo.title.clone()}</div>
            <div class="tb-card-props">
                <PriorityGlyph priority=todo.priority.clone() />
                {blocked.then(|| view! { <span class="tb-badge tb-badge-blocked">"Blocked"</span> })}
                {claimed.then(|| view! { <span class="tb-badge tb-badge-claimed">"Claimed"</span> })}
                {todo.category.clone().map(|c| view! { <span class="tb-chip">{c}</span> })}
                {project_name.map(|n| view! {
                    <span class="tb-chip tb-chip-project"><Icon ico=Ico::Folder size=10.0 />{n}</span>
                })}
                <span class="spacer"></span>
                {has_plan.then(|| view! {
                    <span class="tb-glyph" title="Has a plan"><Icon ico=Ico::FileText size=12.0 /></span>
                })}
                {(progress > 0).then(|| view! {
                    <span class="tb-glyph" title="Progress notes">
                        <Icon ico=Ico::MessageSquare size=12.0 />
                        <span class="t-mono">{progress}</span>
                    </span>
                })}
            </div>
            <div class="tb-card-foot">
                {match claim {
                    Some((initial, name, state)) => view! {
                        <span class=format!("tb-avatar tb-{state}") title=format!("{name} · {state}")>
                            {initial}
                            <span class="tb-dot"></span>
                        </span>
                        <span class="tb-agent">{name}</span>
                    }.into_any(),
                    None => view! { <span class="tb-agent tb-agent-none">"Unassigned"</span> }.into_any(),
                }}
                <span class="spacer"></span>
                <span class="tb-when t-mono">{when}</span>
            </div>
        </div>
    }
}

/// A project to create a to-do in: the filter's project, else the first one.
fn default_project() -> Option<String> {
    let t = store();
    t.scope.get_untracked().or_else(|| {
        t.projects
            .get_untracked()
            .and_then(|p| p.first().map(|p| p.project_id.clone()))
    })
}

#[component]
fn QuickAdd(status: &'static str, open: RwSignal<bool>) -> impl IntoView {
    let title = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let submit = Callback::new(move |keep: bool| {
        let ti = title.get_untracked().trim().to_owned();
        let Some(pid) = default_project() else { return };
        if ti.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let r = store()
                .create_with(pid, json!({ "title": ti, "description": "", "priority": "medium", "status": status }))
                .await;
            busy.set(false);
            match r {
                Ok(()) => {
                    title.set(String::new());
                    if !keep {
                        open.set(false);
                    }
                }
                Err(e) => toast_err("Couldn't create the to-do".into(), e),
            }
        });
    });
    view! {
        <div class="tb-quick m-enter">
            <input
                class="tb-quick-input"
                placeholder="Title, then Enter"
                autofocus=true
                prop:value=move || title.get()
                on:input=move |e| title.set(event_target_value(&e))
                on:keydown=move |e| match e.key().as_str() {
                    "Enter" => { e.prevent_default(); submit.run(e.shift_key()) }
                    "Escape" => open.set(false),
                    _ => {}
                }
                on:blur=move |_| if title.get_untracked().trim().is_empty() { open.set(false) }
            />
            <span class="tb-quick-hint t-mono">"Enter to add · Shift+Enter for another · Esc"</span>
        </div>
    }
}

#[component]
fn Column(
    key: &'static str,
    label: &'static str,
    collapsed: RwSignal<Vec<&'static str>>,
) -> impl IntoView {
    let t = store();
    let drag = expect_context::<Drag>();
    let adding = RwSignal::new(false);
    let items = Memo::new(move |_| {
        by_urgency(t.filtered())
            .into_iter()
            .filter(|(_, x)| column_of(&x.status) == key)
            .collect::<Vec<_>>()
    });
    let n = move || items.with(|i| i.len());
    let blocked = move || items.with(|i| i.iter().filter(|(_, x)| x.status == "blocked").count());
    // Done and empty columns fold to a strip until opened (or a card is dragged over them).
    let folded = move || {
        collapsed.with(|c| folded_now(c, key, n())) && !adding.get() && drag.over.get() != Some(key)
    };
    let toggle = move || {
        collapsed.update(|c| {
            let open_key: &'static str = open_marker(key);
            if folded_now(c, key, n()) {
                c.retain(|x| *x != key);
                c.push(open_key);
            } else {
                c.retain(|x| *x != open_key);
                c.push(key);
            }
        })
    };
    let over = move || drag.over.get() == Some(key);
    view! {
        <div
            class="tb-col"
            class:folded=folded
            class:over=over
            on:dragover=move |e| {
                e.prevent_default();
                if drag.over.get_untracked() != Some(key) {
                    drag.over.set(Some(key));
                }
            }
            on:dragleave=move |_| {}
            on:drop=move |e| {
                e.prevent_default();
                drag.over.set(None);
                if let Some((p, id, title, from)) = drag.item.get_untracked() {
                    drag.item.set(None);
                    if column_of(&from) != key {
                        spawn_local(move_todo(p, id, title, from, key.into()));
                    }
                }
            }
        >
            <div class="tb-col-head" on:click=move |_| if folded() { toggle() }>
                <span class="tb-col-dot" style=format!("background:{}", status_tint(key))></span>
                <span class="tb-col-label">{label}</span>
                <span class="tb-col-count t-mono">{n}</span>
                {move || (blocked() > 0).then(|| view! {
                    <span class="tb-badge tb-badge-blocked" title="Blocked items in this column">{format!("{} blocked", blocked())}</span>
                })}
                <span class="spacer"></span>
                <button class="icon-btn tb-col-btn" aria-label=format!("Add to {label}")
                    on:click=move |e| { e.stop_propagation(); adding.set(true) }>
                    <Icon ico=Ico::Plus size=14.0 />
                </button>
                <button class="icon-btn tb-col-btn" aria-label=format!("Collapse {label}")
                    on:click=move |e| { e.stop_propagation(); toggle() }>
                    <Icon ico=Ico::Minimize2 size=12.0 />
                </button>
            </div>
            <div class="tb-col-cards">
                <Show when=move || adding.get()>
                    <QuickAdd status=key open=adding />
                </Show>
                <For
                    each=move || items.get()
                    key=|(p, x)| (p.clone(), x.id.clone(), x.status.clone(), x.title.clone(), x.priority.clone(), x.category.clone(), x.claims.len(), x.updated_at.clone())
                    children=move |(pid, todo)| {
                        // The project chip only helps when several projects share the board.
                        let many = t.projects.with_untracked(|p| p.as_ref().is_some_and(|p| p.len() > 1));
                        let name = (many && t.scope.get_untracked().is_none()).then(|| t.project_name(&pid)).flatten();
                        view! { <TodoCard project=pid todo=todo project_name=name moves=true /> }
                    }
                />
                {move || (n() == 0 && !adding.get()).then(|| view! {
                    <div class="tb-col-empty">{if over() { "Drop to move here" } else { "Nothing here" }}</div>
                })}
            </div>
        </div>
    }
}

fn open_marker(key: &'static str) -> &'static str {
    match key {
        "backlog" => "+backlog",
        "ready" => "+ready",
        "in_progress" => "+in_progress",
        "review" => "+review",
        _ => "+done",
    }
}

fn folded_now(c: &[&'static str], key: &'static str, n: usize) -> bool {
    c.contains(&key) || ((key == "done" || n == 0) && !c.contains(&open_marker(key)))
}

/// The board in the main pane (wide layouts) or the panel's Board tab (phones).
#[component]
fn Board() -> impl IntoView {
    let collapsed = RwSignal::new(Vec::<&'static str>::new());
    provide_context(Drag {
        item: RwSignal::new(None),
        over: RwSignal::new(None),
    });
    view! {
        <div class="tb-board">
            {COLUMNS
                .iter()
                .map(|(k, label)| view! { <Column key=*k label=*label collapsed=collapsed /> })
                .collect_view()}
        </div>
    }
}

/// The main pane on wide layouts: a toolbar, the board, and the detail drawer beside it.
#[component]
pub fn TodoBoard() -> impl IntoView {
    use_loader();
    let t = store();
    let creating = RwSignal::new(false);
    let query = RwSignal::new(String::new());
    Effect::new(move |_| t.query.set(query.get()));
    Effect::new(move |_| {
        let q = t.query.get();
        if q != query.get_untracked() {
            query.set(q);
        }
    });
    let scope_name = move || {
        t.scope
            .get()
            .and_then(|s| t.project_name(&s))
            .unwrap_or_else(|| "All projects".into())
    };
    let view_name = move || match t.preset.get().as_str() {
        "review" => "Needs review",
        "active" => "Agents working",
        "blocked" => "Blocked",
        _ => "Board",
    };
    let drawer = Signal::derive(move || t.open.with(|o| o.is_some()));
    view! {
        <div class="detail tb-pane" class:drawer-open=move || drawer.get()>
            <div class="tb-head">
                <div class="tb-head-text">
                    <span class="t-label">{move || format!("tasks · {}", scope_name())}</span>
                    <span class="t-display pn-viewer-title">{view_name}</span>
                </div>
                <span class="spacer"></span>
                <div class="tb-search">
                    <Icon ico=Ico::Search size=13.0 class="faint" />
                    <TextInput value=query placeholder="Filter to-dos" />
                </div>
                <Button kind=ButtonKind::Primary label="New to-do" icon=Ico::Plus on_press=Callback::new(move |_| creating.set(true)) />
            </div>
            <div class="tb-body">
                <Board />
                <TodoDrawer />
            </div>
            <NewTodoSheet open=creating />
        </div>
    }
}

/// The detail drawer: a side peek that keeps the board usable (Linear/Jira style).
#[component]
fn TodoDrawer() -> impl IntoView {
    let t = store();
    let app = state::get();
    let ask = RwSignal::new(None::<Ask>);
    let current = Memo::new(move |_| {
        let (p, id) = t.open.get()?;
        t.find(&p, &id).map(|todo| (p, todo))
    });
    let detail = RwSignal::new(None::<TodoDetail>);
    let title = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let category = RwSignal::new(String::new());
    let editing = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    Effect::new(
        move |prev: Option<Option<(String, String, Option<String>)>>| {
            let key = current.get().map(|(p, x)| (p, x.id, x.updated_at));
            if prev.as_ref() != Some(&key) {
                let same = prev
                    .flatten()
                    .zip(key.clone())
                    .is_some_and(|(a, b)| a.0 == b.0 && a.1 == b.1);
                if let Some((_, todo)) = current.get_untracked() {
                    if !same {
                        title.set(todo.title);
                        desc.set(todo.description);
                        category.set(todo.category.unwrap_or_default());
                        editing.set(false);
                        detail.set(None);
                        error.set(None);
                    }
                }
                if let Some((p, id, _)) = key.clone() {
                    spawn_local(async move {
                        if let Ok(d) = store().detail(p, id).await {
                            detail.set(Some(d));
                        }
                    });
                }
            }
            key
        },
    );
    let save = move || {
        let Some((pid, todo)) = current.get_untracked() else {
            return;
        };
        let (ti, de) = (title.get_untracked(), desc.get_untracked());
        let cat = category.get_untracked().trim().to_owned();
        let cat = (!cat.is_empty()).then_some(cat);
        if ti.trim().is_empty()
            || (ti == todo.title && de == todo.description && cat == todo.category)
        {
            return;
        }
        spawn_local(async move {
            if let Err(e) = t
                .update(
                    pid,
                    todo.id,
                    json!({ "title": ti.trim(), "description": de, "category": cat }),
                )
                .await
            {
                error.set(Some(e));
            }
        });
    };
    let close = move || t.open.set(None);
    view! {
        <aside class="tb-drawer" class:open=move || current.with(|c| c.is_some())
            on:keydown=move |e| if e.key() == "Escape" { close() }>
            {move || current.get().map(|(pid, todo)| {
                let (p1, id1, ti1, from1) = (pid.clone(), todo.id.clone(), todo.title.clone(), todo.status.clone());
                let (p2, id2, ti2) = (pid.clone(), todo.id.clone(), todo.title.clone());
                let (p3, id3) = (pid.clone(), todo.id.clone());
                let prompt = format!(
                    "Work on the project to-do “{}” (id {}). Claim it with the to-do tools first, then follow its description:\n\n{}",
                    todo.title, todo.id, todo.description
                );
                let live = todo.claims.iter().any(|c| !c.stale);
                view! {
                    <div class="tb-drawer-head">
                        <span class="t-label">{format!("{} · {}", t.project_name(&pid).unwrap_or_default(), todo.id)}</span>
                        <span class="spacer"></span>
                        <button class="icon-btn" aria-label="Close" on:click=move |_| close()>
                            <Icon ico=Ico::X size=15.0 />
                        </button>
                    </div>
                    <div class="tb-drawer-scroll">
                        <textarea
                            class="tb-drawer-title"
                            rows="2"
                            prop:value=move || title.get()
                            on:input=move |e| title.set(event_target_value(&e))
                            on:blur=move |_| save()
                        ></textarea>
                        <div class="tb-props">
                            <span class="tb-prop-k">"Status"</span>
                            <Select
                                options=STATUSES.iter().map(|(v, l, _)| SelectOption::new(*v, *l)).collect()
                                value=todo.status.clone()
                                on_change=Callback::new(move |v: String| {
                                    spawn_local(move_todo(p1.clone(), id1.clone(), ti1.clone(), from1.clone(), v));
                                })
                                chip=true
                            />
                            <span class="tb-prop-k">"Priority"</span>
                            <Select
                                options=PRIORITIES.iter().map(|(v, l)| SelectOption::new(*v, *l)).collect()
                                value=todo.priority.clone()
                                on_change=Callback::new(move |v: String| {
                                    let (p, id) = (p3.clone(), id3.clone());
                                    spawn_local(async move {
                                        if let Err(e) = store().update(p, id, json!({ "priority": v })).await {
                                            error.set(Some(e));
                                        }
                                    });
                                })
                                chip=true
                            />
                            <span class="tb-prop-k">"Category"</span>
                            <input
                                class="tb-prop-input"
                                aria-label="Category"
                                placeholder="None"
                                prop:value=move || category.get()
                                on:input=move |e| category.set(event_target_value(&e))
                                on:blur=move |_| save()
                            />
                            <span class="tb-prop-k">"Updated"</span>
                            <span class="tb-prop-v t-mono">{todo.updated_at.as_deref().map(super::util::ago).map(|a| format!("{a} ago")).unwrap_or_default()}</span>
                        </div>
                        <div class="tb-actions">
                            <Button
                                kind=ButtonKind::Primary
                                label="Start session"
                                icon=Ico::Play
                                on_press=Callback::new(move |_| app.ui.set_new_session(true, Some(prompt.clone())))
                            />
                            {live.then(|| view! { <span class="tb-live"><span class="tb-dot"></span>"An agent is on it"</span> })}
                        </div>
                        <div class="tb-sec">
                            <div class="tb-sec-head">
                                <span class="t-label">"Description"</span>
                                <span class="spacer"></span>
                                <button class="pn-link" on:click=move |_| {
                                    if editing.get_untracked() { save() }
                                    editing.update(|x| *x = !*x)
                                }>{move || if editing.get() { "Done" } else { "Edit" }}</button>
                            </div>
                            {move || if editing.get() {
                                view! {
                                    <textarea
                                        class="pn-msg pn-todo-desc"
                                        placeholder="Description (markdown)"
                                        prop:value=move || desc.get()
                                        on:input=move |e| desc.set(event_target_value(&e))
                                        on:blur=move |_| save()
                                    ></textarea>
                                }.into_any()
                            } else if desc.with(|d| d.trim().is_empty()) {
                                view! { <span class="tb-muted">"No description. Agents read this when they claim the to-do."</span> }.into_any()
                            } else {
                                view! { <div class="tb-md"><frogg_render::Markdown text=Signal::derive(move || desc.get()) /></div> }.into_any()
                            }}
                        </div>
                        {move || detail.get().and_then(|d| d.plan).filter(|p| !p.trim().is_empty()).map(|plan| view! {
                            <div class="tb-sec">
                                <div class="tb-sec-head"><span class="t-label">"Plan"</span></div>
                                <div class="tb-md tb-plan"><frogg_render::Markdown text=plan /></div>
                            </div>
                        })}
                        <div class="tb-sec">
                            <div class="tb-sec-head"><span class="t-label">"Agents"</span></div>
                            {todo.claims.is_empty().then(|| view! {
                                <span class="tb-muted">"Unclaimed. Agents on this host pick up Ready items, or start a session above."</span>
                            })}
                            {todo.claims.iter().cloned().map(|c| view! { <ClaimRow claim=c /> }).collect_view()}
                        </div>
                        <div class="tb-sec">
                            <div class="tb-sec-head"><span class="t-label">"Activity"</span></div>
                            {move || {
                                let entries = detail
                                    .get()
                                    .map(|d| d.progress)
                                    .unwrap_or_else(|| current.get_untracked().and_then(|(_, x)| x.last_progress).into_iter().collect());
                                if entries.is_empty() {
                                    return view! { <span class="tb-muted">"No progress yet."</span> }.into_any();
                                }
                                view! {
                                    <ol class="tb-timeline">
                                        {entries.into_iter().rev().map(|p| {
                                            let note = p["note"].as_str().unwrap_or_default().to_owned();
                                            let sys = is_system_note(&note);
                                            let at = p["at"].as_str().map(super::util::ago).unwrap_or_default();
                                            view! {
                                                <li class="tb-tl" class:sys=sys>
                                                    <span class="tb-tl-dot"></span>
                                                    <span class="tb-tl-note">{note}</span>
                                                    <span class="tb-tl-at t-mono">{at}</span>
                                                </li>
                                            }
                                        }).collect_view()}
                                    </ol>
                                }.into_any()
                            }}
                        </div>
                        {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
                        <div class="tb-danger">
                            <Button
                                kind=ButtonKind::Danger
                                label="Delete to-do"
                                icon=Ico::Trash2
                                on_press=Callback::new(move |_| {
                                    let (p, id) = (p2.clone(), id2.clone());
                                    ask.set(Some(Ask::new(
                                        format!("Delete “{ti2}”?"),
                                        "Removes the to-do for every agent on this host.",
                                        "Delete",
                                        move || {
                                            let (p, id) = (p.clone(), id.clone());
                                            spawn_local(async move {
                                                if let Err(e) = store().delete(p, id).await {
                                                    toast_err("Couldn't delete the to-do".into(), e);
                                                }
                                            });
                                        },
                                    ).danger()))
                                })
                            />
                        </div>
                    </div>
                }
            })}
        </aside>
        <Confirm ask=ask />
    }
}

/// The panel on wide layouts: where to look (views and projects), not a second copy of the board.
#[component]
fn TasksNav() -> impl IntoView {
    let t = store();
    let count = move |f: &dyn Fn(&str, &Todo) -> bool| {
        t.items.with(|m| {
            m.iter()
                .map(|(p, l)| l.iter().flatten().filter(|x| f(p, x)).count())
                .sum::<usize>()
        })
    };
    let presets: [(&'static str, &'static str, Ico); 4] = [
        ("all", "All to-dos", Ico::ListTodo),
        ("review", "Needs review", Ico::Eye),
        ("active", "Agents working", Ico::Bot),
        ("blocked", "Blocked", Ico::AlertTriangle),
    ];
    view! {
        <div class="panel-scroll tb-nav">
            <GroupHead label="Views" />
            {presets.into_iter().map(|(k, label, ico)| {
                let n = move || count(&|_, x| in_preset(k, x));
                view! {
                    <button class="tb-nav-row" class:on=move || t.preset.get() == k on:click=move |_| t.preset.set(k.into())>
                        <Icon ico=ico size=14.0 />
                        <span class="tb-nav-label">{label}</span>
                        <span class="tb-nav-count t-mono">{n}</span>
                    </button>
                }
            }).collect_view()}
            <GroupHead label="Projects" />
            <button class="tb-nav-row" class:on=move || t.scope.get().is_none() on:click=move |_| t.scope.set(None)>
                <Icon ico=Ico::Layers size=14.0 />
                <span class="tb-nav-label">"All projects"</span>
                <span class="tb-nav-count t-mono">{move || count(&|_, _| true)}</span>
            </button>
            {move || t.projects.get().unwrap_or_default().into_iter().map(|p| {
                let (id, id2, id3) = (p.project_id.clone(), p.project_id.clone(), p.project_id.clone());
                let n = move || count(&|pid, _| pid == id3);
                view! {
                    <button class="tb-nav-row" title=p.project_root_path.clone()
                        class:on=move || t.scope.get().as_deref() == Some(id.as_str())
                        on:click=move |_| t.scope.set(Some(id2.clone()))>
                        <Icon ico=Ico::FolderGit2 size=14.0 />
                        <span class="tb-nav-label">{p.project_display_name.clone()}</span>
                        <span class="tb-nav-count t-mono">{n}</span>
                    </button>
                }
            }).collect_view()}
            <div class="tb-nav-hint">
                "Agents on this host claim Ready to-dos through their to-do tools. Drag cards between columns to change status."
            </div>
        </div>
    }
}

#[component]
fn NewTodoSheet(open: RwSignal<bool>) -> impl IntoView {
    let t = store();
    let title = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let priority = RwSignal::new("medium".to_owned());
    let status = RwSignal::new("backlog".to_owned());
    let project = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let template = RwSignal::new("blank".to_owned());
    let category = RwSignal::new(String::new());
    let pick = move |id: &str| {
        let Some(x) = TEMPLATES.iter().find(|x| x.id == id) else {
            return;
        };
        template.set(x.id.into());
        title.set(x.title.into());
        desc.set(x.description.into());
        category.set(x.category.into());
        priority.set(x.priority.into());
    };
    Effect::new(move |_| {
        if open.get() {
            let first = t
                .scope
                .get_untracked()
                .or_else(|| {
                    t.projects
                        .get_untracked()
                        .and_then(|p| p.first().map(|p| p.project_id.clone()))
                })
                .unwrap_or_default();
            project.set(first);
            pick("blank");
            status.set("backlog".into());
            error.set(None);
        }
    });
    let submit = Callback::new(move |_| {
        let ti = title.get_untracked().trim().to_owned();
        let pid = project.get_untracked();
        if ti.is_empty() || pid.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let cat = category.get_untracked().trim().to_owned();
            let r = t
                .create_with(
                    pid,
                    json!({
                        "title": ti,
                        "description": desc.get_untracked(),
                        "priority": priority.get_untracked(),
                        "status": status.get_untracked(),
                        "category": (!cat.is_empty()).then_some(cat),
                    }),
                )
                .await;
            busy.set(false);
            match r {
                Ok(()) => open.set(false),
                Err(e) => error.set(Some(e)),
            }
        });
    });
    view! {
        <Sheet open=open on_close=Callback::new(move |_| open.set(false)) title="New to-do".to_string() width=480.0>
            <div class="pn-form">
                {move || {
                    let opts: Vec<SelectOption> = t
                        .projects
                        .get()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|p| SelectOption::new(p.project_id, p.project_display_name))
                        .collect();
                    view! { <Select options=opts value=project on_change=Callback::new(move |v| project.set(v)) placeholder="Project" /> }
                }}
                <span class="t-label">"Template"</span>
                <Select
                    options=TEMPLATES.iter().map(|x| SelectOption::new(x.id, x.label)).collect()
                    value=template
                    on_change=Callback::new(move |v: String| pick(&v))
                />
                <TextInput value=title placeholder="Title" autofocus=true on_enter=submit />
                <textarea
                    class="pn-msg"
                    placeholder="Description (markdown)"
                    prop:value=move || desc.get()
                    on:input=move |e| desc.set(event_target_value(&e))
                ></textarea>
                <span class="t-label">"Category"</span>
                <TextInput value=category placeholder="e.g. bug, feature, docs" />
                <div class="pn-form-row">
                    <Select
                        options=PRIORITIES.iter().map(|(v, l)| SelectOption::new(*v, *l)).collect()
                        value=priority
                        on_change=Callback::new(move |v| priority.set(v))
                        chip=true
                    />
                    <Select
                        options=STATUSES.iter().map(|(v, l, _)| SelectOption::new(*v, *l)).collect()
                        value=status
                        on_change=Callback::new(move |v| status.set(v))
                        chip=true
                    />
                </div>
                {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
                <div class="pn-confirm-row">
                    <Button label="Cancel" on_press=Callback::new(move |_| open.set(false)) />
                    <Button
                        kind=ButtonKind::Primary
                        label="Create to-do"
                        disabled=Signal::derive(move || busy.get() || title.get().trim().is_empty())
                        on_press=submit
                    />
                </div>
            </div>
        </Sheet>
    }
}

/// An agent holding a to-do: its session title, heartbeat or stale note, and a link to it.
#[component]
fn ClaimRow(claim: crate::state::tasks::Claim) -> impl IntoView {
    let app = state::get();
    let session = app
        .active_host()
        .and_then(|h| app.agents.get_untracked(&h, &claim.agent_id));
    let title = session
        .as_ref()
        .map(|s| s.agent.title_or_untitled())
        .unwrap_or_else(|| claim.agent_id.clone());
    let sub = if claim.stale {
        "agent stopped · claim is stale".to_owned()
    } else {
        let at = claim
            .last_heartbeat
            .as_deref()
            .map(super::util::ago)
            .unwrap_or_default();
        format!("heartbeat {at}")
    };
    let id = claim.agent_id.clone();
    view! {
        <div class="pn-claim">
            <Icon ico=Ico::Bot size=13.0 class=if claim.stale { "faint" } else { "violet" } />
            <div class="pn-claim-text">
                <span class="pn-claim-title">{title}</span>
                <span class="t-mono faint pn-small">{sub}</span>
            </div>
            {session.is_some().then(|| view! {
                <button class="pn-link t-mono" on:click=move |_| {
                    store().open.set(None);
                    app.ui.set_tool(state::Tool::Sessions);
                    app.ui.select(Some(id.clone()));
                }>"Open session"</button>
            })}
        </div>
    }
}

#[component]
fn TodoDetailSheet() -> impl IntoView {
    let t = store();
    let ask = RwSignal::new(None::<Ask>);
    let open = Signal::derive(move || t.open.with(|o| o.is_some()));
    let current = Memo::new(move |_| {
        let (p, id) = t.open.get()?;
        t.find(&p, &id).map(|todo| (p, todo))
    });
    let title = RwSignal::new(String::new());
    let desc = RwSignal::new(String::new());
    let category = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    Effect::new(move |prev: Option<Option<String>>| {
        let id = t.open.get().map(|(_, id)| id);
        if prev.as_ref() != Some(&id) {
            if let Some((_, todo)) = current.get_untracked() {
                title.set(todo.title);
                desc.set(todo.description);
                category.set(todo.category.unwrap_or_default());
            }
            error.set(None);
        }
        id
    });
    let save = move || {
        let Some((pid, todo)) = current.get_untracked() else {
            return;
        };
        let (ti, de) = (title.get_untracked(), desc.get_untracked());
        let cat = category.get_untracked().trim().to_owned();
        let cat = (!cat.is_empty()).then_some(cat);
        if ti.trim().is_empty()
            || (ti == todo.title && de == todo.description && cat == todo.category)
        {
            return;
        }
        spawn_local(async move {
            if let Err(e) = t
                .update(
                    pid,
                    todo.id,
                    json!({ "title": ti.trim(), "description": de, "category": cat }),
                )
                .await
            {
                error.set(Some(e));
            }
        });
    };
    view! {
        <Sheet open=open on_close=Callback::new(move |_| t.open.set(None)) width=520.0>
            {move || current.get().map(|(pid, todo)| {
                let (p1, id1, ti1, from1) =
                    (pid.clone(), todo.id.clone(), todo.title.clone(), todo.status.clone());
                let (p2, id2, ti2) = (pid.clone(), todo.id.clone(), todo.title.clone());
                let (p3, id3) = (pid.clone(), todo.id.clone());
                view! {
                    <div class="pn-form">
                        <span class="t-label">{format!("{} · {}", t.project_name(&pid).unwrap_or_default(), todo.id)}</span>
                        <input
                            class="input pn-todo-title"
                            prop:value=move || title.get()
                            on:input=move |e| title.set(event_target_value(&e))
                            on:blur=move |_| save()
                        />
                        <textarea
                            class="pn-msg pn-todo-desc"
                            placeholder="Description"
                            prop:value=move || desc.get()
                            on:input=move |e| desc.set(event_target_value(&e))
                            on:blur=move |_| save()
                        ></textarea>
                        <span class="t-label">"Category"</span>
                        <input
                            class="input"
                            aria-label="Category"
                            placeholder="e.g. bug, feature, docs"
                            prop:value=move || category.get()
                            on:input=move |e| category.set(event_target_value(&e))
                            on:blur=move |_| save()
                        />
                        <div class="pn-form-row">
                            <Select
                                options=STATUSES.iter().map(|(v, l, _)| SelectOption::new(*v, *l)).collect()
                                value=todo.status.clone()
                                on_change=Callback::new(move |v: String| {
                                    spawn_local(move_todo(
                                        p1.clone(),
                                        id1.clone(),
                                        ti1.clone(),
                                        from1.clone(),
                                        v,
                                    ));
                                })
                                chip=true
                            />
                            <Select
                                options=PRIORITIES.iter().map(|(v, l)| SelectOption::new(*v, *l)).collect()
                                value=todo.priority.clone()
                                on_change=Callback::new(move |v: String| {
                                    let (p, id) = (p3.clone(), id3.clone());
                                    spawn_local(async move {
                                        if let Err(e) = store().update(p, id, json!({ "priority": v })).await {
                                            error.set(Some(e));
                                        }
                                    });
                                })
                                chip=true
                            />
                            <span class="spacer"></span>
                            <Button
                                kind=ButtonKind::Danger
                                label="Delete"
                                icon=Ico::X
                                on_press=Callback::new(move |_| {
                                    let (p, id) = (p2.clone(), id2.clone());
                                    ask.set(Some(Ask::new(
                                        format!("Delete “{ti2}”?"),
                                        "Removes the to-do for every agent on this host.",
                                        "Delete",
                                        move || {
                                            let (p, id) = (p.clone(), id.clone());
                                            spawn_local(async move {
                                                if let Err(e) = store().delete(p, id).await {
                                                    toast_err("Couldn't delete the to-do".into(), e);
                                                }
                                            });
                                        },
                                    ).danger()))
                                })
                            />
                        </div>
                        <span class="t-label">"Agents"</span>
                        {todo.claims.is_empty().then(|| view! {
                            <span class="pn-muted pn-small-text">
                                "Unclaimed. Agents on this host pick up Ready items through the to-do tools."
                            </span>
                        })}
                        {todo.claims.iter().cloned().map(|c| view! { <ClaimRow claim=c /> }).collect_view()}
                        {todo.last_progress.clone().map(|p| {
                            let n = todo.progress_count.map(|n| format!(" · {n}")).unwrap_or_default();
                            let at = p["at"].as_str().map(super::util::ago).unwrap_or_default();
                            view! {
                                <span class="t-label">{format!("Latest progress{n}")}</span>
                                <span class="pn-muted pn-small-text">
                                    {p["note"].as_str().unwrap_or_default().to_owned()}
                                    <span class="t-mono faint pn-small">{format!("  {at}")}</span>
                                </span>
                            }
                        })}
                        {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
                    </div>
                }
            })}
        </Sheet>
        <Confirm ask=ask />
    }
}

//! Source control › Branches: the project's merged, upstream-gone and stale branches and
//! leftover worktrees, ticked and deleted after a confirm (a second, explicit one when remote
//! branches are included). Active and protected branches are listed folded, read-only.
//! State in `state::branches`.

use leptos::prelude::*;

use super::util::plural;
use crate::components::{Button, ButtonKind, Checkbox, Ico, Switch};
use crate::shell::panel_head::PanelHead;
use crate::state::branches::{cwd, group, selectable, store, GroupId, Item};
use crate::state::checkout::base_name;

/// "3d ago" from an ISO time.
fn ago(iso: &str) -> String {
    let ms = js_sys::Date::parse(iso);
    if ms.is_nan() {
        return String::new();
    }
    let mins = ((js_sys::Date::now() - ms) / 60_000.0).floor().max(0.0);
    match mins {
        m if m < 1.0 => "just now".into(),
        m if m < 60.0 => format!("{m}m ago"),
        m if m < 1440.0 => format!("{}h ago", (m / 60.0).floor()),
        m => format!("{}d ago", (m / 1440.0).floor()),
    }
}

/// Confirm steps before a delete.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    None,
    Confirm,
    Remote,
}

/// Settings › Project › Branches. Hidden behind a note on hosts without branch hygiene.
#[component]
pub fn BranchesSettings() -> impl IntoView {
    view! {
        <Show
            when=crate::state::branches::available
            fallback=|| view! { <span class="set-muted">"This host can’t clean up branches. Update its daemon first."</span> }
        >
            <BranchesView />
        </Show>
    }
}

#[component]
pub fn BranchesView() -> impl IntoView {
    let b = store();
    let step = RwSignal::new(Step::None);
    let project = Memo::new(move |_| cwd());
    Effect::new(move |prev: Option<Option<String>>| {
        let c = project.get();
        if prev.as_ref() != Some(&c) && c.is_some() {
            untrack(|| {
                let stale = b
                    .report
                    .with(|r| r.as_ref().map(|r| Some(&r.cwd) != c.as_ref()))
                    .unwrap_or(true);
                if stale {
                    b.load(Some(false));
                }
            });
        }
        c
    });
    Effect::new(move |_| {
        if b.picked.with(Vec::is_empty) || b.deleting.get() {
            step.set(Step::None);
        }
    });
    let n_remote = move || b.chosen().iter().filter(|i| i.remote()).count();
    view! {
        <div class="sto br">
            <PanelHead title=Signal::derive(move || {
                project.get().map(|c| format!("Branches · {}", base_name(&c))).unwrap_or_else(|| "Branches".into())
            })>
                <Button
                    label="Refresh"
                    kind=ButtonKind::Ghost
                    icon=Ico::RefreshCw
                    disabled=Signal::derive(move || b.busy() || project.get().is_none())
                    on_press=Callback::new(move |_| b.load(Some(true)))
                />
            </PanelHead>
            <div class="panel-scroll br-body">
                {move || project.get().is_none().then(|| view! { <div class="pn-note">"open a project to see its branches"</div> })}
                {move || b.error.get().map(|e| view! { <div class="pn-error-inline t-mono">{e}</div> })}
                <Summary />
                <AutoClean />
                <Outcome />
                {move || (b.report.with(Option::is_none) && b.loading.get()).then(|| view! {
                    <div class="sto-an-empty">
                        <span class="sto-wait-dot"></span>
                        <b>"Reading branches"</b>
                        {move || match b.progress.get() {
                            Some(p) => view! {
                                <span class="faint t-mono sto-small br-progress">{p.label()}</span>
                                {p.count().map(|c| view! { <span class="faint t-mono sto-small">{c}</span> })}
                            }.into_any(),
                            None => view! {
                                <span class="faint">"Checking which branches are merged, which lost their upstream and which worktrees are finished."</span>
                            }.into_any(),
                        }}
                    </div>
                })}
                <div class="br-groups" class:busy=move || b.busy()>
                    {move || {
                        let items = b.report.with(|r| r.as_ref().map(|r| r.items.clone()))?;
                        let groups = group(&items);
                        if !groups.iter().any(|(g, l)| l.iter().any(|i| selectable(*g, i))) {
                            return Some(view! { <div class="sto-empty faint">"Nothing to clean up. Every branch is active or protected."</div> }.into_any());
                        }
                        Some(groups.into_iter().map(|(g, list)| view! { <Group g=g list=list /> }).collect_view().into_any())
                    }}
                </div>
            </div>
            <Show when=move || b.report.with(Option::is_some)>
                <div class="br-foot">
                    {move || match step.get() {
                        Step::None => view! {
                            <div class="sto-clean-foot">
                                <span class="t-mono sto-small" style="color:var(--mint)">
                                    {move || format!("Selected: {}", b.picked.with(Vec::len))}
                                </span>
                                <span class="sp"></span>
                                <Button
                                    label=Signal::derive(move || if b.deleting.get() { "Deleting…".to_string() } else { "Delete selected".to_string() })
                                    kind=ButtonKind::Primary
                                    icon=Ico::Trash2
                                    disabled=Signal::derive(move || b.busy() || b.picked.with(Vec::is_empty))
                                    on_press=Callback::new(move |_| step.set(Step::Confirm))
                                />
                            </div>
                        }.into_any(),
                        Step::Confirm => view! {
                            <div class="sto-confirm cut cut-stroke">
                                <b>{move || format!("Delete {}?", plural(b.chosen().len(), "item"))}</b>
                                <p class="muted">"Local branches are deleted with git branch -D and worktree checkouts are removed. The host re-checks each one first and skips anything with new work."</p>
                            </div>
                            <div class="sto-clean-foot">
                                <span class="sp"></span>
                                <Button label="Back" kind=ButtonKind::Ghost on_press=Callback::new(move |_| step.set(Step::None)) />
                                <Button
                                    label=Signal::derive(move || if n_remote() > 0 { "Continue".to_string() } else { "Delete".to_string() })
                                    kind=ButtonKind::Danger
                                    on_press=Callback::new(move |_| if n_remote() > 0 { step.set(Step::Remote) } else { step.set(Step::None); b.delete(false); })
                                />
                            </div>
                        }.into_any(),
                        Step::Remote => view! {
                            <div class="sto-confirm cut cut-stroke">
                                <b>{move || format!("Also delete {} on the remote?", plural(n_remote(), "remote branch"))}</b>
                                <p class="muted">"Remote branches are deleted for everyone who uses this repository. This can't be undone from here."</p>
                                <ul class="br-remote t-mono sto-small">
                                    {move || b.chosen().into_iter().filter(Item::remote).map(|i| view! { <li>{i.name}</li> }).collect_view()}
                                </ul>
                            </div>
                            <div class="sto-clean-foot">
                                <span class="sp"></span>
                                <Button label="Back" kind=ButtonKind::Ghost on_press=Callback::new(move |_| step.set(Step::None)) />
                                <Button
                                    label="Delete, including remote"
                                    kind=ButtonKind::Danger
                                    on_press=Callback::new(move |_| { step.set(Step::None); b.delete(true); })
                                />
                            </div>
                        }.into_any(),
                    }}
                </div>
            </Show>
        </div>
    }
}

/// Counts per category and when the report was made.
#[component]
fn Summary() -> impl IntoView {
    let b = store();
    move || {
        let r = b.report.get()?;
        let pills = [
            ("Merged", r.counts.merged, "var(--mint)"),
            ("Upstream gone", r.counts.gone, "var(--amber)"),
            ("Stale", r.counts.stale, "var(--amber)"),
            ("Worktrees", r.counts.worktrees, "var(--cyan)"),
            ("Active", r.counts.active, "var(--muted)"),
            ("Protected", r.counts.protected, "var(--muted)"),
        ];
        Some(view! {
            <div class="br-sum">
                <div class="sto-row">
                    <span class="t-label">{format!("{} cleanable", r.cleanable)}</span>
                    <span class="t-mono faint sto-small">
                        {move || if b.loading.get() { "reading…".to_string() } else { format!("Checked {}", ago(&r.generated_at)) }}
                    </span>
                </div>
                <div class="sto-pills">
                    {pills.into_iter().map(|(l, n, tone)| view! {
                        <span class="sto-pill t-mono" style=format!("--tone:{tone}")>{format!("{l} {n}")}</span>
                    }).collect_view()}
                </div>
                {(!r.bases.is_empty() || !r.gh_available).then(|| view! {
                    <span class="faint sto-small">
                        {(!r.bases.is_empty()).then(|| format!("Merged into {}. ", r.bases.join(", ")))}
                        {(!r.gh_available).then_some("gh is not available, so squash-merged PRs show as stale.")}
                    </span>
                })}
            </div>
        })
    }
}

#[component]
fn AutoClean() -> impl IntoView {
    let b = store();
    move || {
        let s = b.settings.get()?;
        let on = s.auto_clean_local;
        Some(view! {
            <label class="br-auto">
                <span class="sto-an-text">
                    <span class="sto-an-name">"Auto-clean merged local branches and worktrees"</span>
                    <span class="faint sto-small">"Runs on the host every so often. Remote branches are never deleted automatically."</span>
                </span>
                <Switch value=Signal::derive(move || on) on_change=Callback::new(move |v| b.set_auto(v)) aria_label="Auto-clean merged local branches and worktrees" />
            </label>
        })
    }
}

#[component]
fn Outcome() -> impl IntoView {
    let b = store();
    move || {
        let o = b.outcome.get()?;
        Some(view! {
            <div class="sto-an-done">
                <span class="t-mono" style="color:var(--mint)">{format!("Deleted {}", o.removed)}</span>
                {(!o.failed.is_empty()).then(|| view! {
                    <span class="muted sto-small">{format!(" · {} skipped", o.failed.len())}</span>
                    <ul class="sto-skipped t-mono sto-small">
                        {o.failed.iter().map(|f| view! { <li><span class="sto-trunc">{f.clone()}</span></li> }).collect_view()}
                    </ul>
                })}
            </div>
        })
    }
}

#[component]
fn Group(g: GroupId, list: Vec<Item>) -> impl IntoView {
    let b = store();
    let ids: Vec<String> = list
        .iter()
        .filter(|i| selectable(g, i))
        .map(|i| i.id.clone())
        .collect();
    let n = list.len();
    let rows = list
        .into_iter()
        .map(|i| view! { <Row g=g i=i /> })
        .collect_view();
    if g.read_only() {
        return view! {
            <details class="sto-an-more br-group">
                <summary class="t-label">{format!("{} · {n}", g.label())}<span class="faint sto-small">{format!("  {}", g.why())}</span></summary>
                <div class="sto-an-list">{rows}</div>
            </details>
        }
        .into_any();
    }
    let all = ids.clone();
    let all_on = Memo::new(move |_| {
        let all = all.clone();
        b.picked
            .with(|p| !all.is_empty() && all.iter().all(|id| p.contains(id)))
    });
    view! {
        <section class="br-group">
            <label class="br-ghead">
                <Checkbox
                    checked=all_on
                    disabled=Signal::derive(move || b.busy())
                    aria_label=format!("Select all {}", g.label())
                    on_change=Callback::new(move |_| b.toggle_all(ids.clone()))
                />
                <span class="t-label">{g.label()}</span>
                <span class="sto-pill t-mono">{n}</span>
                <span class="faint sto-small br-why">{g.why()}</span>
            </label>
            <div class="sto-an-list">{rows}</div>
        </section>
    }
    .into_any()
}

#[component]
fn Row(g: GroupId, i: Item) -> impl IntoView {
    let b = store();
    let can = selectable(g, &i);
    let id = i.id.clone();
    let on = Memo::new(move |_| b.picked.with(|p| p.contains(&id)));
    let id = i.id.clone();
    let kind = match i.kind.as_str() {
        "remote" => "remote",
        "worktree" => "worktree",
        _ => "local",
    };
    let sub = match &i.path {
        Some(p) => format!("{} · {}", i.reason, p),
        None => i.reason.clone(),
    };
    view! {
        <label class="sto-an-row br-row" class:off=move || can && !on.get() class:ro=!can>
            {can.then(|| view! {
                <Checkbox
                    checked=on
                    disabled=Signal::derive(move || b.busy())
                    aria_label=i.name.clone()
                    on_change=Callback::new(move |_| b.toggle(&id))
                />
            })}
            <span class="sto-an-text">
                <span class="sto-an-name">
                    <span class="sto-trunc t-mono">{i.name.clone()}</span>
                    {(kind != "local").then(|| view! {
                        <span class="sto-pill t-mono" style=if kind == "remote" { "--tone:var(--coral)" } else { "--tone:var(--cyan)" }>{kind}</span>
                    })}
                </span>
                <span class="faint sto-small sto-trunc" title=sub.clone()>{sub.clone()}</span>
            </span>
            <span class="t-mono faint sto-small br-age">{i.last_commit_at.as_deref().map(ago).unwrap_or_default()}</span>
        </label>
    }
}

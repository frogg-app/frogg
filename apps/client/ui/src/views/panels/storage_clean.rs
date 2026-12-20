//! Storage › Clean up: Analyse lists what the host can free by category (size, reason,
//! checkbox), Clean selected removes the ticked ones after a confirm. State in
//! `state::disk_clean`.

use leptos::prelude::*;

use crate::components::{Button, ButtonKind, Ico};
use crate::state::disk::short;
use crate::state::disk_clean::{store, Phase};

fn ago(ms: f64) -> String {
    let mins = ((js_sys::Date::now() - ms) / 60_000.0).floor().max(0.0);
    match mins {
        m if m < 1.0 => "just now".into(),
        m if m < 60.0 => format!("{m}m ago"),
        m if m < 1440.0 => format!("{}h ago", (m / 60.0).floor()),
        m => format!("{}d ago", (m / 1440.0).floor()),
    }
}

#[component]
pub fn CleanUp() -> impl IntoView {
    let c = store();
    let confirming = RwSignal::new(false);
    Effect::new(move |_| {
        if c.phase.get() != Phase::Ready {
            confirming.set(false);
        }
    });
    let total = move || {
        c.analysis
            .with(|a| {
                a.as_ref()
                    .map(|a| a.groups.iter().map(|g| g.bytes).sum::<f64>())
            })
            .unwrap_or(0.0)
    };
    let chosen_bytes = move || c.chosen().iter().map(|g| g.bytes).sum::<f64>();
    let has = move || c.analysis.with(Option::is_some);
    view! {
        <div class="sto-an">
            <div class="sto-row sto-an-head">
                <span class="t-label">"Clean up"</span>
                <span class="t-mono faint sto-small">
                    {move || match c.phase.get() {
                        Phase::Analysing => "analysing…".to_string(),
                        Phase::Cleaning => "cleaning…".to_string(),
                        _ => c.analysis.with(|a| a.as_ref().map(|a| format!("Analysed {} · {} reclaimable", ago(a.at), short(total())))).unwrap_or_default(),
                    }}
                </span>
                <span class="sp"></span>
                <Show when=has>
                    <Button
                        label="Analyse again"
                        kind=ButtonKind::Ghost
                        icon=Ico::RefreshCw
                        disabled=Signal::derive(move || c.busy())
                        on_press=Callback::new(move |_| c.analyse())
                    />
                </Show>
            </div>
            {move || c.error.get().map(|e| view! { <div class="pn-error-inline t-mono">{e}</div> })}
            {move || c.analysis.with(|a| a.as_ref().map(|a| a.errors.clone())).unwrap_or_default().into_iter().map(|e| view! {
                <div class="pn-error-inline t-mono">{e}</div>
            }).collect_view()}
            {move || (!has() && c.phase.get() != Phase::Analysing).then(|| {
                view! {
                    <div class="sto-an-empty">
                        <b>"What can Frogg remove safely?"</b>
                        <span class="faint">"Analyse lists finished worktrees, build outputs, caches, old logs and temp leftovers with their sizes. Nothing is deleted until you confirm."</span>
                        <Button label="Analyse" kind=ButtonKind::Primary icon=Ico::Search on_press=Callback::new(move |_| c.analyse()) />
                    </div>
                }
            })}
            <Show when=move || c.phase.get() == Phase::Analysing>
                <Progress rows=Signal::derive(move || !has()) />
            </Show>
            <Show when=has>
                <Outcome />
                <div class="sto-an-list" class:busy=move || c.busy()>
                    {move || {
                        let groups = c.analysis.with(|a| a.as_ref().map(|a| a.groups.clone()).unwrap_or_default());
                        if groups.is_empty() {
                            return view! { <div class="sto-empty faint">"Nothing to clean right now."</div> }.into_any();
                        }
                        groups.into_iter().map(|g| {
                            let id = g.id;
                            let on = Memo::new(move |_| c.picked.with(|p| p.contains(&id)));
                            view! {
                                <label class="sto-an-row" class:off=move || !on.get()>
                                    <input
                                        type="checkbox"
                                        prop:checked=on
                                        disabled=move || c.busy()
                                        on:change=move |_| c.toggle(id)
                                    />
                                    <span class="sto-an-text">
                                        <span class="sto-an-name">
                                            {g.label}
                                            {(g.count > 0).then(|| view! { <span class="sto-pill t-mono">{format!("{}", g.count)}</span> })}
                                        </span>
                                        <span class="faint sto-small">{g.why}</span>
                                    </span>
                                    <span class="t-mono sto-an-size">{short(g.bytes)}</span>
                                </label>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
                <Show when=move || c.phase.get() == Phase::Cleaning>
                    <JobBar />
                </Show>
                <Show
                    when=move || confirming.get()
                    fallback=move || view! {
                        <div class="sto-clean-foot">
                            <span class="t-mono sto-small" style="color:var(--mint)">
                                {move || format!("Selected: {} of {}", short(chosen_bytes()), short(total()))}
                            </span>
                            <span class="sp"></span>
                            <Button
                                label=Signal::derive(move || if c.phase.get() == Phase::Cleaning { "Cleaning…".to_string() } else { "Clean selected".to_string() })
                                kind=ButtonKind::Primary
                                icon=Ico::Trash2
                                disabled=Signal::derive(move || c.busy() || c.picked.with(Vec::is_empty))
                                on_press=Callback::new(move |_| confirming.set(true))
                            />
                        </div>
                    }
                >
                    <div class="sto-confirm cut cut-stroke">
                        <b>{move || {
                            let n = c.chosen().len();
                            format!("Clean {n} {} and free about {}?", if n == 1 { "category" } else { "categories" }, short(chosen_bytes()))
                        }}</b>
                        <p class="muted">"Files are deleted from disk. Branches stay; caches and build outputs rebuild on the next run. The host re-checks every item first and skips anything that changed."</p>
                    </div>
                    <div class="sto-clean-foot">
                        <span class="sp"></span>
                        <Button label="Back" kind=ButtonKind::Ghost on_press=Callback::new(move |_| confirming.set(false)) />
                        <Button
                            label=Signal::derive(move || format!("Clean {}", short(chosen_bytes())))
                            kind=ButtonKind::Danger
                            on_press=Callback::new(move |_| { confirming.set(false); c.clean(); })
                        />
                    </div>
                </Show>
                <Kept />
                <Owned />
            </Show>
        </div>
    }
}

/// The running Analyse: what is being checked, how far it is, and (`rows`, the first time) the
/// categories as they are found. A later run keeps the previous result below instead.
#[component]
fn Progress(rows: Signal<bool>) -> impl IntoView {
    let live = store().live;
    let found = Memo::new(move |_| live.with(|l| l.found()));
    let total = move || found.with(|f| f.iter().map(|g| g.bytes).sum::<f64>());
    view! {
        <div class="sto-card cut cut-stroke sto-an-live">
            <div class="sto-an-live-top">
                <div>
                    <div class="t-label">"Reclaimable so far"</div>
                    <div class="sto-card-value">{move || short(total())}</div>
                </div>
                <span class="sp"></span>
                <span class="t-mono faint sto-small">
                    {move || live.with(|l| {
                        let count = l.total.map(|t| format!("{} of {t} checked", l.completed.min(t)));
                        let size = (l.scanned > 0.0).then(|| format!("{} measured", short(l.scanned)));
                        [count, size].into_iter().flatten().collect::<Vec<_>>().join(" · ")
                    })}
                </span>
            </div>
            <div class="sto-prog" class:wait=move || live.with(|l| l.fraction() == 0.0)>
                <i style=move || format!("width:{:.1}%", live.with(|l| l.fraction()) * 100.0)></i>
            </div>
            <div class="sto-row sto-an-step" aria-live="off">
                <span class="sto-wait-dot"></span>
                <span class="t-mono faint sto-small sto-trunc">{move || live.with(|l| l.step())}</span>
            </div>
        </div>
        <Show when=move || rows.get() && found.with(|f| !f.is_empty())>
            <div class="sto-an-list">
                <For each=move || found.get() key=|f| f.id let:f>
                    {
                        let id = f.id;
                        let now = Memo::new(move |_| found.with(|v| v.iter().find(|x| x.id == id).map(|x| (x.bytes, x.count))).unwrap_or_default());
                        view! {
                            <div class="sto-an-row live">
                                <span class="sto-an-text">
                                    <span class="sto-an-name">
                                        {f.label}
                                        {move || (now.get().1 > 0).then(|| view! { <span class="sto-pill t-mono">{now.get().1}</span> })}
                                    </span>
                                </span>
                                <span class="t-mono sto-an-size">{move || short(now.get().0)}</span>
                            </div>
                        }
                    }
                </For>
            </div>
        </Show>
    }
}

/// The background cleanup's progress: bar, items and space freed so far, current item.
#[component]
pub fn JobBar(#[prop(optional)] hint: bool) -> impl IntoView {
    let job = crate::state::disk_job::job();
    move || {
        let j = job.get()?;
        Some(view! {
            <div class="sto-job">
                <div class="sto-row">
                    <span class="sto-wait-dot"></span>
                    <span class="t-mono sto-small">{format!("{} of {} items", j.completed, j.total)}</span>
                    <span class="sp"></span>
                    <span class="t-mono sto-small" style="color:var(--mint)">{format!("{} freed", short(j.bytes_freed))}</span>
                </div>
                <div class="sto-prog"><i style=format!("width:{:.1}%", j.fraction() * 100.0)></i></div>
                <div class="faint sto-small sto-trunc t-mono">
                    {j.current.map(|c| format!("Removing {c}")).unwrap_or_else(|| "Re-checking on the host…".into())}
                </div>
                {hint.then(|| view! { <div class="faint sto-small">"Runs in the background. Close this and keep working; a notification says when it is done."</div> })}
            </div>
        })
    }
}

/// "Freed 12.4G · 9 removed · 1 skipped" after a clean.
#[component]
fn Outcome() -> impl IntoView {
    let c = store();
    move || {
        let o = c.outcome.get()?;
        Some(view! {
            <div class="sto-an-done">
                <span class="t-mono" style="color:var(--mint)">{format!("Freed {}", short(o.freed))}</span>
                <span class="muted sto-small">{format!(" · {} removed{}", o.removed, if o.failed.is_empty() { String::new() } else { format!(" · {} skipped", o.failed.len()) })}</span>
                {(!o.failed.is_empty()).then(|| view! {
                    <ul class="sto-skipped t-mono sto-small">
                        {o.failed.iter().map(|f| view! { <li><span class="sto-trunc">{f.clone()}</span></li> }).collect_view()}
                    </ul>
                })}
            </div>
        })
    }
}

/// Candidates the host refused, folded away.
#[component]
fn Kept() -> impl IntoView {
    let c = store();
    move || {
        let kept = c.analysis.with(|a| a.as_ref().map(|a| a.kept.clone()))?;
        (!kept.is_empty()).then(|| view! {
            <details class="sto-an-more">
                <summary class="t-label">{format!("Kept by the host · {}", kept.len())}</summary>
                <div class="sto-items">
                    {kept.into_iter().map(|i| view! {
                        <div class="sto-item kept">
                            <span class="t-mono sto-trunc sto-item-path" title=i.path.clone()>{i.path.clone()}</span>
                            <span class="faint sto-small">{crate::state::disk::reason_text(i.reason.as_deref().unwrap_or(""))}</span>
                            <span class="t-mono n">{short(i.bytes)}</span>
                        </div>
                    }).collect_view()}
                </div>
            </details>
        })
    }
}

/// Frogg-owned areas the host measures but does not clean.
#[component]
fn Owned() -> impl IntoView {
    let c = store();
    move || {
        let owned = c.analysis.with(|a| a.as_ref().map(|a| a.owned.clone()))?;
        (!owned.is_empty()).then(|| {
            view! {
                <div class="sto-an-owned">
                    <div class="sto-row">
                        <span class="t-label">"Also owned by Frogg"</span>
                        <span class="faint sto-small">"measured only, not cleaned here"</span>
                    </div>
                    {owned.into_iter().map(|o| view! {
                        <div class="sto-an-orow">
                            <span class="muted">{o.label}</span>
                            <span class="sp"></span>
                            <span class="t-mono faint">{short(o.bytes)}</span>
                        </div>
                    }).collect_view()}
                </div>
            }
        })
    }
}

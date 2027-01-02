//! Storage › Clean up: what the last scan found that can go, in groups that open to their items,
//! each with its own tick. Clean selected removes the ticked ones after a confirm. State in
//! `state::disk_clean`.

use leptos::prelude::*;

use super::util::{Ask, Confirm};
use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::state::disk::{self, short};
use crate::state::disk_clean::{bytes_of, distinct, offer, store, Group, Item, Offer};

fn used_text(ms: f64) -> String {
    let hours = ((js_sys::Date::now() - ms) / 3_600_000.0).floor().max(0.0);
    match hours {
        h if h < 1.0 => "used just now".into(),
        h if h < 24.0 => format!("used {h}h ago"),
        h => format!("used {}d ago", (h / 24.0).floor()),
    }
}

/// A checkbox that can also show "some of them".
#[component]
fn Tick(
    #[prop(into)] on: Signal<bool>,
    #[prop(optional, into)] some: Signal<bool>,
    label: String,
    on_change: Callback<bool>,
) -> impl IntoView {
    let c = store();
    view! {
        <input
            type="checkbox"
            aria-label=label
            prop:checked=on
            prop:indeterminate=move || some.get() && !on.get()
            disabled=c.cleaning
            on:change=move |ev| on_change.run(event_target_checked(&ev))
        />
    }
}

#[component]
pub fn CleanUp() -> impl IntoView {
    let c = store();
    let s = disk::store();
    let ask = RwSignal::new(None::<Ask>);
    let found = Memo::new(move |_| {
        s.report.with(|r| {
            r.as_ref()
                .map(|r| offer(r, js_sys::Date::now()))
                .unwrap_or_default()
        })
    });
    let total = Memo::new(move |_| {
        found.with(|o| {
            let all = o.groups.iter().flat_map(|g| g.items.clone());
            bytes_of(&distinct(all.collect()))
        })
    });
    let chosen = Memo::new(move |_| found.with(|o| c.chosen(o)));
    let chosen_bytes = move || chosen.with(|i| bytes_of(i));
    let tick_all = move |on: bool| {
        found.with_untracked(|o| {
            for g in &o.groups {
                c.tick(&g.items, on);
            }
        })
    };
    let confirm = move |_| {
        let items = chosen.get_untracked();
        let size = short(bytes_of(&items));
        let n = items.len();
        ask.set(Some(
            Ask::new(
                format!("Remove {n} {} and free about {size}?", if n == 1 { "item" } else { "items" }),
                "They are deleted from disk. Branches and their commits stay, and build folders are made again by the next build or install. The host checks every item again first and skips any that is in use or has changed.",
                format!("Remove {size}"),
                move || c.clean(items.clone()),
            )
            .danger(),
        ));
    };
    view! {
        <div class="sto-an">
            {move || c.error.get().map(|e| view! { <div class="pn-error-inline t-mono">{e}</div> })}
            <Outcome />
            <Show
                when=move || found.with(|o| !o.groups.is_empty())
                fallback=|| view! { <div class="sto-empty faint">"Nothing to clean right now."</div> }
            >
                <div class="sto-row sto-an-head">
                    <span class="faint sto-small">
                        {move || if s.scanning.get() {
                            "From the last scan. The list updates when this scan is done."
                        } else {
                            "Open a row to pick single items."
                        }}
                    </span>
                    <span class="sp"></span>
                    <Button label="Recommended" kind=ButtonKind::Ghost disabled=c.cleaning on_press=Callback::new(move |_| c.advise()) />
                    <Button label="All" kind=ButtonKind::Ghost disabled=c.cleaning on_press=Callback::new(move |_| tick_all(true)) />
                    <Button label="None" kind=ButtonKind::Ghost disabled=c.cleaning on_press=Callback::new(move |_| tick_all(false)) />
                </div>
                <div class="sto-an-list" class:busy=c.cleaning>
                    <For
                        each=move || found.with(|o| o.groups.iter().map(|g| g.id).collect::<Vec<_>>())
                        key=|id| *id
                        let:id
                    >
                        <GroupRow id=id found=found />
                    </For>
                </div>
                <div class="sto-clean-foot sto-an-foot">
                    <Show when=move || c.cleaning.get() fallback=move || view! {
                        <span class="t-mono sto-small" style="color:var(--mint)">
                            {move || format!("Selected {} of {}", short(chosen_bytes()), short(total.get()))}
                        </span>
                        <span class="sp"></span>
                    }>
                        <div class="sto-an-job"><JobBar /></div>
                    </Show>
                    <Button
                        label=Signal::derive(move || if c.cleaning.get() { "Cleaning…".to_string() } else { "Clean selected".to_string() })
                        kind=ButtonKind::Primary
                        icon=Ico::Trash2
                        disabled=Signal::derive(move || c.cleaning.get() || crate::state::disk_job::running() || chosen.with(Vec::is_empty))
                        on_press=Callback::new(confirm)
                    />
                </div>
            </Show>
            <Kept found=found />
            <Owned found=found />
            <Confirm ask=ask />
        </div>
    }
}

/// One category: a tick for all of it, its size, and its items once opened.
#[component]
fn GroupRow(id: &'static str, found: Memo<Offer>) -> impl IntoView {
    let c = store();
    let group = Memo::new(move |_| found.with(|o| o.groups.iter().find(|g| g.id == id).cloned()));
    let with = move |f: fn(&Group) -> String| group.with(|g| g.as_ref().map(f).unwrap_or_default());
    let items =
        Memo::new(move |_| group.with(|g| g.as_ref().map(|g| g.items.clone()).unwrap_or_default()));
    let on = Memo::new(move |_| {
        items.with(|all| {
            let on: Vec<&Item> = all.iter().filter(|i| c.is_on(i)).collect();
            (on.len(), on.iter().map(|i| i.bytes).sum::<f64>())
        })
    });
    let all = Signal::derive(move || on.get().0 == items.with(Vec::len));
    let some = Signal::derive(move || on.get().0 > 0);
    // A single item needs no list of its own.
    let many = Memo::new(move |_| {
        items.with(|i| {
            i.len() > 1 || matches!(id, "target" | "node_modules" | "worktrees" | "unmerged")
        })
    });
    let open = Memo::new(move |_| many.get() && c.open.with(|o| o.contains(id)));
    let toggle = move |_| {
        if many.get_untracked() {
            c.toggle_open(id);
        }
    };
    view! {
        <div class="sto-an-group" class:open=open>
            <div class="sto-an-row" class:off=move || !some.get()>
                <Tick
                    on=all
                    some=some
                    label=with(|g| g.label.to_owned())
                    on_change=Callback::new(move |v| items.with_untracked(|i| c.tick(i, v)))
                />
                <button class="sto-an-open" aria-expanded=move || many.get().then(|| open.get().to_string()) on:click=toggle>
                    <span class="sto-an-text">
                        <span class="sto-an-name">
                            {move || with(|g| g.label.to_owned())}
                            <Show when=move || many.get()>
                                <span class="sto-pill t-mono">{move || format!("{}/{}", on.get().0, items.with(Vec::len))}</span>
                            </Show>
                        </span>
                        <span class="faint sto-small">{move || with(|g| g.why.to_owned())}</span>
                    </span>
                    <span class="t-mono sto-an-size">
                        {move || short(items.with(|i| bytes_of(i)))}
                        {move || (some.get() && !all.get()).then(|| view! {
                            <span class="faint sto-small">{format!("{} selected", short(on.get().1))}</span>
                        })}
                    </span>
                    <span class="sto-an-chev" class:none=move || !many.get()><Icon ico=Ico::ChevronRight size=14.0 /></span>
                </button>
            </div>
            <Show when=move || open.get()>
                <div class="sto-an-items">
                    <For each=move || items.get() key=|i| (i.key.clone(), i.bytes as u64) let:i>
                        <ItemRow item=i />
                    </For>
                </div>
            </Show>
        </div>
    }
}

#[component]
fn ItemRow(item: Item) -> impl IntoView {
    let c = store();
    let i = StoredValue::new(item.clone());
    let on = Signal::derive(move || i.with_value(|i| c.is_on(i)));
    let detail = [
        item.last_used.map(used_text),
        Some(item.note).filter(|n| !n.is_empty()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    view! {
        <label class="sto-an-item" class:off=move || !on.get() title=item.key>
            <Tick on=on label=item.name.clone() on_change=Callback::new(move |v| i.with_value(|i| c.tick(std::slice::from_ref(i), v))) />
            <span class="sto-an-text">
                <span class="t-mono sto-trunc">{item.name}</span>
                <span class="faint sto-small sto-trunc">{detail}</span>
            </span>
            <span class="t-mono sto-an-size">{short(item.bytes)}</span>
        </label>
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

/// What stays and why, folded away.
#[component]
fn Kept(found: Memo<Offer>) -> impl IntoView {
    move || {
        let kept = found.with(|o| o.kept.clone());
        (!kept.is_empty()).then(|| view! {
            <details class="sto-an-more">
                <summary class="t-label">{format!("Not offered · {} · {}", kept.len(), short(kept.iter().map(|k| k.bytes).sum()))}</summary>
                <div class="sto-items">
                    {kept.into_iter().map(|k| view! {
                        <div class="sto-item kept">
                            <span class="sto-an-text">
                                <span class="t-mono sto-trunc" title=k.path.clone()>{crate::state::disk_job::label_of(&k.path)}</span>
                                <span class="faint sto-small">{k.reason}</span>
                            </span>
                            <span class="t-mono n">{short(k.bytes)}</span>
                        </div>
                    }).collect_view()}
                </div>
            </details>
        })
    }
}

/// Frogg-owned areas the host measures but does not clean.
#[component]
fn Owned(found: Memo<Offer>) -> impl IntoView {
    move || {
        let owned = found.with(|o| o.owned.clone());
        (!owned.is_empty()).then(|| view! {
            <details class="sto-an-more sto-an-owned">
                <summary class="t-label">{format!("Frogg's own data · {}", short(owned.iter().map(|o| o.bytes).sum()))}</summary>
                {owned.into_iter().map(|o| view! {
                    <div class="sto-an-orow">
                        <span class="muted">{o.label}</span>
                        <span class="sp"></span>
                        <span class="t-mono faint">{short(o.bytes)}</span>
                    </div>
                }).collect_view()}
            </details>
        })
    }
}

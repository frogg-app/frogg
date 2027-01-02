//! Archive (design D8–D18): archived sessions across hosts with their disk use, and the
//! actions that manage it — Restore, Clear build files, Shelve, Delete forever. Full width.
//!
//! - Header: totals and a one-click "Clear build files · N GB" (lossless, no confirm).
//! - Host cards (2+ hosts) double as filters; offline hosts show cached sizes, read only.
//! - Filter chips AND together (Eligible, Unpushed, Pinned, On disk); host chips OR.
//! - One list in the chosen order (the `archiveSort` pref), last active first: headed by age for
//!   the time orders and by project for that one. Shelved sessions sit among the rest.
//! - Destructive actions are optimistic behind an 8 s undo toast; guarded rows (pinned,
//!   unpushed, saved changes) need a per-row tick before delete.
//! - Keys: j/k move · x select · r restore · c clear · s shelve · ⌫ delete · z undo · / search
//!   · 1–4 filters · esc clears selection, then filters.

use std::collections::HashSet;

use leptos::ev::KeyboardEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::archived_chats::{ArchivedChat, Open};
use crate::components::{
    Button, ButtonKind, Checkbox, Ico, Icon, Select, SelectOption, Sheet as Dialog,
};
use crate::shell::panel_head::PanelHead;
use crate::state::archive::{online, store, Action, Archive, Entry, RowOp, Sort};
use crate::state::config::{ago, fmt_bytes};
use crate::state::sessions::age_group;
use crate::state::{self};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Filter {
    Eligible,
    Unpushed,
    Pinned,
    OnDisk,
}

impl Filter {
    const ALL: [Filter; 4] = [
        Filter::Eligible,
        Filter::Unpushed,
        Filter::Pinned,
        Filter::OnDisk,
    ];
    fn label(self) -> &'static str {
        match self {
            Filter::Eligible => "Eligible",
            Filter::Unpushed => "Unpushed",
            Filter::Pinned => "Pinned",
            Filter::OnDisk => "On disk",
        }
    }
    fn keep(self, e: &Entry) -> bool {
        match self {
            Filter::Eligible => e.eligible,
            Filter::Unpushed => e.unpushed_commits > 0 || e.has_snapshot,
            Filter::Pinned => e.pinned,
            Filter::OnDisk => e.on_disk(),
        }
    }
}

/// A heading and the rows under it, each with its place in the whole list.
type Section = (Option<String>, Vec<(usize, Row)>);

/// The heading `e` comes under in an order, if that has headings.
fn section(sort: Sort, e: &Entry) -> Option<String> {
    match sort {
        Sort::Recent | Sort::Archived | Sort::Oldest => Some(age_group(sort.time(e)).into()),
        Sort::Project => Some(e.project().into()),
        Sort::Name | Sort::Size => None,
    }
}

/// A row: its host plus the entry.
#[derive(Clone, PartialEq)]
struct Row {
    host: String,
    host_name: String,
    entry: Entry,
}

impl Row {
    fn key(&self) -> (String, String) {
        (self.host.clone(), self.entry.workspace_id.clone())
    }
}

fn gb(n: f64) -> String {
    // `+ 0.0` turns the -0.0 an empty f64 sum yields into 0.
    fmt_bytes(n.max(0.0) + 0.0)
        .replace("GiB", "GB")
        .replace("MiB", "MB")
        .replace("KiB", "KB")
        .replace("TiB", "TB")
}

#[component]
pub fn ArchivePanel() -> impl IntoView {
    let app = state::get();
    let a = store();
    Effect::new(move |_| {
        #[cfg(debug_assertions)]
        if demo_requested() {
            a.load_demo();
            return;
        }
        a.load_all(false);
    });
    // Leaving the panel sends any held actions now, so nothing is lost silently.
    on_cleanup(move || a.flush());

    let filters = RwSignal::new(HashSet::<Filter>::new());
    let host_filter = RwSignal::new(HashSet::<String>::new());
    let search = RwSignal::new(String::new());
    let selected = RwSignal::new(HashSet::<(String, String)>::new());
    let focus = RwSignal::new(0usize);
    let sort = Memo::new(move |_| Sort::from_id(&app.prefs.text("archiveSort")));
    let anchor = RwSignal::new(None::<usize>);
    let guard_sheet = RwSignal::new(None::<Vec<Row>>);
    let search_ref = NodeRef::<leptos::html::Input>::new();
    // The archived session whose chat is open (clicking a row opens it).
    let reading = RwSignal::new(None::<Open>);
    let chats = Memo::new(move |_| reading.with(Option::is_some));
    // Workspaces whose archived chat text matches the search, by host.
    let text_hits = RwSignal::new(HashSet::<(String, String)>::new());
    let hit_seq = StoredValue::new(0u32);
    Effect::new(move |_| {
        let q = search.get();
        let n = hit_seq.get_value() + 1;
        hit_seq.set_value(n);
        if q.trim().len() < 2 {
            text_hits.set(HashSet::new());
            return;
        }
        let hosts: Vec<String> = app
            .hosts
            .hosts
            .get_untracked()
            .into_iter()
            .map(|h| h.id)
            .collect();
        spawn_local(async move {
            crate::plugins::sandbox::sleep(200).await;
            let mut hits = HashSet::new();
            for h in hosts {
                let Some(c) = app
                    .conn
                    .client_of(&h)
                    .filter(|c| c.has_feature("archivedChats"))
                else {
                    continue;
                };
                if hit_seq.get_value() != n {
                    return;
                }
                if let Ok(rows) = c.archive_chats_search(&q, 500, None).await {
                    hits.extend(
                        rows.iter().filter_map(|r| {
                            Some((h.clone(), r["workspaceId"].as_str()?.to_owned()))
                        }),
                    );
                }
            }
            if hit_seq.get_value() == n {
                text_hits.set(hits);
            }
        });
    });
    // Sizes still being measured: poll until they are all in.
    Effect::new(move |_| {
        let measuring = all_rows_measuring(a);
        if measuring && !chats.get() {
            spawn_local(async move {
                crate::plugins::sandbox::sleep(3000).await;
                if all_rows_measuring(a)
                    && !a.by_host.with_untracked(|m| m.values().any(|x| x.loading))
                {
                    a.load_all(false);
                }
            });
        }
    });

    let hosts = Memo::new(move |_| {
        app.hosts
            .hosts
            .get()
            .into_iter()
            .map(|h| (h.id, h.name))
            .collect::<Vec<_>>()
    });
    let multi = Memo::new(move |_| hosts.get().len() > 1);

    let all_rows = Memo::new(move |_| {
        let mut rows = Vec::new();
        for (id, name) in hosts.get() {
            for entry in a.entries(&id) {
                rows.push(Row {
                    host: id.clone(),
                    host_name: name.clone(),
                    entry,
                });
            }
        }
        let sort = sort.get();
        rows.sort_by(|x, y| sort.cmp(&x.entry, &y.entry));
        rows
    });

    // What the list shows, in its order; the keyboard moves through the same.
    let visible = Memo::new(move |_| {
        let f = filters.get();
        let hf = host_filter.get();
        let q = search.get().to_lowercase();
        let hits = text_hits.get();
        all_rows
            .get()
            .into_iter()
            .filter(|r| f.iter().all(|x| x.keep(&r.entry)))
            .filter(|r| hf.is_empty() || hf.contains(&r.host))
            .filter(|r| {
                q.is_empty()
                    || r.entry.title.to_lowercase().contains(&q)
                    || r.entry
                        .branch
                        .as_deref()
                        .unwrap_or("")
                        .to_lowercase()
                        .contains(&q)
                    || r.entry.project().to_lowercase().contains(&q)
                    || r.entry.cwd.to_lowercase().contains(&q)
                    || r.host_name.to_lowercase().contains(&q)
                    || hits.contains(&(r.host.clone(), r.entry.workspace_id.clone()))
            })
            .collect::<Vec<_>>()
    });
    let totals = Memo::new(move |_| {
        let rows = all_rows.get();
        let disk: f64 = rows.iter().map(|r| r.entry.bytes.unwrap_or(0.0)).sum();
        let reclaim: f64 = rows.iter().map(|r| r.entry.reclaimable()).sum();
        let measuring = rows.iter().filter(|r| r.entry.bytes.is_none()).count();
        let stale = hosts.get().iter().any(|(h, _)| !online(h));
        (rows.len(), disk, reclaim, measuring, stale)
    });

    let editable = move |r: &Row| online(&r.host) && a.op(&r.host, &r.entry.workspace_id).is_none();

    // ---- actions ----
    let act = move |rows: Vec<Row>, action: Action| {
        let rows: Vec<Row> = rows.into_iter().filter(|r| editable(r)).collect();
        if action == Action::Delete {
            let guarded: Vec<Row> = rows.iter().filter(|r| r.entry.guarded()).cloned().collect();
            if !guarded.is_empty() {
                guard_sheet.set(Some(rows));
                return;
            }
        }
        let rows: Vec<Row> = match action {
            Action::Prune => rows
                .into_iter()
                .filter(|r| r.entry.state == "full")
                .collect(),
            Action::Shelve => rows.into_iter().filter(|r| r.entry.on_disk()).collect(),
            Action::Delete => rows,
        };
        let mut by_host: Vec<(String, Vec<String>)> = Vec::new();
        for r in rows {
            match by_host.iter_mut().find(|(h, _)| *h == r.host) {
                Some((_, ids)) => ids.push(r.entry.workspace_id),
                None => by_host.push((r.host, vec![r.entry.workspace_id])),
            }
        }
        for (host, ids) in by_host {
            a.queue(&host, ids, action, Vec::new());
        }
        selected.set(HashSet::new());
    };
    let selected_rows = move || {
        let sel = selected.get_untracked();
        all_rows
            .get_untracked()
            .into_iter()
            .filter(|r| sel.contains(&r.key()))
            .collect::<Vec<_>>()
    };
    let focused_row = move || visible.get_untracked().get(focus.get_untracked()).cloned();
    let target_rows = move || {
        let s = selected_rows();
        if s.is_empty() {
            focused_row().into_iter().collect()
        } else {
            s
        }
    };
    let clear_all = move || {
        let rows: Vec<Row> = all_rows
            .get_untracked()
            .into_iter()
            .filter(|r| r.entry.state == "full")
            .collect();
        act(rows, Action::Prune);
    };

    let toggle = move |i: usize, shift: bool| {
        let rows = visible.get_untracked();
        let Some(r) = rows.get(i) else { return };
        let range = match (shift, anchor.get_untracked()) {
            (true, Some(start)) => {
                let (lo, hi) = if start <= i { (start, i) } else { (i, start) };
                rows[lo..=hi].iter().map(Row::key).collect::<Vec<_>>()
            }
            _ => vec![r.key()],
        };
        let on = !selected.with_untracked(|s| s.contains(&r.key()));
        selected.update(|s| {
            for k in range {
                if on {
                    s.insert(k);
                } else {
                    s.remove(&k);
                }
            }
        });
        anchor.set(Some(i));
        focus.set(i);
    };

    let on_key = move |ev: KeyboardEvent| {
        if chats.get_untracked() {
            if ev.key() == "Escape" {
                reading.set(None);
            }
            return;
        }
        let typing = ev
            .target()
            .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::HtmlInputElement>(t).ok())
            .is_some();
        if typing {
            if ev.key() == "Escape" {
                search.set(String::new());
                if let Some(el) = search_ref.get() {
                    let _ = el.blur();
                }
            }
            return;
        }
        if ev.meta_key() || ev.ctrl_key() {
            if ev.key() == "a" {
                ev.prevent_default();
                selected.set(visible.get_untracked().iter().map(Row::key).collect());
            } else if ev.key() == "z" {
                a.undo(None);
            }
            return;
        }
        let n = visible.get_untracked().len();
        let handled = match ev.key().as_str() {
            "j" | "ArrowDown" => {
                focus.update(|f| *f = (*f + 1).min(n.saturating_sub(1)));
                true
            }
            "k" | "ArrowUp" => {
                focus.update(|f| *f = f.saturating_sub(1));
                true
            }
            "x" => {
                toggle(focus.get_untracked(), ev.shift_key());
                true
            }
            "r" => {
                if let Some(r) = focused_row().filter(|r| editable(r)) {
                    a.restore(&r.host, &r.entry);
                }
                true
            }
            "c" => {
                act(target_rows(), Action::Prune);
                true
            }
            "s" => {
                act(target_rows(), Action::Shelve);
                true
            }
            "Backspace" | "Delete" => {
                act(target_rows(), Action::Delete);
                true
            }
            "z" => {
                a.undo(None);
                true
            }
            "/" => {
                if let Some(el) = search_ref.get() {
                    let _ = el.focus();
                }
                true
            }
            k @ ("1" | "2" | "3" | "4") => {
                let f = Filter::ALL[k.parse::<usize>().unwrap_or(1) - 1];
                filters.update(|s| {
                    if !s.remove(&f) {
                        s.insert(f);
                    }
                });
                true
            }
            "Escape" => {
                if !selected.with_untracked(HashSet::is_empty) {
                    selected.set(HashSet::new());
                } else {
                    filters.set(HashSet::new());
                    host_filter.set(HashSet::new());
                }
                true
            }
            _ => false,
        };
        if handled {
            ev.prevent_default();
        }
    };

    // ---- pieces ----
    let header = move || {
        let (count, disk, reclaim, measuring, stale) = totals.get();
        let n_hosts = hosts.get().len();
        let prefix = if stale { "~" } else { "" };
        let sizes = if measuring > 0 {
            format!("≥ {} · measuring {measuring}", gb(disk))
        } else {
            format!("{prefix}{} on disk", gb(disk))
        };
        let scope = if n_hosts > 1 {
            format!("{n_hosts} hosts · {count} sessions · {sizes}")
        } else {
            format!("{count} sessions · {sizes}")
        };
        view! {
            <div class="av-head">
                <span class="t-mono av-totals">{scope}</span>
                {if reclaim > 0.0 {
                    view! {
                        <Button
                            label=format!("Clear build files · {}", gb(reclaim))
                            kind=ButtonKind::Primary
                            on_press=Callback::new(move |_| clear_all())
                        />
                    }
                    .into_any()
                } else if count > 0 {
                    view! {
                        <span class="av-clean">
                            <span class="av-mint"></span>
                            "Nothing to reclaim. Everything archived is cleared or shelved."
                        </span>
                    }
                    .into_any()
                } else {
                    ().into_any()
                }}
            </div>
        }
    };

    let meter = move || {
        let rows = all_rows.get();
        let build: f64 = rows
            .iter()
            .filter(|r| r.entry.bytes.is_some())
            .map(|r| r.entry.reclaimable())
            .sum();
        let disk: f64 = rows.iter().map(|r| r.entry.bytes.unwrap_or(0.0)).sum();
        let source = (disk - build).max(0.0);
        let total = disk.max(1.0);
        view! {
            <div class="av-meter" title=format!("Build output {} · source and git {}", gb(build), gb(source))>
                <span class="av-seg build" style=format!("flex:{}", build / total)></span>
                <span class="av-seg src" style=format!("flex:{}", source / total)></span>
            </div>
            <div class="av-legend t-mono">
                <span><i class="av-dot build"></i>"build output " {gb(build)}</span>
                <span><i class="av-dot src"></i>"source + git " {gb(source)}</span>
            </div>
        }
    };

    let host_cards = move || {
        if !multi.get() {
            return ().into_any();
        }
        hosts
            .get()
            .into_iter()
            .map(|(id, name)| {
                let id2 = id.clone();
                let id3 = id.clone();
                let rows: Vec<Entry> = a.entries(&id);
                let used: f64 = rows.iter().map(|e| e.bytes.unwrap_or(0.0)).sum();
                let reclaim: f64 = rows.iter().map(Entry::reclaimable).sum();
                let up = online(&id);
                let as_of = a
                    .by_host
                    .with(|m| m.get(&id).and_then(|x| x.as_of))
                    .map(|t| crate::state::config::ago_ms(js_sys::Date::now() - t));
                view! {
                    <button
                        class="av-host"
                        class:on=move || host_filter.with(|s| s.contains(&id2))
                        class:off=!up
                        on:click=move |ev| {
                            let id = id3.clone();
                            host_filter.update(|s| {
                                if ev.meta_key() || ev.ctrl_key() {
                                    if !s.remove(&id) {
                                        s.insert(id);
                                    }
                                } else if s.len() == 1 && s.contains(&id) {
                                    s.clear();
                                } else {
                                    s.clear();
                                    s.insert(id);
                                }
                            });
                        }
                    >
                        <span class="av-host-name">
                            <span class="av-status" class:up=up></span>
                            {name}
                            {(!up).then(|| view! { <Icon ico=Ico::WifiOff size=11.0 class="faint" /> })}
                        </span>
                        <span class="t-mono av-host-fig">
                            {format!("{} used · {} reclaimable", gb(used), gb(reclaim))}
                        </span>
                        {(!up).then(|| view! {
                            <span class="t-mono av-host-asof">
                                {as_of.map(|t| format!("as of {t}")).unwrap_or_else(|| "never loaded".into())}
                            </span>
                        })}
                        <span class="av-mini">
                            <span class="build" style=format!("flex:{}", reclaim.max(0.0))></span>
                            <span class="src" style=format!("flex:{}", (used - reclaim).max(0.0))></span>
                        </span>
                    </button>
                }
            })
            .collect_view()
            .into_any()
    };

    let chips = move || {
        let rows = all_rows.get();
        view! {
            <div class="av-chips">
                {Filter::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        let f = *f;
                        let count = rows.iter().filter(|r| f.keep(&r.entry)).count();
                        view! {
                            <button
                                class="av-chip"
                                class:on=move || filters.with(|s| s.contains(&f))
                                title=format!("{} · {}", f.label(), i + 1)
                                on:click=move |_| {
                                    filters.update(|s| {
                                        if !s.remove(&f) {
                                            s.insert(f);
                                        }
                                    })
                                }
                            >
                                {f.label()}
                                <span class="t-mono av-chip-n">{count}</span>
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        }
    };

    let find = move || {
        let options = Sort::ALL.map(|s| SelectOption::new(s.id(), s.label()));
        view! {
            <div class="av-find">
                <input
                    node_ref=search_ref
                    class="input av-search"
                    placeholder="Search titles, branches and chats  /"
                    prop:value=move || search.get()
                    on:input=move |ev| search.set(event_target_value(&ev))
                />
                <div class="av-sort">
                    <span class="av-sort-l">"Sort"</span>
                    <Select
                        options=options.to_vec()
                        value=Signal::derive(move || sort.get().id().to_string())
                        on_change=Callback::new(move |v: String| {
                            app.prefs.set("archiveSort", v);
                            focus.set(0);
                        })
                        chip=true
                        keys=true
                    />
                </div>
            </div>
        }
    };

    let row_view = move |r: Row, i: usize| {
        let key = r.key();
        let key2 = key.clone();
        let host = r.host.clone();
        let wid = r.entry.workspace_id.clone();
        let e = r.entry.clone();
        let up = online(&r.host);
        let r_restore = r.clone();
        let r_clear = r.clone();
        let r_shelve = r.clone();
        let r_del = r.clone();
        let is_sel = Memo::new(move |_| selected.with(|s| s.contains(&key)));
        let is_sel = move || is_sel.get();
        let op = Memo::new(move |_| a.op(&host, &wid));
        let size = e.bytes;
        let build = e.reclaimable();
        let bytes = size.unwrap_or(0.0);
        let tags = {
            let mut t: Vec<(&'static str, String)> = vec![(
                match e.state.as_str() {
                    "full" => "full",
                    "pruned" => "pruned",
                    _ => "shelved",
                },
                match e.state.as_str() {
                    "full" => "full".into(),
                    "pruned" => "cleared".into(),
                    _ => "shelved".into(),
                },
            )];
            if e.unpushed_commits > 0 {
                t.push(("warn", format!("{} unpushed", e.unpushed_commits)));
            }
            if e.has_snapshot {
                t.push(("warn", "saved changes".into()));
            }
            if e.pinned {
                t.push(("pin", "pinned".into()));
            }
            if e.eligible {
                t.push(("elig", "eligible".into()));
            }
            t
        };
        let archived = ago(&e.archived_at);
        let used = e.last_activity_at.as_deref().map(ago);
        let by = sort.get_untracked();
        let when = ago(by.time(&e));
        let when_title = match &used {
            Some(t) => format!("Last active {t} · archived {archived}"),
            None => format!("Archived {archived}"),
        };
        let mut meta = Vec::new();
        if multi.get_untracked() {
            meta.push(r.host_name.clone());
        }
        meta.extend(e.project_name.clone());
        meta.push(e.branch.clone().unwrap_or_else(|| "no branch".into()));
        meta.push(match (&used, by) {
            (Some(used), Sort::Archived) => format!("active {used}"),
            _ => format!("archived {archived}"),
        });
        let meta = meta.join(" · ");
        let open_row = Open {
            host: r.host.clone(),
            entry: e.clone(),
        };
        view! {
            <div
                class="av-row"
                class:sel=is_sel
                class:focus=move || focus.get() == i
                class:offline=!up
                class:pending=move || matches!(op.get(), Some(RowOp::Pending(_) | RowOp::Running(_)))
                title="Click to read its chat · ctrl/shift-click to select"
                on:mouseenter=move |_| focus.set(i)
                on:click=move |ev| {
                    // Buttons inside the row (actions) handle their own clicks.
                    if ev
                        .target()
                        .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
                        .is_some_and(|el| el.closest("button").ok().flatten().is_some())
                    {
                        return;
                    }
                    if ev.shift_key() || ev.ctrl_key() || ev.meta_key() {
                        toggle(i, ev.shift_key());
                    } else {
                        reading.set(Some(open_row.clone()));
                    }
                }
            >
                <div class="av-main">
                    <span class="av-top">
                        <span class="av-title">{e.title.clone()}</span>
                        <span class="t-mono av-when" title=when_title>{when}</span>
                    </span>
                    <span class="t-mono av-meta">{meta}</span>
                    <span class="av-tags">
                        {tags
                            .into_iter()
                            .map(|(k, t)| view! { <span class=format!("av-tag {k}")>{t}</span> })
                            .collect_view()}
                    </span>
                    {move || match op.get() {
                        Some(RowOp::Failed(msg)) => view! {
                            <span class="av-fail">{msg}</span>
                        }
                        .into_any(),
                        Some(RowOp::Restoring(step)) => view! {
                            <span class="av-step t-mono">{step}<span class="av-progress"></span></span>
                        }
                        .into_any(),
                        _ => ().into_any(),
                    }}
                </div>
                <span class="av-bar" title=format!("build {} · source {}", gb(build), gb((bytes - build).max(0.0)))>
                    {match size {
                        None => view! { <span class="av-shimmer"></span> }.into_any(),
                        Some(_) => view! {
                            <span class="build" style=format!("flex:{}", build)></span>
                            <span class="src" style=format!("flex:{}", (bytes - build).max(0.0))></span>
                        }
                        .into_any(),
                    }}
                </span>
                <span class="t-mono av-size">{size.map(gb).unwrap_or_else(|| "—".into())}</span>
                <span class="av-actions">
                    {if up {
                        view! {
                            <button class="av-act primary" title="Restore · r" on:click=move |_| a.restore(&r_restore.host, &r_restore.entry)>
                                <Icon ico=Ico::RotateCcw size=13.0 />
                                "Restore"
                            </button>
                            {(e.state == "full").then(|| view! {
                                <button class="av-act" title="Clear build files · c" on:click=move |_| act(vec![r_clear.clone()], Action::Prune)>
                                    "Clear"
                                </button>
                            })}
                            {e.on_disk().then(|| view! {
                                <button class="av-act" title="Shelve · s" on:click=move |_| act(vec![r_shelve.clone()], Action::Shelve)>
                                    "Shelve"
                                </button>
                            })}
                            <button class="av-act danger" title="Delete forever · ⌫" on:click=move |_| act(vec![r_del.clone()], Action::Delete)>
                                <Icon ico=Ico::Trash2 size=13.0 />
                            </button>
                        }
                        .into_any()
                    } else {
                        view! { <span class="av-act-off" title=format!("{} is offline", key2.0)>"offline"</span> }.into_any()
                    }}
                </span>
            </div>
        }
    };

    let list = move || {
        let rows = visible.get();
        let total = all_rows.get().len();
        if total == 0 {
            let loading = a.by_host.with(|m| m.values().any(|x| x.loading));
            return if loading {
                view! { <div class="av-skel">{(0..6).map(|_| view! { <div class="av-skel-row"></div> }).collect_view()}</div> }.into_any()
            } else {
                view! {
                    <div class="av-empty">
                        <span class="t-display">"Nothing archived"</span>
                        <span class="sheet-muted">"Archived sessions land here with their disk use. Archive one from its menu."</span>
                    </div>
                }
                .into_any()
            };
        }
        if rows.is_empty() {
            return view! {
                <div class="av-empty">
                    <span class="t-display">"No sessions match"</span>
                    <span class="sheet-muted">"Sessions become eligible after 30 days in the archive. Pinned and unpushed ones never do."</span>
                    <Button
                        label="Clear filters  esc".to_string()
                        on_press=Callback::new(move |_| {
                            filters.set(HashSet::new());
                            host_filter.set(HashSet::new());
                            search.set(String::new());
                        })
                    />
                </div>
            }
            .into_any();
        }
        let by = sort.get_untracked();
        let mut sections: Vec<Section> = Vec::new();
        for (i, r) in rows.into_iter().enumerate() {
            let name = section(by, &r.entry);
            match sections.last_mut() {
                Some((n, list)) if *n == name => list.push((i, r)),
                _ => sections.push((name, vec![(i, r)])),
            }
        }
        sections
            .into_iter()
            .map(|(name, list)| {
                let n = list.len();
                view! {
                    {name.map(|name| view! {
                        <div class="av-sec t-label">{name} <span class="t-mono">{n}</span></div>
                    })}
                    {list.into_iter().map(|(i, r)| row_view(r, i)).collect_view()}
                }
            })
            .collect_view()
            .into_any()
    };

    let bulk = move || {
        let sel = selected.get();
        let rows: Vec<Row> = all_rows
            .get()
            .into_iter()
            .filter(|r| sel.contains(&r.key()))
            .collect();
        if rows.is_empty() {
            return ().into_any();
        }
        let n = rows.len();
        let total: f64 = rows.iter().map(|r| r.entry.bytes.unwrap_or(0.0)).sum();
        let hidden = {
            let vis: HashSet<_> = visible.get().iter().map(Row::key).collect();
            rows.iter().filter(|r| !vis.contains(&r.key())).count()
        };
        let can = |f: &dyn Fn(&Row) -> bool| rows.iter().filter(|r| editable(r) && f(r)).count();
        let n_clear = can(&|r| r.entry.state == "full");
        let n_shelve = can(&|r| r.entry.on_disk());
        let n_del = can(&|_| true);
        let label = |verb: &str, k: usize| {
            if k == n {
                verb.to_string()
            } else {
                format!("{verb} {k} of {n}")
            }
        };
        let r1 = rows.clone();
        let r2 = rows.clone();
        let r3 = rows.clone();
        view! {
            <div class="av-bulk">
                <span class="t-mono">
                    {format!("{n} selected · {}", gb(total))}
                    {(hidden > 0).then(|| format!(" · {hidden} hidden by filters"))}
                </span>
                <button class="av-act" disabled=n_clear == 0 on:click=move |_| act(r1.clone(), Action::Prune)>{label("Clear build files", n_clear)}</button>
                <button class="av-act" disabled=n_shelve == 0 on:click=move |_| act(r2.clone(), Action::Shelve)>{label("Shelve", n_shelve)}</button>
                <button class="av-act danger" disabled=n_del == 0 on:click=move |_| act(r3.clone(), Action::Delete)>{label("Delete", n_del)}</button>
                <button class="av-act" title="esc" on:click=move |_| selected.set(HashSet::new())>
                    <Icon ico=Ico::X size=13.0 />
                </button>
            </div>
        }
        .into_any()
    };

    view! {
        <div class="panel av-panel" tabindex="0" on:keydown=on_key>
            <PanelHead title="Archive".to_string()>
                <Show when=move || !chats.get()>
                    <button class="av-refresh" title="Refresh sizes" on:click=move |_| a.load_all(true)>
                        <Icon ico=Ico::RotateCw size=14.0 />
                    </button>
                </Show>
            </PanelHead>
            <Show
                when=move || !chats.get()
                fallback=move || {
                    reading
                        .get()
                        .map(|o| view! { <ArchivedChat open=o on_back=Callback::new(move |_| reading.set(None)) /> })
                }
            >
                {header}
                <Show when=move || !all_rows.get().is_empty()>
                    {meter}
                    <div class="av-hosts">{host_cards}</div>
                    <div class="av-filters">{chips}{find()}</div>
                </Show>
                <div class="av-list">{list}</div>
                {bulk}
            </Show>
            <GuardSheet rows=guard_sheet selected=selected />
        </div>
    }
}

/// D5: guarded rows each need their own tick; unguarded rows in the batch go through.
#[component]
fn GuardSheet(
    rows: RwSignal<Option<Vec<Row>>>,
    selected: RwSignal<HashSet<(String, String)>>,
) -> impl IntoView {
    let a = store();
    let ticked = RwSignal::new(HashSet::<(String, String)>::new());
    let open = Signal::derive(move || rows.with(Option::is_some));
    let close = Callback::new(move |_| {
        rows.set(None);
        ticked.set(HashSet::new());
    });
    let guarded = move || {
        rows.get()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| r.entry.guarded())
            .collect::<Vec<_>>()
    };
    let count = move || {
        let all = rows.get().unwrap_or_default();
        let t = ticked.get();
        all.iter()
            .filter(|r| !r.entry.guarded() || t.contains(&r.key()))
            .count()
    };
    let go = move || {
        let all = rows.get_untracked().unwrap_or_default();
        let t = ticked.get_untracked();
        let mut by_host: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
        for r in all {
            let ok = !r.entry.guarded() || t.contains(&r.key());
            if !ok {
                continue;
            }
            let confirm = r.entry.guarded();
            let slot = match by_host.iter_mut().position(|(h, _, _)| *h == r.host) {
                Some(i) => i,
                None => {
                    by_host.push((r.host.clone(), Vec::new(), Vec::new()));
                    by_host.len() - 1
                }
            };
            by_host[slot].1.push(r.entry.workspace_id.clone());
            if confirm {
                by_host[slot].2.push(r.entry.workspace_id.clone());
            }
        }
        for (host, ids, confirm) in by_host {
            a.queue(&host, ids, Action::Delete, confirm);
        }
        selected.set(HashSet::new());
        close.run(());
    };
    view! {
        <Dialog open=open on_close=close title="Delete forever".to_string()>
            <span class="sheet-muted">
                "These hold work that isn't anywhere else. Tick each one you're sure about."
            </span>
            <div class="av-guard">
                {move || guarded()
                    .into_iter()
                    .map(|r| {
                        let k = r.key();
                        let k2 = k.clone();
                        view! {
                            <label class="av-guard-row">
                                <Checkbox
                                    checked=Signal::derive(move || ticked.with(|t| t.contains(&k)))
                                    on_change=Callback::new(move |_| {
                                        let k = k2.clone();
                                        ticked.update(|t| {
                                            if !t.remove(&k) {
                                                t.insert(k);
                                            }
                                        })
                                    })
                                />
                                <span class="av-title">{r.entry.title.clone()}</span>
                                <span class="av-guard-why">{r.entry.guard_reasons().join(" · ")}</span>
                            </label>
                        }
                    })
                    .collect_view()}
            </div>
            <div class="sheet-actions">
                <Button label="Cancel".to_string() on_press=close />
                <Button
                    label=Signal::derive(move || {
                        let n = count();
                        format!("Delete {n} session{} forever", if n == 1 { "" } else { "s" })
                    })
                    kind=ButtonKind::Danger
                    disabled=Signal::derive(move || count() == 0)
                    on_press=Callback::new(move |_| go())
                />
            </div>
        </Dialog>
    }
}

fn all_rows_measuring(a: Archive) -> bool {
    a.by_host.with_untracked(|m| {
        m.values()
            .any(|x| x.entries.iter().any(|e| e.on_disk() && e.bytes.is_none()))
    })
}

#[cfg(debug_assertions)]
fn demo_requested() -> bool {
    web_sys::window()
        .and_then(|w| w.location().search().ok())
        .is_some_and(|q| q.contains("archiveDemo"))
}

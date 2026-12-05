//! Storage (design M, "Merged storage view"): the host gauge and category bar beside three
//! overview cards, a nested map that grows block by block as the daemon's scan streams in, and
//! tables by project, worktree and session. Cleanup is a dry-run preview in a sheet, then an
//! explicit confirm that executes. Full width; stacks into one column when narrow.

use std::collections::HashMap;

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::{Button, ButtonKind, CountUp, Ico, Seg, Select, SelectOption, Sheet};
use crate::shell::panel_head::PanelHead;
use crate::state::disk::{self, short, store, Block, Clean, Node, Report, Target, Worktree};
use crate::state::{self};

fn pct_tone(p: f64) -> &'static str {
    if p > 0.95 {
        "var(--coral)"
    } else if p > 0.75 {
        "var(--amber)"
    } else {
        "var(--mint)"
    }
}

fn age(ms: f64) -> String {
    if ms <= 0.0 {
        return "—".into();
    }
    let d = ((js_sys::Date::now() - ms) / 86_400_000.0).floor();
    if d < 1.0 {
        let h = ((js_sys::Date::now() - ms) / 3_600_000.0).floor().max(0.0);
        format!("{h}h")
    } else {
        format!("{d}d")
    }
}

#[component]
pub fn StoragePanel() -> impl IntoView {
    let app = state::get();
    let s = store();
    let view_tab = RwSignal::new("map".to_string());
    // Open: status now (one statfs), then a scan unless one already ran for this host.
    Effect::new(move |_| {
        let _host = app.hosts.active_id.get();
        let ready = s.mock || crate::state::checkout::online();
        if !ready {
            return;
        }
        untrack(|| {
            s.load_status();
            if s.report.get().is_none() && !s.scanning.get() {
                s.scan(false);
            }
        });
    });
    let host = move || {
        s.status
            .with(|st| st.as_ref().map(|st| st.hostname.clone()))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "this host".into())
    };
    let free_up = Callback::new(move |_| s.preview(None));
    view! {
        <div class="panel sto">
            <PanelHead title=Signal::derive(move || format!("Storage · {}", host()))>
                <ScanState />
                <Button
                    label="Rescan"
                    kind=ButtonKind::Ghost
                    icon=Ico::RefreshCw
                    disabled=Signal::derive(move || s.scanning.get())
                    on_press=Callback::new(move |_| s.scan(true))
                />
                <Button label="Free up space" kind=ButtonKind::Primary on_press=free_up />
            </PanelHead>
            <div class="sto-body">
                <aside class="sto-side">
                    <Gauge />
                    <Breakdown />
                    <p class="sto-foot faint">"Free space is instant; the breakdown fills in as the host walks the tree."</p>
                </aside>
                <main class="sto-main">
                    <LowSpace on_free=free_up />
                    {move || s.error.get().map(|e| view! { <div class="pn-error-inline t-mono">{e}</div> })}
                    <Cards />
                    <div class="sto-tabs">
                        <Seg
                            options=vec![
                                ("map".into(), "Map".into()),
                                ("projects".into(), "Projects".into()),
                                ("worktrees".into(), "Worktrees".into()),
                                ("sessions".into(), "Sessions".into()),
                            ]
                            value=view_tab
                            on_change=Callback::new(move |v| view_tab.set(v))
                        />
                        <span class="sp"></span>
                        <Picked />
                    </div>
                    {move || match view_tab.get().as_str() {
                        "projects" => view! { <ProjectsTable /> }.into_any(),
                        "worktrees" => view! { <WorktreeTable /> }.into_any(),
                        "sessions" => view! { <SessionsTable /> }.into_any(),
                        _ => view! { <MapView /> }.into_any(),
                    }}
                </main>
            </div>
            <CleanupSheet />
        </div>
    }
}

/// "SCANNING 24%" / "SCANNED" beside the header actions.
#[component]
fn ScanState() -> impl IntoView {
    let s = store();
    let label = move || {
        if s.scanning.get() {
            match s.total.get() {
                Some(t) if t > 0 => format!("Scanning {}%", (s.completed.get() * 100 / t).min(99)),
                _ => "Scanning".into(),
            }
        } else if s.report.with(|r| r.is_some()) {
            "Scanned".into()
        } else {
            String::new()
        }
    };
    view! { <span class="t-label sto-state" class:on=move || s.scanning.get()>{label}</span> }
}

/// Ring gauge for the active host's disk.
#[component]
fn Gauge() -> impl IntoView {
    let s = store();
    view! {
        <div class="t-label sto-side-head">"Host"</div>
        {move || {
            let st = s.status.get();
            let name = st.as_ref().map(|s| s.hostname.clone()).unwrap_or_default();
            match st.and_then(|s| s.disk) {
                None => view! { <div class="sto-host faint">{if name.is_empty() { "Reading disk…".to_string() } else { name }}</div> }.into_any(),
                Some(d) => {
                    let p = if d.total_bytes > 0.0 { d.used_bytes / d.total_bytes } else { 0.0 };
                    let tone = pct_tone(p);
                    let dash = format!("{:.1} 100", p * 94.25);
                    let scanning = s.scanning.get();
                    view! {
                        <div class="sto-host on">
                            <svg class="sto-ring" viewBox="0 0 36 36" aria-hidden="true">
                                <circle cx="18" cy="18" r="15" fill="none" stroke="var(--wash3)" stroke-width="4" />
                                <circle
                                    class="sto-ring-fill"
                                    cx="18" cy="18" r="15" fill="none"
                                    stroke=tone stroke-width="4" stroke-dasharray=dash
                                    transform="rotate(-90 18 18)"
                                />
                            </svg>
                            <div class="sto-host-text">
                                <div class="sto-host-name">{name}</div>
                                <div class="t-mono faint sto-small">
                                    {format!("{} free of {}{}", short(d.free_bytes), short(d.total_bytes), if scanning { " · scanning" } else { "" })}
                                </div>
                            </div>
                            <span class="sto-pill t-mono" style=format!("--tone:{tone}")>{format!("{}%", (p * 100.0).round())}</span>
                        </div>
                    }.into_any()
                }
            }
        }}
    }
}

/// By-category bar and legend: live from the stream, then the report's figures.
#[component]
fn Breakdown() -> impl IntoView {
    let s = store();
    let cats = Memo::new(move |_| {
        s.report.with(|r| match r {
            Some(r) if !s.scanning.get() => disk::report_categories(r),
            _ => s.nodes.with(|n| disk::live_categories(n)),
        })
    });
    let total = move || {
        s.status
            .with(|st| {
                st.as_ref()
                    .and_then(|s| s.disk.as_ref())
                    .map(|d| d.total_bytes)
            })
            .unwrap_or(0.0)
    };
    let sum = move || {
        cats.with(|c| {
            c.iter()
                .filter(|(k, _)| **k != "build_caches")
                .map(|(_, v)| *v)
                .sum::<f64>()
        })
    };
    view! {
        <div class="sto-break">
            <div class="sto-row">
                <span class="t-label">"By category"</span>
                <span class="sp"></span>
                <span class="t-mono faint sto-small">{move || if total() > 0.0 { format!("{} / {}", short(sum()), short(total())) } else { short(sum()) }}</span>
            </div>
            <div class="sto-bar">
                {disk::CATEGORIES
                    .iter()
                    .filter(|(id, _, _)| *id != "build_caches")
                    .map(|(id, _, colour)| {
                        let id = *id;
                        let w = move || {
                            let t = total().max(sum()).max(1.0);
                            cats.with(|c| c.get(id).copied().unwrap_or(0.0)) / t * 100.0
                        };
                        view! { <i style=move || format!("background:{colour};width:{:.3}%", w())></i> }
                    })
                    .collect_view()}
            </div>
            <div class="sto-legend t-mono">
                {disk::CATEGORIES
                    .iter()
                    .map(|(id, label, colour)| {
                        let id = *id;
                        let v = move || cats.with(|c| c.get(id).copied().unwrap_or(0.0));
                        view! {
                            <div title=if id == "build_caches" { "Inside worktrees and projects; already counted there" } else { "" }>
                                <b style=format!("background:{colour}")></b>
                                {*label}
                                <span>{move || if v() > 0.0 { short(v()) } else { "–".into() }}</span>
                            </div>
                        }
                    })
                    .collect_view()}
            </div>
        </div>
    }
}

#[component]
fn LowSpace(on_free: Callback<()>) -> impl IntoView {
    let s = store();
    let dismissed = RwSignal::new(false);
    move || {
        let st = s.status.get()?;
        if !st.low_space || dismissed.get() {
            return None;
        }
        let d = st.disk.clone()?;
        let pct = if d.total_bytes > 0.0 {
            d.free_bytes / d.total_bytes * 100.0
        } else {
            0.0
        };
        let reclaim = s
            .report
            .with(|r| r.as_ref().map(|r| disk::cards(r).reclaimable));
        Some(view! {
            <div class="sto-banner cut cut-stroke" role="alert">
                <span class="sto-dot"></span>
                <div class="sto-banner-text">
                    <b>{format!("{} is almost out of disk", st.hostname)}</b>
                    <span class="muted">{format!(" · {} free ({:.1}%). New worktrees and agent builds may fail.", short(d.free_bytes), pct)}</span>
                </div>
                <span class="sp"></span>
                {reclaim.filter(|r| *r > 0.0).map(|r| view! { <span class="t-mono muted sto-small">{format!("~{} reclaimable", short(r))}</span> })}
                <Button label="Free up space" kind=ButtonKind::Primary on_press=on_free />
                <Button label="Dismiss" kind=ButtonKind::Ghost on_press=Callback::new(move |_| dismissed.set(true)) />
            </div>
        })
    }
}

#[component]
fn Cards() -> impl IntoView {
    let s = store();
    let c = Memo::new(move |_| {
        if s.scanning.get() || s.report.with(|r| r.is_none()) {
            let disk = s.status.with(|st| st.as_ref().and_then(|s| s.disk.clone()));
            s.nodes.with(|n| disk::live_cards(n, disk.as_ref()))
        } else {
            s.report
                .with(|r| r.as_ref().map(disk::cards).unwrap_or_default())
        }
    });
    let gib = |v: f64| v / (1024.0 * 1024.0 * 1024.0);
    let card = move |label: &'static str,
                     hint: &'static str,
                     class: &'static str,
                     get: fn(&disk::Cards) -> f64| {
        view! {
            <div class=format!("sto-card cut cut-stroke {class}")>
                <div class="t-label sto-card-label">{label}</div>
                <div class="sto-card-value">
                    <CountUp value=Signal::derive(move || gib(c.with(get))) decimals=1 />
                    <span class="sto-card-unit">"G"</span>
                </div>
                <div class="t-mono faint sto-small">{hint}</div>
            </div>
        }
    };
    view! {
        <div class="sto-cards">
            {card("Frogg-managed", "worktrees · sessions · ~/.frogg", "", |c| c.managed)}
            {card("Reclaimable now", "idle caches · merged worktrees", "ok", |c| c.reclaimable)}
            {card("Not Frogg", "docker · system · other", "dim", |c| c.outside)}
        </div>
    }
}

/// Element size via ResizeObserver.
fn use_size(el: NodeRef<leptos::html::Div>) -> RwSignal<(f64, f64)> {
    let size = RwSignal::new((0.0, 0.0));
    let observer = StoredValue::new_local(None::<(web_sys::ResizeObserver, Closure<dyn FnMut()>)>);
    Effect::new(move |_| {
        let Some(node) = el.get() else { return };
        let n2 = node.clone();
        let cb = Closure::<dyn FnMut()>::new(move || {
            size.try_set((n2.client_width() as f64, n2.client_height() as f64));
        });
        if let Ok(ro) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            ro.observe(&node);
            observer.set_value(Some((ro, cb)));
        }
        size.set((node.client_width() as f64, node.client_height() as f64));
    });
    on_cleanup(move || {
        if let Some((ro, _)) = observer.try_update_value(Option::take).flatten() {
            ro.disconnect();
        }
    });
    size
}

/// The live map: blocks keep their DOM node across scans, so each new measurement re-flows
/// the map with a transition, and fresh blocks grow in.
#[component]
fn MapView() -> impl IntoView {
    let s = store();
    let el = NodeRef::<leptos::html::Div>::new();
    let size = use_size(el);
    let zoom = RwSignal::new(None::<String>);
    let selected = RwSignal::new(None::<String>);
    let blocks = Memo::new(move |_| {
        let (w, h) = size.get();
        let z = zoom.get();
        s.nodes.with(|n| disk::layout(n, w, h, z.as_deref()))
    });
    let by_key = Memo::new(move |_| {
        blocks.with(|b| {
            b.iter()
                .map(|b| (b.key.clone(), b.clone()))
                .collect::<HashMap<String, Block>>()
        })
    });
    let keys =
        Memo::new(move |_| blocks.with(|b| b.iter().map(|b| b.key.clone()).collect::<Vec<_>>()));
    let ticker = move || {
        let cur = s.current.get()?;
        s.nodes.with(|n| {
            n.iter()
                .find(|x| x.id == cur)
                .map(|x| x.path.clone().unwrap_or(x.label.clone()))
        })
    };
    let in_view = move || {
        blocks.with(|b| {
            b.iter()
                .filter(|b| b.depth == 1)
                .map(|b| b.bytes)
                .sum::<f64>()
        })
    };
    let progress = move || {
        if !s.scanning.get() {
            return if s.report.with(|r| r.is_some()) {
                100.0
            } else {
                0.0
            };
        }
        match s.total.get() {
            Some(t) if t > 0 => s.completed.get() as f64 / t as f64 * 100.0,
            _ => 4.0,
        }
    };
    view! {
        <div class="sto-ticker t-mono">
            <div class="sto-crumbs">
                <a on:click=move |_| zoom.set(None)>{move || state_host()}</a>
                {move || {
                    let z = zoom.get()?;
                    let cr = s.nodes.with(|n| disk::crumbs(n, &z));
                    Some(cr.into_iter().map(|(k, l)| view! {
                        <i>"›"</i>
                        <a on:click=move |_| zoom.set(Some(k.clone()))>{l}</a>
                    }).collect_view())
                }}
                <span class="faint">{move || format!("  {}", short(in_view()))}</span>
            </div>
            <span class="sto-path faint">{move || if s.scanning.get() { ticker().map(|p| format!("{p}/…")).unwrap_or_default() } else if s.report.with(|r| r.is_some()) { "finished · cached".into() } else { String::new() }}</span>
            <span>{move || short(s.scanned.get().max(in_view()))}</span>
        </div>
        <div class="sto-prog"><i style=move || format!("width:{:.1}%", progress())></i></div>
        <div class="sto-map" node_ref=el on:click=move |_| selected.set(None)>
            <For each=move || keys.get() key=|k| k.clone() let:k>
                <MapBlock k=k by_key=by_key selected=selected zoom=zoom />
            </For>
            {move || (keys.with(|k| k.is_empty()) && !s.scanning.get() && s.report.with(|r| r.is_some()))
                .then(|| view! { <div class="sto-map-empty faint">"Nothing measured here."</div> })}
        </div>
        <SelBar selected=selected zoom=zoom in_view=Signal::derive(in_view) />
    }
}

fn state_host() -> String {
    store()
        .status
        .with(|st| st.as_ref().map(|s| s.hostname.clone()))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "host".into())
}

#[component]
fn MapBlock(
    k: String,
    by_key: Memo<HashMap<String, Block>>,
    selected: RwSignal<Option<String>>,
    zoom: RwSignal<Option<String>>,
) -> impl IntoView {
    let s = store();
    let key = StoredValue::new(k);
    let b = Memo::new(move |_| by_key.with(|m| key.with_value(|k| m.get(k).cloned())));
    let style = move || {
        let Some(b) = b.get() else {
            return "display:none".to_string();
        };
        let colour = disk::kind_colour(&b.kind);
        let mix = if b.frame {
            26
        } else {
            70 + (b.depth as i32 % 3) * 7
        };
        format!(
            "left:{:.1}px;top:{:.1}px;width:{:.1}px;height:{:.1}px;z-index:{};background:color-mix(in oklch, {colour} {mix}%, var(--bg))",
            b.rect.x, b.rect.y, b.rect.w, b.rect.h, b.depth
        )
    };
    let label = move || {
        let b = b.get()?;
        let (w, h) = (b.rect.w, b.rect.h);
        let show_name = if b.frame {
            w > 30.0
        } else {
            w > 34.0 && h > 15.0
        };
        let show_size = if b.frame {
            w > 110.0
        } else {
            w > 44.0 && h > 30.0
        };
        show_name.then(|| {
            view! {
                <span class="sto-tb-name">{b.label.clone()}</span>
                {show_size.then(|| view! { <s>{short(b.bytes)}</s> })}
            }
        })
    };
    let scanning = move || {
        s.scanning.get() && key.with_value(|k| s.current.with(|c| c.as_deref() == Some(k.as_str())))
    };
    view! {
        <div
            class="sto-tb"
            class:frame=move || b.with(|b| b.as_ref().is_some_and(|b| b.frame))
            class:sel=move || key.with_value(|k| selected.with(|s| s.as_deref() == Some(k.as_str())))
            class:scan=scanning
            style=style
            title=move || b.get().map(|b| format!("{} · {}", b.path.unwrap_or(b.label), short(b.bytes))).unwrap_or_default()
            on:click=move |ev: web_sys::MouseEvent| {
                ev.stop_propagation();
                let Some(blk) = b.get_untracked() else { return };
                if blk.frame && ev.offset_y() < disk::FRAME_HEAD as i32 {
                    zoom.set(Some(blk.key));
                } else {
                    selected.set(Some(blk.key));
                }
            }
            on:dblclick=move |ev: web_sys::MouseEvent| {
                ev.stop_propagation();
                if let Some(blk) = b.get_untracked().filter(|b| b.frame) {
                    zoom.set(Some(blk.key));
                }
            }
        >
            <div class="sto-tb-label">{label}</div>
        </div>
    }
}

/// What a selected block can do: worktrees and caches go to the cleanup preview.
#[component]
fn SelBar(
    selected: RwSignal<Option<String>>,
    zoom: RwSignal<Option<String>>,
    in_view: Signal<f64>,
) -> impl IntoView {
    let s = store();
    move || {
        let Some(k) = selected.get() else {
            let hint = if s.scanning.get() {
                "Measured blocks can be selected now. Double-click to zoom."
            } else {
                "Click a block to select it. Double-click to zoom."
            };
            return view! {
                <div class="sto-selbar cut cut-stroke">
                    <span class="faint">{hint}</span>
                    <span class="sp"></span>
                    <span class="t-mono muted">{format!("{} in view", short(in_view.get()))}</span>
                </div>
            }
            .into_any();
        };
        let node: Option<Node> = s.nodes.with(|n| n.iter().find(|x| x.id == k).cloned());
        let report = s.report.get();
        let (title, path, bytes) = match &node {
            Some(n) => (n.label.clone(), n.path.clone().unwrap_or_default(), n.bytes),
            None => (k.clone(), String::new(), 0.0),
        };
        let action: AnyView = match node.as_ref().map(|n| n.kind.as_str()) {
            Some("worktree") => {
                let w = report.as_ref().and_then(|r| r.worktrees.iter().find(|w| Some(&w.path) == node.as_ref().and_then(|n| n.path.as_ref())).cloned());
                match w {
                    Some(w) if w.cleanable => {
                        let t = Target { kind: "worktree".into(), path: w.path.clone() };
                        view! { <Button label="Preview removal" kind=ButtonKind::Danger on_press=Callback::new(move |_| s.preview(Some(vec![t.clone()]))) /> }.into_any()
                    }
                    Some(w) => view! { <span class="faint">{format!("Kept: {}", disk::reason_text(w.clean_blocked_reason.as_deref().unwrap_or("")))}</span> }.into_any(),
                    None => view! { <span class="faint">"State arrives with the finished scan."</span> }.into_any(),
                }
            }
            Some("build_cache") => {
                let p = path.clone();
                let busy = report.as_ref().and_then(|r| r.build_caches.iter().find(|c| c.path == p).map(|c| c.in_use)).unwrap_or(false);
                if busy {
                    view! { <span class="faint">"In use by a live agent"</span> }.into_any()
                } else {
                    let t = Target { kind: "build_cache".into(), path: p };
                    view! {
                        <span class="faint">"rebuilds on next run"</span>
                        <Button label=format!("Delete {title}") kind=ButtonKind::Primary on_press=Callback::new(move |_| s.preview(Some(vec![t.clone()]))) />
                    }.into_any()
                }
            }
            Some("docker") if k == "docker:build_cache" => {
                let t = Target { kind: "docker_build_cache".into(), path: "docker".into() };
                view! { <Button label="Prune build cache" kind=ButtonKind::Primary on_press=Callback::new(move |_| s.preview(Some(vec![t.clone()]))) /> }.into_any()
            }
            Some("docker") => view! { <span class="faint">"Outside Frogg. Only the build cache is pruned here."</span> }.into_any(),
            _ => {
                let k2 = k.clone();
                view! { <Button label="Zoom in" kind=ButtonKind::Ghost on_press=Callback::new(move |_| zoom.set(Some(k2.clone()))) /> }.into_any()
            }
        };
        view! {
            <div class="sto-selbar cut cut-stroke on">
                <b class="sto-sel-title">{title}</b>
                <span class="t-mono faint sto-sel-path">{path}</span>
                <span class="t-mono">{short(bytes)}</span>
                <span class="sp"></span>
                {action}
            </div>
        }
        .into_any()
    }
}

/// "N picked · Preview" once rows are ticked in the tables.
#[component]
fn Picked() -> impl IntoView {
    let s = store();
    move || {
        let n = s.picked.with(Vec::len);
        (n > 0).then(|| view! {
            <span class="t-mono muted sto-small">{format!("{n} picked")}</span>
            <Button label="Clear" kind=ButtonKind::Ghost on_press=Callback::new(move |_| s.picked.set(vec![])) />
            <Button label="Preview cleanup" kind=ButtonKind::Primary on_press=Callback::new(move |_| s.preview(Some(s.picked.get_untracked()))) />
        })
    }
}

fn empty_or<F: Fn(&Report) -> AnyView + Send + Sync + 'static>(f: F) -> impl IntoView {
    let s = store();
    move || {
        match s.report.get() {
        Some(r) => f(&r),
        None => view! { <div class="sto-empty faint">{if s.scanning.get() { "Measuring… the table fills in when the scan finishes." } else { "No scan yet." }}</div> }.into_any(),
    }
    }
}

#[component]
fn ProjectsTable() -> impl IntoView {
    empty_or(|r| {
        let mut ps = r.projects.clone();
        ps.sort_by(|a, b| {
            (b.checkout_bytes + b.worktree_bytes).total_cmp(&(a.checkout_bytes + a.worktree_bytes))
        });
        view! {
            <div class="sto-table-wrap">
                <table class="sto-table">
                    <thead><tr><th>"Project"</th><th class="n">"Checkout"</th><th class="n">"Worktrees"</th><th class="n hide-narrow">"Caches"</th><th class="n">"Total"</th></tr></thead>
                    <tbody>
                        {ps.into_iter().map(|p| view! {
                            <tr>
                                <td><div class="sto-cell-title">{p.name.clone()}</div><div class="t-mono faint sto-small sto-trunc">{p.root_path.clone()}</div></td>
                                <td class="n">{short(p.checkout_bytes)}</td>
                                <td class="n">{format!("{} · {}", p.worktree_count, short(p.worktree_bytes))}</td>
                                <td class="n hide-narrow">{short(p.build_cache_bytes)}</td>
                                <td class="n strong">{short(p.checkout_bytes + p.worktree_bytes)}</td>
                            </tr>
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        }
        .into_any()
    })
}

#[component]
fn SessionsTable() -> impl IntoView {
    empty_or(|r| {
        let mut ss = r.sessions.clone();
        ss.sort_by(|a, b| {
            (b.record_bytes + b.worktree_bytes).total_cmp(&(a.record_bytes + a.worktree_bytes))
        });
        view! {
            <div class="sto-table-wrap">
                <table class="sto-table">
                    <thead><tr><th>"Session"</th><th class="hide-narrow">"Provider"</th><th>"Age"</th><th class="n">"Record"</th><th class="n">"Worktrees"</th></tr></thead>
                    <tbody>
                        {ss.into_iter().map(|x| view! {
                            <tr>
                                <td>
                                    <div class="sto-cell-title">
                                        {x.title.clone().unwrap_or_else(|| x.agent_id.clone())}
                                        {x.live.then(|| view! { <span class="sto-pill t-mono" style="--tone:var(--cyan)">"live"</span> })}
                                        {x.archived.then(|| view! { <span class="sto-pill t-mono">"archived"</span> })}
                                    </div>
                                    <div class="t-mono faint sto-small sto-trunc">{x.cwd.clone()}</div>
                                </td>
                                <td class="muted hide-narrow">{x.provider.clone()}</td>
                                <td class="t-mono muted">{age(x.last_activity_at.unwrap_or(0.0))}</td>
                                <td class="n">{short(x.record_bytes)}</td>
                                <td class="n">{short(x.worktree_bytes)}</td>
                            </tr>
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        }
        .into_any()
    })
}

fn state_pills(w: &Worktree) -> impl IntoView {
    let dirty = match w.uncommitted_count {
        0 => view! { <span class="sto-pill t-mono">"clean"</span> }.into_any(),
        n if n < 0 => view! { <span class="sto-pill t-mono" style="--tone:var(--amber)">"unknown"</span> }.into_any(),
        n => view! { <span class="sto-pill t-mono" style="--tone:var(--coral)">{format!("{n} changed")}</span> }.into_any(),
    };
    let merged = if w.merged {
        view! { <span class="sto-pill t-mono" style="--tone:var(--mint)" title=w.merged_into.clone().map(|m| format!("in {m}")).unwrap_or_default()>"merged"</span> }.into_any()
    } else {
        view! { <span class="sto-pill t-mono" style="--tone:var(--amber)">"unmerged"</span> }
            .into_any()
    };
    view! {
        {dirty}
        {merged}
        {w.in_use.then(|| view! { <span class="sto-pill t-mono" style="--tone:var(--cyan)">"in use"</span> })}
        {w.locked.then(|| view! { <span class="sto-pill t-mono">"locked"</span> })}
        {w.missing.then(|| view! { <span class="sto-pill t-mono" style="--tone:var(--coral)">"missing"</span> })}
    }
}

#[component]
fn WorktreeTable() -> impl IntoView {
    let s = store();
    let sort = RwSignal::new("size".to_string());
    let filter = RwSignal::new("all".to_string());
    let rows = Memo::new(move |_| {
        let mut ws = s
            .report
            .with(|r| r.as_ref().map(|r| r.worktrees.clone()).unwrap_or_default());
        match filter.get().as_str() {
            "cleanable" => ws.retain(|w| w.cleanable),
            "kept" => ws.retain(|w| !w.cleanable),
            _ => {}
        }
        match sort.get().as_str() {
            "age" => ws.sort_by(|a, b| a.last_activity_at.total_cmp(&b.last_activity_at)),
            "name" => ws.sort_by(|a, b| disk::tail(&a.path).cmp(disk::tail(&b.path))),
            _ => ws.sort_by(|a, b| b.bytes.total_cmp(&a.bytes)),
        }
        ws
    });
    let has = move || s.report.with(|r| r.is_some());
    view! {
        <Show when=has fallback=move || view! { <div class="sto-empty faint">{move || if s.scanning.get() { "Measuring… worktree states arrive when the scan finishes." } else { "No scan yet." }}</div> }>
            <div class="sto-row sto-filters">
                <Seg
                    options=vec![("all".into(), "All".into()), ("cleanable".into(), "Cleanable".into()), ("kept".into(), "Kept".into())]
                    value=filter
                    on_change=Callback::new(move |v| filter.set(v))
                />
                <span class="sp"></span>
                <div class="sto-sort">
                    <Select
                        options=vec![SelectOption::new("size", "Largest first"), SelectOption::new("age", "Oldest first"), SelectOption::new("name", "Name")]
                        value=sort
                        on_change=Callback::new(move |v| sort.set(v))
                        chip=true
                    />
                </div>
            </div>
            <div class="sto-table-wrap">
                <table class="sto-table sto-wt">
                    <thead><tr>
                        <th class="cb"></th><th>"Worktree"</th><th>"State"</th><th>"Age"</th><th class="hide-narrow">"Created by"</th><th class="n hide-narrow">"Caches"</th><th class="n">"Size"</th>
                    </tr></thead>
                    <tbody>
                        <For each=move || rows.get() key=|w| w.path.clone() let:w>
                            {
                                let t = Target { kind: "worktree".into(), path: w.path.clone() };
                                let t2 = t.clone();
                                let picked = Memo::new(move |_| s.picked.with(|p| p.contains(&t)));
                                let reason = w.clean_blocked_reason.clone().map(|r| disk::reason_text(&r).to_string());
                                let creator = w.created_by.as_ref().map(|c| c.title.clone().unwrap_or_else(|| c.id.clone())).unwrap_or_else(|| "—".into());
                                let creator_kind = w.created_by.as_ref().map(|c| match c.kind.as_str() { "frogg_agent" => "Frogg agent", "claude_agent" => "Claude agent", _ => "workspace" }).unwrap_or(if w.owner == "frogg" { "Frogg" } else { "external" });
                                view! {
                                    <tr class:picked=picked class:kept=!w.cleanable>
                                        <td class="cb">
                                            {w.cleanable.then(|| view! {
                                                <input type="checkbox" aria-label="Pick for cleanup" prop:checked=picked on:change=move |_| s.toggle_pick(t2.clone()) />
                                            })}
                                        </td>
                                        <td>
                                            <div class="sto-cell-title t-mono">{disk::tail(&w.path).to_string()}</div>
                                            <div class="t-mono faint sto-small sto-trunc">{w.branch.clone().unwrap_or_else(|| "detached".into())}</div>
                                        </td>
                                        <td><div class="sto-pills">{state_pills(&w)}</div>{reason.map(|r| view! { <div class="faint sto-small">{format!("kept: {r}")}</div> })}</td>
                                        <td class="t-mono muted">{age(w.last_activity_at)}</td>
                                        <td class="hide-narrow"><div class="sto-trunc">{creator}</div><div class="faint sto-small">{creator_kind}</div></td>
                                        <td class="n hide-narrow">{short(w.build_cache_bytes)}</td>
                                        <td class="n strong">{short(w.bytes)}</td>
                                    </tr>
                                }
                            }
                        </For>
                    </tbody>
                </table>
            </div>
        </Show>
    }
}

fn kind_label(k: &str) -> &'static str {
    match k {
        "worktree" => "Worktree",
        "build_cache" => "Build cache",
        "docker_build_cache" => "Docker build cache",
        _ => "Item",
    }
}

/// Dry run → confirm → run → result, in one sheet.
#[component]
fn CleanupSheet() -> impl IntoView {
    let s = store();
    let open = Signal::derive(move || s.clean.with(|c| *c != Clean::Closed));
    let close = Callback::new(move |_| {
        if s.clean.get_untracked() != Clean::Running {
            s.clean.set(Clean::Closed);
        }
    });
    // Unticked safe items in the preview.
    let off = RwSignal::new(Vec::<Target>::new());
    let confirming = RwSignal::new(false);
    Effect::new(move |_| {
        if matches!(s.clean.get(), Clean::Loading | Clean::Closed) {
            off.set(vec![]);
            confirming.set(false);
        }
    });
    let chosen = move || -> Vec<Target> {
        s.clean.with(|c| match c {
            Clean::Preview(p) => p
                .items
                .iter()
                .filter(|i| i.safe)
                .map(|i| i.target())
                .filter(|t| off.with(|o| !o.contains(t)))
                .collect(),
            _ => vec![],
        })
    };
    let chosen_bytes = move || {
        s.clean.with(|c| match c {
            Clean::Preview(p) => p
                .items
                .iter()
                .filter(|i| i.safe && off.with(|o| !o.contains(&i.target())))
                .map(|i| i.bytes)
                .sum::<f64>(),
            _ => 0.0,
        })
    };
    let title = Signal::derive(move || format!("Free up space on {}", state_host()));
    view! {
        <Sheet open=open on_close=close title=title.get_untracked() width=640.0>
            <div class="sto-clean">
                {move || match s.clean.get() {
                    Clean::Closed => ().into_any(),
                    Clean::Loading => view! { <div class="faint sto-clean-msg">"Working out what is safe to remove…"</div> }.into_any(),
                    Clean::Failed(e) => view! {
                        <div class="pn-error-inline t-mono">{e}</div>
                        <div class="sto-clean-foot"><span class="sp"></span><Button label="Close" kind=ButtonKind::Ghost on_press=close /></div>
                    }.into_any(),
                    Clean::Running => view! { <div class="sto-clean-msg"><span class="cyan2">"Removing…"</span><span class="faint">" each item is re-checked on the host first."</span></div> }.into_any(),
                    Clean::Done(r) => view! {
                        <div class="sto-clean-done">
                            <div class="sto-card-value" style="color:var(--mint)">{short(r.bytes_freed)}<span class="sto-card-unit">" freed"</span></div>
                            <div class="muted">{format!("{} removed{}", r.removed.len(), if r.skipped.is_empty() { String::new() } else { format!(" · {} skipped", r.skipped.len()) })}</div>
                            {(!r.skipped.is_empty()).then(|| view! {
                                <ul class="sto-skipped t-mono sto-small">
                                    {r.skipped.iter().map(|k| view! { <li><span class="sto-trunc">{k.path.clone()}</span><span class="faint">{disk::reason_text(&k.reason)}</span></li> }).collect_view()}
                                </ul>
                            })}
                            <div class="faint sto-small">"Branches are kept. A fresh scan is running."</div>
                        </div>
                        <div class="sto-clean-foot"><span class="sp"></span><Button label="Done" kind=ButtonKind::Primary on_press=close /></div>
                    }.into_any(),
                    Clean::Preview(p) => {
                        let (safe, kept): (Vec<_>, Vec<_>) = p.items.iter().cloned().partition(|i| i.safe);
                        view! {
                            <Show when=move || !confirming.get() fallback=move || view! {
                                <div class="sto-confirm cut cut-stroke">
                                    <b>{move || format!("Remove {} items and free {}?", chosen().len(), short(chosen_bytes()))}</b>
                                    <p class="muted">"Worktree checkouts and build caches are deleted from disk. Branches stay; caches rebuild on the next run. The host re-checks every item and skips anything that changed."</p>
                                </div>
                                <div class="sto-clean-foot">
                                    <span class="sp"></span>
                                    <Button label="Back" kind=ButtonKind::Ghost on_press=Callback::new(move |_| confirming.set(false)) />
                                    <Button label=Signal::derive(move || format!("Remove {}", short(chosen_bytes()))) kind=ButtonKind::Danger on_press=Callback::new(move |_| s.run(chosen())) />
                                </div>
                            }>
                                <div class="sto-row">
                                    <span class="t-label" style="color:var(--mint)">"Safe · nothing is lost"</span>
                                    <span class="sp"></span>
                                    <span class="t-mono" style="color:var(--mint)">{move || format!("Selected: {}", short(chosen_bytes()))}</span>
                                </div>
                                {safe.is_empty().then(|| view! { <div class="faint sto-clean-msg">"Nothing can be removed safely right now."</div> })}
                                <div class="sto-items">
                                    {safe.iter().map(|i| {
                                        let t = i.target();
                                        let t2 = t.clone();
                                        let on = move || off.with(|o| !o.contains(&t));
                                        view! {
                                            <label class="sto-item">
                                                <input type="checkbox" prop:checked=on on:change=move |_| off.update(|o| match o.iter().position(|x| *x == t2) { Some(n) => { o.remove(n); } None => o.push(t2.clone()) }) />
                                                <span class="sto-item-kind t-label">{kind_label(&i.kind)}</span>
                                                <span class="t-mono sto-trunc sto-item-path" title=i.path.clone()>{if i.kind == "docker_build_cache" { "docker builder prune".to_string() } else { i.path.clone() }}</span>
                                                <span class="t-mono n">{short(i.bytes)}</span>
                                            </label>
                                        }
                                    }).collect_view()}
                                </div>
                                {(!kept.is_empty()).then(|| view! {
                                    <div class="t-label" style="color:var(--amber);margin-top:12px">"Kept"</div>
                                    <div class="sto-items">
                                        {kept.iter().map(|i| view! {
                                            <div class="sto-item kept">
                                                <span></span>
                                                <span class="sto-item-kind t-label">{kind_label(&i.kind)}</span>
                                                <span class="t-mono sto-trunc sto-item-path" title=i.path.clone()>{i.path.clone()}</span>
                                                <span class="faint sto-small">{disk::reason_text(i.reason.as_deref().unwrap_or(""))}</span>
                                            </div>
                                        }).collect_view()}
                                    </div>
                                })}
                                <div class="sto-clean-foot">
                                    <span class="faint sto-small">"Dirty, unmerged or in-use worktrees are never removed."</span>
                                    <span class="sp"></span>
                                    <Button label="Cancel" kind=ButtonKind::Ghost on_press=close />
                                    <Button
                                        label=Signal::derive(move || format!("Clean {}", short(chosen_bytes())))
                                        kind=ButtonKind::Primary
                                        disabled=Signal::derive(move || chosen().is_empty())
                                        on_press=Callback::new(move |_| confirming.set(true))
                                    />
                                </div>
                            </Show>
                        }.into_any()
                    }
                }}
            </div>
        </Sheet>
    }
}

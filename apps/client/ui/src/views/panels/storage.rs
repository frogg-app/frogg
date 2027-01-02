//! Storage (design M, "Merged storage view"): the host gauge and category bar beside Clean up
//! (`storage_clean.rs`), the disk map, a nested map that grows block by block as the daemon's scan
//! streams in, and tables by project, worktree and session. One scan feeds all of them. Its last
//! result is kept per host and shown on open; an old one is scanned again.
//! Map cleanup is a dry-run preview in a sheet, then an explicit confirm that executes. Full
//! width; stacks into one column when narrow.

use std::collections::HashMap;

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::{
    Button, ButtonKind, Checkbox, CountUp, Ico, Seg, Select, SelectOption, Sheet,
};
use crate::shell::panel_head::PanelHead;
use crate::state::disk::{self, short, store, Block, Clean, Node, Report, Target, Worktree};
use crate::state::{self};
use crate::views::sessions::menus::{pointer, At, Entry, PopMenu};

/// When anything under `n` last saw activity: its worktree's last activity (caches and other
/// paths inside a worktree inherit it), the newest worktree for a project, or a session's.
fn last_active(r: &Report, n: &Node) -> Option<f64> {
    let path = n.path.as_deref()?;
    let inside = |root: &str| path == root || path.starts_with(&format!("{root}/"));
    let newest = |it: &mut dyn Iterator<Item = f64>| it.filter(|t| *t > 0.0).reduce(f64::max);
    if n.kind == "project" {
        return newest(
            &mut r
                .worktrees
                .iter()
                .filter(|w| w.repo_root == path)
                .map(|w| w.last_activity_at),
        );
    }
    newest(
        &mut r
            .worktrees
            .iter()
            .filter(|w| inside(&w.path))
            .map(|w| w.last_activity_at),
    )
    .or_else(|| {
        newest(
            &mut r
                .sessions
                .iter()
                .filter(|x| inside(&x.cwd))
                .filter_map(|x| x.last_activity_at),
        )
    })
}

/// The node a block stands for: `…#rest` leaves (a node's loose files) map to the node.
fn block_node(key: &str) -> Option<Node> {
    let id = key.strip_suffix("#rest").unwrap_or(key);
    store()
        .nodes
        .with(|ns| ns.iter().find(|x| x.id == id).cloned())
}

/// Newest activity for a node: a drilled folder's own mtime, else its worktree/session's.
fn node_age(r: Option<&Report>, n: &Node) -> Option<f64> {
    n.modified_at
        .filter(|t| *t > 0.0)
        .or_else(|| r.and_then(|r| last_active(r, n)))
}

/// Heatmap colour by staleness: fresh mint through amber to coral at ~6 months, log-scaled.
fn age_colour(ms: Option<f64>) -> String {
    let Some(ms) = ms else {
        return "var(--faint)".into();
    };
    let days = ((js_sys::Date::now() - ms) / 86_400_000.0).max(0.0);
    let t = ((days + 1.0).ln() / 181f64.ln()).clamp(0.0, 1.0);
    if t < 0.5 {
        format!(
            "color-mix(in oklch, var(--amber) {:.0}%, var(--mint))",
            t * 200.0
        )
    } else {
        format!(
            "color-mix(in oklch, var(--coral) {:.0}%, var(--amber))",
            (t - 0.5) * 200.0
        )
    }
}

/// Whether a block can be listed one level deeper.
fn drillable(n: &Node) -> bool {
    n.path.is_some()
        && matches!(
            n.kind.as_str(),
            "project" | "worktree" | "build_cache" | "dir"
        )
        && (disk::mock_mode()
            || crate::state::config::feature(disk::FEATURE_LIST_DIR) == Some(true))
}

/// "12d ago · 24 Nov 2026".
fn when(ms: f64) -> String {
    let d = js_sys::Date::new(&JsValue::from_f64(ms));
    let opts = js_sys::Object::new();
    for (k, v) in [("day", "numeric"), ("month", "short"), ("year", "numeric")] {
        let _ = js_sys::Reflect::set(&opts, &k.into(), &v.into());
    }
    let date: String = d.to_locale_date_string("en-GB", &opts).into();
    format!("{} ago · {date}", age(ms))
}

/// What removing a node means: a cleanup target with its button label, or why it stays.
fn node_action(
    r: Option<&Report>,
    n: &Node,
    title: &str,
) -> Result<(String, Target, bool), String> {
    let path = n.path.clone().unwrap_or_default();
    match n.kind.as_str() {
        "worktree" => match r.and_then(|r| r.worktrees.iter().find(|w| w.path == path)) {
            Some(w) if w.cleanable || w.branch_kept => {
                Ok(("Preview removal".into(), w.target(), true))
            }
            Some(w) => Err(format!(
                "Kept: {}",
                disk::reason_text(w.clean_blocked_reason.as_deref().unwrap_or(""))
            )),
            None => Err("State arrives with the finished scan.".into()),
        },
        "build_cache" => {
            let cache = r.and_then(|r| r.build_caches.iter().find(|c| c.path == path));
            match cache {
                Some(c) if c.in_use && !c.idle => Err("Something is using it".into()),
                Some(c) => Ok((format!("Delete {title}"), c.target(), false)),
                None => Ok((
                    format!("Delete {title}"),
                    Target {
                        kind: "build_cache".into(),
                        path,
                        ..Target::default()
                    },
                    false,
                )),
            }
        }
        "docker" if n.id == "docker:build_cache" => Ok((
            "Prune build cache".into(),
            Target {
                kind: "docker_build_cache".into(),
                path: "docker".into(),
                ..Target::default()
            },
            false,
        )),
        "docker" => Err("Outside Frogg. Only the build cache is pruned here.".into()),
        "dir" | "file" if n.ignored => Ok((
            format!("Delete {title}"),
            Target {
                kind: "path".into(),
                path,
                ..Target::default()
            },
            false,
        )),
        "dir" | "file" => Err(
            "Tracked by git: only ignored files (builds, deps, caches) are removed here.".into(),
        ),
        _ => Err(String::new()),
    }
}

fn copy(text: String) {
    if let Some(w) = web_sys::window() {
        let _ = w.navigator().clipboard().write_text(&text);
    }
}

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
        let mins = ((js_sys::Date::now() - ms) / 60_000.0).floor().max(0.0);
        if mins < 60.0 {
            return format!("{mins}m");
        }
        format!("{}h", (mins / 60.0).floor())
    } else {
        format!("{d}d")
    }
}

#[component]
pub fn StoragePanel() -> impl IntoView {
    let app = state::get();
    let s = store();
    let view_tab = RwSignal::new("clean".to_string());
    Effect::new(move |_| {
        let _host = app.hosts.active_id.get();
        let ready = s.mock || crate::state::checkout::online();
        if !ready {
            return;
        }
        untrack(|| s.open());
    });
    let host = move || {
        s.status
            .with(|st| st.as_ref().map(|st| st.hostname.clone()))
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "this host".into())
    };
    let free_up = Callback::new(move |_| view_tab.set("clean".into()));
    view! {
        <div class="panel sto">
            <PanelHead title=Signal::derive(move || format!("Storage · {}", host()))>
                {move || crate::state::disk_job::job().get().map(|j| view! {
                    <button class="sto-job-chip t-mono" title="Cleanup running in the background" on:click=move |_| s.clean.set(Clean::Running)>
                        <span class="sto-prog"><i style=format!("width:{:.1}%", j.fraction() * 100.0)></i></span>
                        {format!("Freeing · {}/{} · {}", j.completed, j.total, short(j.bytes_freed))}
                    </button>
                })}
            </PanelHead>
            <div class="sto-body">
                <aside class="sto-side">
                    <Gauge />
                    <Breakdown />
                </aside>
                <main class="sto-main">
                    <LowSpace on_free=free_up />
                    {move || s.error.get().map(|e| view! { <div class="pn-error-inline t-mono">{e}</div> })}
                    <Show when=move || s.scanning.get() || s.report.with(Option::is_some)>
                        <Cards />
                    </Show>
                    <div class="sto-tabs">
                        <Seg
                            options=vec![
                                ("clean".into(), "Clean up".into()),
                                ("map".into(), "Disk map".into()),
                                ("projects".into(), "Projects".into()),
                                ("worktrees".into(), "Worktrees".into()),
                                ("sessions".into(), "Sessions".into()),
                            ]
                            value=view_tab
                            on_change=Callback::new(move |v| view_tab.set(v))
                        />
                        <span class="sp"></span>
                        <Picked />
                        <ScanState />
                        <Button
                            label=Signal::derive(move || if s.report.with(Option::is_some) { "Rescan".to_string() } else { "Scan".to_string() })
                            kind=ButtonKind::Ghost
                            icon=Ico::RefreshCw
                            disabled=Signal::derive(move || s.scanning.get())
                            on_press=Callback::new(move |_| s.scan(true))
                        />
                    </div>
                    <Show when=move || s.scanning.get()>
                        <div class="sto-prog"><i style=move || format!("width:{:.1}%", scan_fraction().unwrap_or(0.0) * 100.0)></i></div>
                    </Show>
                    {move || match view_tab.get().as_str() {
                        "map" if s.scanning.get() => view! { <MapView /> }.into_any(),
                        _ if s.report.with(Option::is_none) => view! { <NoScan /> }.into_any(),
                        "clean" => view! { <super::storage_clean::CleanUp /> }.into_any(),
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

/// Every tab until this host's first scan is in.
#[component]
fn NoScan() -> impl IntoView {
    let s = store();
    view! {
        <div class="sto-an-empty">
            {move || if s.scanning.get() {
                view! {
                    <span class="sto-wait-dot"></span>
                    <b>{scan_step_label}</b>
                    <span class="faint">"Measuring projects, worktrees, build folders, sessions and Docker. The disk map fills in as it goes."</span>
                }.into_any()
            } else {
                view! {
                    <b>"Not scanned yet"</b>
                    <span class="faint">"A scan measures projects, worktrees, build folders, sessions and Docker, and finds what can be removed. Nothing is deleted."</span>
                    <Button label="Scan" kind=ButtonKind::Primary icon=Ico::HardDrive on_press=Callback::new(move |_| s.scan(true)) />
                }.into_any()
            }}
        </div>
    }
}

/// "Scanning 24%" or "Scanned 5m ago", for every tab.
#[component]
fn ScanState() -> impl IntoView {
    let s = store();
    let now = RwSignal::new(js_sys::Date::now());
    let timer = set_interval_with_handle(
        move || {
            now.try_set(js_sys::Date::now());
        },
        std::time::Duration::from_secs(30),
    );
    on_cleanup(move || {
        if let Ok(t) = timer {
            t.clear();
        }
    });
    let label = move || {
        now.track();
        if s.scanning.get() {
            return scan_step_label();
        }
        match s.scanned_at.get() {
            Some(t) if js_sys::Date::now() - t < 60_000.0 => "Scanned just now".into(),
            Some(t) => format!("Scanned {} ago", age(t)),
            None => String::new(),
        }
    };
    view! { <span class="t-label sto-state" class:on=move || s.scanning.get()>{label}</span> }
}

/// How far the scan is, 0 to 1; None while it is still looking for things to measure.
fn scan_fraction() -> Option<f64> {
    let s = store();
    let total = s.total.get().filter(|t| *t > 1)?;
    Some((s.completed.get() as f64 / total as f64).clamp(0.0, 1.0))
}

fn scan_step_label() -> String {
    let s = store();
    let docker_next = || {
        s.total.get().is_some_and(|t| s.completed.get() + 1 == t)
            && s.nodes.with(|n| n.iter().all(|n| n.kind != "docker"))
    };
    match scan_fraction() {
        None => "Looking for worktrees".into(),
        Some(_) if docker_next() => "Waiting for Docker".into(),
        Some(f) => format!("Scanning {:.0}%", (f * 100.0).min(99.0)),
    }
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
            _ => {
                let known = r.as_ref().map_or(&[][..], |r| &r.worktrees);
                s.nodes.with(|n| disk::live_categories(n, known))
            }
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
        let reclaim = s.report.with(|r| {
            r.as_ref()
                .and_then(|r| disk::cards(r, js_sys::Date::now()).reclaimable)
        });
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
        let now = js_sys::Date::now();
        s.report.with(|r| match r {
            Some(r) if !s.scanning.get() => disk::cards(r, now),
            last => {
                let disk = s.status.with(|st| st.as_ref().and_then(|s| s.disk.clone()));
                s.nodes
                    .with(|n| disk::live_cards(n, disk.as_ref(), last.as_ref(), now))
            }
        })
    });
    let clean = crate::state::disk_clean::store();
    let ticked = Memo::new(move |_| {
        s.report.with(|r| {
            let o = crate::state::disk_clean::offer(r.as_ref()?, js_sys::Date::now());
            Some(crate::state::disk_clean::bytes_of(&clean.chosen(&o)))
        })
    });
    let reclaim_hint = move || match (ticked.get(), s.scanning.get()) {
        (None, true) => "known once the scan is done".to_string(),
        (None, false) => "build folders · worktrees · caches".into(),
        (Some(_), true) => "from the last scan · updating".into(),
        (Some(b), false) => format!("{} selected in Clean up", short(b)),
    };
    let gib = |v: f64| v / (1024.0 * 1024.0 * 1024.0);
    let card = move |label: &'static str,
                     hint: Signal<String>,
                     class: &'static str,
                     get: fn(&disk::Cards) -> Option<f64>| {
        let known = Memo::new(move |_| c.with(get).is_some());
        view! {
            <div class=format!("sto-card cut cut-stroke {class}")>
                <div class="t-label sto-card-label">{label}</div>
                <div class="sto-card-value">
                    <Show when=move || known.get() fallback=|| "–">
                        <CountUp value=Signal::derive(move || gib(c.with(get).unwrap_or(0.0))) decimals=1 />
                        <span class="sto-card-unit">"G"</span>
                    </Show>
                </div>
                <div class="t-mono faint sto-small">{hint}</div>
            </div>
        }
    };
    let fixed = |t: &'static str| Signal::derive(move || t.to_string());
    view! {
        <div class="sto-cards">
            {card("Frogg-managed", fixed("worktrees · sessions · ~/.frogg"), "", |c| Some(c.managed))}
            {card("Reclaimable now", Signal::derive(reclaim_hint), "ok", |c| c.reclaimable)}
            {card("Not Frogg", fixed("docker · system · other"), "dim", |c| Some(c.outside))}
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
    let colour_by = RwSignal::new(
        crate::state::storage::get_json::<String>("frogg-next:storage-colour")
            .unwrap_or_else(|| "type".into()),
    );
    let drill = Callback::new(move |id: String| {
        let id = id.strip_suffix("#rest").map(str::to_string).unwrap_or(id);
        s.drill(id, Callback::new(move |id: String| zoom.set(Some(id))));
    });
    // Zoom history: back/forward buttons, mouse back/forward and Alt+←/→ move through the folders
    // and blocks zoomed into, like a file browser.
    let back = RwSignal::new(Vec::<Option<String>>::new());
    let fwd = RwSignal::new(Vec::<Option<String>>::new());
    let prev = StoredValue::new(None::<String>);
    let nav = StoredValue::new(false);
    Effect::new(move |_| {
        let z = zoom.get();
        let p = prev.get_value();
        if p != z {
            if !nav.get_value() {
                back.update(|b| b.push(p));
                fwd.update(Vec::clear);
            }
            nav.set_value(false);
            prev.set_value(z);
        }
    });
    let go_back = move || {
        if let Some(z) = back.try_update(|b| b.pop()).flatten() {
            fwd.update(|f| f.push(zoom.get_untracked()));
            nav.set_value(true);
            zoom.set(z);
        }
    };
    let go_fwd = move || {
        if let Some(z) = fwd.try_update(|f| f.pop()).flatten() {
            back.update(|b| b.push(zoom.get_untracked()));
            nav.set_value(true);
            zoom.set(z);
        }
    };
    let keys_h = window_event_listener(leptos::ev::keydown, move |ev| {
        if ev.alt_key() && ev.key() == "ArrowLeft" {
            ev.prevent_default();
            go_back();
        } else if ev.alt_key() && ev.key() == "ArrowRight" {
            ev.prevent_default();
            go_fwd();
        }
    });
    let mouse_h = window_event_listener(leptos::ev::mouseup, move |ev| match ev.button() {
        3 => go_back(),
        4 => go_fwd(),
        _ => {}
    });
    on_cleanup(move || {
        keys_h.remove();
        mouse_h.remove();
    });
    let menu_at = RwSignal::new(None::<At>);
    let menu_entries = Signal::derive(move || {
        let Some(k) = selected.get() else {
            return vec![];
        };
        let Some(n) = s.nodes.with(|ns| ns.iter().find(|x| x.id == k).cloned()) else {
            return vec![];
        };
        let report = s.report.get();
        let has_kids = s.nodes.with(|ns| {
            ns.iter()
                .any(|x| x.parent_id.as_deref() == Some(k.as_str()))
        });
        let mut out = vec![Entry::Head(match node_age(report.as_ref(), &n) {
            Some(t) => format!("{} · {} · active {}", n.label, short(n.bytes), when(t)),
            None => format!("{} · {}", n.label, short(n.bytes)),
        })];
        if drillable(&n) && !k.ends_with("#rest") {
            let k3 = k.clone();
            out.push(
                Entry::item(if has_kids { "Rescan inside" } else { "Scan" }, move || {
                    drill.run(k3.clone())
                })
                .icon(Ico::Search),
            );
        }
        if has_kids {
            let k2 = k.clone();
            out.push(
                Entry::item("Zoom in", move || zoom.set(Some(k2.clone()))).icon(Ico::Maximize2),
            );
        }
        if zoom.get().is_some() {
            out.push(Entry::item("Zoom out to host", move || zoom.set(None)).icon(Ico::Minimize2));
        }
        if let Some(p) = n.path.clone() {
            out.push(Entry::item("Copy path", move || copy(p.clone())).icon(Ico::Copy));
        }
        let name = n.label.clone();
        out.push(Entry::item("Copy name", move || copy(name.clone())).icon(Ico::Copy));
        match node_action(report.as_ref(), &n, &n.label) {
            Ok((label, t, danger)) => {
                out.push(Entry::Sep);
                let t2 = t.clone();
                let picked = s.picked.with(|p| p.contains(&t));
                out.push(
                    Entry::item(
                        if picked {
                            "Unpick for cleanup"
                        } else {
                            "Pick for cleanup"
                        },
                        move || s.toggle_pick(t2.clone()),
                    )
                    .icon(Ico::Check)
                    .on(picked),
                );
                let mut e =
                    Entry::item(label, move || s.preview(vec![t.clone()])).icon(Ico::Trash2);
                if danger {
                    e = e.danger();
                }
                out.push(e);
            }
            Err(why) if !why.is_empty() => {
                out.push(Entry::Sep);
                out.push(Entry::Head(why));
            }
            Err(_) => {}
        }
        out
    });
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
        let frac = match s.total.get() {
            Some(t) if t > 0 => s.completed.get() as f64 / t as f64,
            _ => 0.0,
        };
        if s.phase.get() == "discovering" {
            2.0 + frac * 13.0
        } else {
            15.0 + frac * 85.0
        }
    };
    view! {
        <div class="sto-ticker t-mono">
            <div class="sto-nav">
                <button class="icon-btn" title="Back (Alt+←)" disabled=move || back.with(Vec::is_empty) on:click=move |_| go_back()>"‹"</button>
                <button class="icon-btn" title="Forward (Alt+→)" disabled=move || fwd.with(Vec::is_empty) on:click=move |_| go_fwd()>"›"</button>
            </div>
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
            <div class="sto-colour">
                <Seg
                    options=vec![("type".into(), "Type".into()), ("age".into(), "Age".into())]
                    value=colour_by
                    on_change=Callback::new(move |v: String| {
                        crate::state::storage::set_json("frogg-next:storage-colour", &v);
                        colour_by.set(v);
                    })
                />
            </div>
            <span class="sto-path faint">{move || if s.scanning.get() { ticker().map(|p| format!("{p}/…")).unwrap_or_default() } else if s.report.with(|r| r.is_some()) { "finished · cached".into() } else { String::new() }}</span>
            <span>{move || short(s.scanned.get().max(in_view()))}</span>
        </div>
        <div class="sto-prog"><i style=move || format!("width:{:.1}%", progress())></i></div>
        <div class="sto-map" node_ref=el on:click=move |_| selected.set(None) on:contextmenu=move |ev: web_sys::MouseEvent| ev.prevent_default()>
            <For each=move || keys.get() key=|k| k.clone() let:k>
                <MapBlock k=k by_key=by_key selected=selected zoom=zoom menu_at=menu_at colour_by=colour_by drill=drill />
            </For>
            {move || (keys.with(|k| k.is_empty()) && !s.scanning.get() && s.report.with(|r| r.is_some()))
                .then(|| view! { <div class="sto-map-empty faint">"Nothing measured here."</div> })}
            {move || (keys.with(|k| k.is_empty()) && s.scanning.get()).then(|| view! {
                <div class="sto-map-empty sto-map-wait">
                    <span class="sto-wait-dot"></span>
                    <b>{scan_step_label}</b>
                    <span class="faint">
                        {move || if s.phase.get() == "discovering" {
                            "Listing worktrees. Blocks appear as each one is measured; git state follows."
                        } else {
                            "Blocks appear as each one is measured."
                        }}
                    </span>
                </div>
            })}
        </div>
        <Show when=move || colour_by.get() == "age">
            <div class="sto-age-legend t-mono faint">
                <span>"modified"</span>
                <i style=format!("background:{}", age_colour(Some(js_sys::Date::now())))></i><span>"today"</span>
                <i style=format!("background:{}", age_colour(Some(js_sys::Date::now() - 7.0 * 86_400_000.0)))></i><span>"1w"</span>
                <i style=format!("background:{}", age_colour(Some(js_sys::Date::now() - 30.0 * 86_400_000.0)))></i><span>"1mo"</span>
                <i style=format!("background:{}", age_colour(Some(js_sys::Date::now() - 180.0 * 86_400_000.0)))></i><span>"6mo+"</span>
                <i style="background:var(--faint)"></i><span>"unknown"</span>
            </div>
        </Show>
        {move || s.drilling.get().map(|_| view! { <div class="sto-drilling t-mono"><span class="sto-wait-dot"></span>"Scanning inside…"</div> })}
        <SelBar selected=selected zoom=zoom in_view=Signal::derive(in_view) />
        <PopMenu at=menu_at entries=menu_entries width=300.0 />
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
    menu_at: RwSignal<Option<At>>,
    colour_by: RwSignal<String>,
    drill: Callback<String>,
) -> impl IntoView {
    let s = store();
    let key = StoredValue::new(k);
    let active = Memo::new(move |_| {
        let n = block_node(&key.get_value())?;
        s.report.with(|r| node_age(r.as_ref(), &n))
    });
    let picked = Memo::new(move |_| {
        if key.with_value(|k| k.ends_with("#rest")) {
            return false;
        }
        let Some(n) = block_node(&key.get_value()) else {
            return false;
        };
        let t = s
            .report
            .with(|r| node_action(r.as_ref(), &n, "").ok().map(|(_, t, _)| t));
        t.is_some_and(|t| s.picked.with(|p| p.contains(&t)))
    });
    let b = Memo::new(move |_| by_key.with(|m| key.with_value(|k| m.get(k).cloned())));
    let press = StoredValue::new(None::<TimeoutHandle>);
    let cancel_press = move || {
        if let Some(h) = press.get_value() {
            h.clear();
            press.set_value(None);
        }
    };
    let press = PressSlot(press);
    let style = move || {
        let Some(b) = b.get() else {
            return "display:none".to_string();
        };
        let colour = if colour_by.get() == "age" && !b.frame {
            age_colour(active.get())
        } else {
            disk::kind_colour(&b.kind).to_string()
        };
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
                {show_size.then(|| view! {
                    <s>{short(b.bytes)}{active.get().map(|t| format!(" · {}", age(t)))}</s>
                })}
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
            class:picked=move || picked.get()
            style=style
            title=move || b.get().map(|b| {
                let t = active.get().map(|t| format!("\nactive {}", when(t))).unwrap_or_default();
                format!("{} · {}{t}", b.path.unwrap_or(b.label), short(b.bytes))
            }).unwrap_or_default()
            on:contextmenu=move |ev: web_sys::MouseEvent| {
                ev.prevent_default();
                ev.stop_propagation();
                if let Some(blk) = b.get_untracked() {
                    selected.set(Some(blk.key));
                    menu_at.set(Some(pointer(&ev)));
                }
            }
            on:pointerdown=move |ev: web_sys::PointerEvent| {
                // Long-press on touch opens the same menu (iOS never fires contextmenu).
                if ev.pointer_type() != "touch" {
                    return;
                }
                let at = pointer(&ev);
                let h = set_timeout_with_handle(
                    move || {
                        if let Some(blk) = b.get_untracked() {
                            selected.set(Some(blk.key));
                            menu_at.set(Some(at));
                        }
                        press.set(None);
                    },
                    std::time::Duration::from_millis(500),
                )
                .ok();
                press.set(h);
            }
            on:pointerup=move |_| cancel_press()
            on:pointercancel=move |_| cancel_press()
            on:pointermove=move |ev: web_sys::PointerEvent| {
                if ev.movement_x().abs() + ev.movement_y().abs() > 6 {
                    cancel_press();
                }
            }
            on:click=move |ev: web_sys::MouseEvent| {
                ev.stop_propagation();
                let Some(blk) = b.get_untracked() else { return };
                // Ctrl/Cmd/Shift-click: add to or drop from the cleanup selection.
                if ev.ctrl_key() || ev.meta_key() || ev.shift_key() {
                    if let Some(n) = block_node(&blk.key).filter(|_| !blk.key.ends_with("#rest")) {
                        match s.report.with_untracked(|r| node_action(r.as_ref(), &n, "")) {
                            Ok((_, t, _)) => s.toggle_pick(t),
                            Err(why) => s.error.set(Some(if why.is_empty() { format!("{} can't be removed here.", n.label) } else { format!("{}: {why}", n.label) })),
                        }
                    }
                    return;
                }
                if blk.frame && ev.offset_y() < disk::FRAME_HEAD as i32 {
                    zoom.set(Some(blk.key));
                } else {
                    selected.set(Some(blk.key));
                }
            }
            on:dblclick=move |ev: web_sys::MouseEvent| {
                ev.stop_propagation();
                let Some(blk) = b.get_untracked() else { return };
                if blk.frame {
                    zoom.set(Some(blk.key));
                } else if block_node(&blk.key).is_some_and(|n| drillable(&n)) {
                    drill.run(blk.key);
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
                "Click to select · Ctrl-click to pick several · double-click to dive in · right-click for actions."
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
        let active = node.as_ref().and_then(|n| node_age(report.as_ref(), n));
        let action: AnyView = match node
            .as_ref()
            .map(|n| node_action(report.as_ref(), n, &title))
        {
            Some(Ok((label, t, danger))) => {
                let hint = (t.kind == "build_cache")
                    .then(|| view! { <span class="faint">"rebuilds on next run"</span> });
                let kind = if danger {
                    ButtonKind::Danger
                } else {
                    ButtonKind::Primary
                };
                view! { {hint} <Button label=label kind=kind on_press=Callback::new(move |_| s.preview(vec![t.clone()])) /> }.into_any()
            }
            Some(Err(why)) if !why.is_empty() => {
                view! { <span class="faint">{why}</span> }.into_any()
            }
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
                {active.map(|t| view! { <span class="t-mono muted">{format!("active {}", when(t))}</span> })}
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
            <Button label="Preview cleanup" kind=ButtonKind::Primary on_press=Callback::new(move |_| s.preview(s.picked.get_untracked())) />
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

fn state_pills(w: &Worktree, idle: Option<f64>) -> impl IntoView {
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
        {w.in_use.then(|| {
            let (tone, text) = match idle {
                Some(ms) => ("--tone:var(--amber)", format!("idle {}d", (ms / 86_400_000.0).floor())),
                None => ("--tone:var(--cyan)", "in use".to_string()),
            };
            view! { <span class="sto-pill t-mono" style=tone>{text}</span> }
        })}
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
            "cleanable" => ws.retain(|w| w.cleanable || w.branch_kept),
            "kept" => ws.retain(|w| !w.cleanable && !w.branch_kept),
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
                                let t = w.target();
                                let can_go = w.cleanable || w.branch_kept;
                                let t2 = t.clone();
                                let picked = Memo::new(move |_| s.picked.with(|p| p.contains(&t)));
                                let idle = s.report.with_untracked(|r| {
                                    r.as_ref().and_then(|r| disk::idle_ms(&w, &r.sessions, js_sys::Date::now()))
                                });
                                let reason = w.clean_blocked_reason.clone().map(|r| match (r.as_str(), idle) {
                                    ("in_use", Some(_)) => "workspace still open".to_string(),
                                    _ => disk::reason_text(&r).to_string(),
                                });
                                let creator = w.created_by.as_ref().map(|c| c.title.clone().unwrap_or_else(|| c.id.clone())).unwrap_or_else(|| "—".into());
                                let creator_kind = w.created_by.as_ref().map(|c| match c.kind.as_str() { "frogg_agent" => "Frogg agent", "claude_agent" => "Claude agent", _ => "workspace" }).unwrap_or(if w.owner == "frogg" { "Frogg" } else { "external" });
                                view! {
                                    <tr class:picked=picked class:kept=!can_go>
                                        <td class="cb">
                                            {can_go.then(|| view! {
                                                <Checkbox aria_label="Pick for cleanup" checked=picked on_change=Callback::new(move |_| s.toggle_pick(t2.clone())) />
                                            })}
                                        </td>
                                        <td>
                                            <div class="sto-cell-title t-mono">{disk::tail(&w.path).to_string()}</div>
                                            <div class="t-mono faint sto-small sto-trunc">{w.branch.clone().unwrap_or_else(|| "detached".into())}</div>
                                        </td>
                                        <td><div class="sto-pills">{state_pills(&w, idle)}</div>{reason.filter(|_| !can_go).map(|r| view! { <div class="faint sto-small">{format!("kept: {r}")}</div> })}</td>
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
    // Always closable: a running cleanup carries on in the background.
    let close = Callback::new(move |_| s.clean.set(Clean::Closed));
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
                    Clean::Running => view! {
                        <super::storage_clean::JobBar hint=true />
                        <div class="sto-clean-foot"><span class="sp"></span><Button label="Run in background" kind=ButtonKind::Ghost on_press=close /></div>
                    }.into_any(),
                    Clean::Done(r) => view! {
                        <div class="sto-clean-done">
                            <div class="sto-card-value" style="color:var(--mint)">{short(r.bytes_freed)}<span class="sto-card-unit">" freed"</span></div>
                            <div class="muted">{format!("{} removed{}", r.removed.len(), if r.skipped.is_empty() { String::new() } else { format!(" · {} skipped", r.skipped.len()) })}</div>
                            {(!r.skipped.is_empty()).then(|| view! {
                                <ul class="sto-skipped t-mono sto-small">
                                    {r.skipped.iter().map(|k| view! { <li><span class="sto-trunc">{k.path.clone()}</span><span class="faint">{disk::reason_text(&k.reason)}</span></li> }).collect_view()}
                                </ul>
                            })}
                            <div class="faint sto-small">"Branches are kept."</div>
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
                                                <Checkbox checked=Signal::derive(on) on_change=Callback::new(move |_| off.update(|o| match o.iter().position(|x| *x == t2) { Some(n) => { o.remove(n); } None => o.push(t2.clone()) })) />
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
                                    <span class="faint sto-small">"Worktrees in use or with uncommitted changes are never removed."</span>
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

/// Pending long-press timer on a map block.
#[derive(Clone, Copy)]
struct PressSlot(StoredValue<Option<TimeoutHandle>>);
impl PressSlot {
    fn set(self, h: Option<TimeoutHandle>) {
        self.0.set_value(h);
    }
}

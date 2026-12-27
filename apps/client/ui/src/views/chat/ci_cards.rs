//! Small draggable cards for the checkout's live CI runs, floating over the chat (ui-next
//! `ci/FloatingCiCards.tsx`). The run's progress is a ring drawn round the whole card border; a
//! failed run closes the ring in coral. Details expands the card upward (down on a phone)
//! into one pane listing its jobs, and the ring follows the pane's whole outline.

use leptos::prelude::*;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::{Ico, Icon};
use crate::state::ci::{dur, seconds, CiState, Run};
use crate::state::ci_float::{self, card_detail, card_face, is_run_active, DetailJob, Tone};

const CARD_W: f64 = 236.0;
const CARD_H: f64 = 40.0;
const R: f64 = 11.0;
const STROKE: f64 = 2.0;
/// Job rows shown per group before the rest fold into "+N more".
const ROWS: usize = 4;
/// Movement under this many px is a tap, not a drag.
const SLOP: f64 = 4.0;

fn perimeter(h: f64) -> f64 {
    2.0 * (CARD_W - STROKE + (h - STROKE)) - 8.0 * R + 2.0 * std::f64::consts::PI * R
}

fn tint(t: Tone) -> &'static str {
    match t {
        Tone::Run => "var(--cyan)",
        Tone::Ok => "var(--mint)",
        Tone::Fail => "var(--coral)",
        Tone::Cancel => "var(--faint)",
    }
}

/// Mounts the watch for `cwd` and floats its cards, stacked up from the bottom right, or down
/// from the top centre on a phone.
#[component]
pub fn FloatingCiCards(#[prop(into)] cwd: Signal<Option<String>>) -> impl IntoView {
    let f = ci_float::store();
    let app = crate::state::get();
    // (Re)watch while the session's cwd is known and the host is online.
    let stop = StoredValue::new_local(None::<Box<dyn FnOnce()>>);
    Effect::new(move |_| {
        // A host switch queues this effect and closes the chat; it can still run once after
        // the chat's signals are gone.
        let Some(c) = cwd.try_get() else { return };
        let online = app.conn.active_link().conn == crate::state::Conn::Online;
        if let Some(s) = stop.try_update_value(Option::take).flatten() {
            s();
        }
        if let (true, Some(c)) = (online, c) {
            let s = ci_float::watch(c).map(|s| Box::new(s) as Box<dyn FnOnce()>);
            stop.set_value(s);
        }
    });
    on_cleanup(move || {
        if let Some(s) = stop.try_update_value(Option::take).flatten() {
            s();
        }
    });
    let shown = Memo::new(move |_| {
        let Some(c) = cwd.try_get().flatten() else {
            return Vec::new();
        };
        let runs = f.runs.with(|m| m.get(&c).cloned().unwrap_or_default());
        f.dismissed
            .with(|d| ci_float::visible_runs(&runs, d))
            .into_iter()
            .take(4)
            .collect::<Vec<_>>()
    });
    let each = move || shown.get();
    let key = |r: &Run| r.id.clone();
    let child = move |run: Run| {
        let id = run.id.clone();
        let live = Memo::new(move |_| shown.with(|s| s.iter().find(|r| r.id == id).cloned()));
        view! { <Card run=live fallback=run /> }
    };
    view! {
        <Show when=move || shown.with(|s| !s.is_empty())>
            <div class="ci-float">
                <For each=each key=key children=child />
            </div>
        </Show>
    }
}

#[component]
fn Card(run: Memo<Option<Run>>, fallback: Run) -> impl IntoView {
    let f = ci_float::store();
    let app = crate::state::get();
    let fallback = StoredValue::new(fallback);
    let get = move || run.get().unwrap_or_else(|| fallback.get_value());
    let id = StoredValue::new(fallback.with_value(|r| r.id.clone()));
    // A 1s clock while the run is going.
    let now = RwSignal::new(0u64);
    if let Ok(h) = set_interval_with_handle(
        move || {
            if run.try_with_untracked(|r| r.as_ref().is_some_and(is_run_active)) == Some(true) {
                now.update(|n| *n += 1);
            }
        },
        std::time::Duration::from_millis(1000),
    ) {
        on_cleanup(move || h.clear());
    }
    let face = Memo::new(move |_| {
        now.track();
        let r = get();
        let elapsed = seconds(r.started_at.as_deref(), None);
        let took = seconds(r.started_at.as_deref(), r.completed_at.as_deref());
        card_face(&r, elapsed, took)
    });
    let saved = move || {
        f.offset
            .with(|o| o.get(&id.get_value()).copied())
            .unwrap_or((0.0, 0.0))
    };
    // Drag state: pointer start, offset at start, live offset, and whether it moved past SLOP.
    let drag = RwSignal::new(None::<(f64, f64, f64, f64)>);
    let live = RwSignal::new(None::<(f64, f64)>);
    let moved = StoredValue::new(false);
    let on_down = move |ev: web_sys::PointerEvent| {
        if ev.button() != 0 {
            return;
        }
        let (ox, oy) = saved();
        drag.set(Some((ev.client_x() as f64, ev.client_y() as f64, ox, oy)));
        moved.set_value(false);
    };
    let on_move = move |ev: web_sys::PointerEvent| {
        let Some((sx, sy, ox, oy)) = drag.get_untracked() else {
            return;
        };
        let (dx, dy) = (ev.client_x() as f64 - sx, ev.client_y() as f64 - sy);
        if !moved.get_value() && dx.abs() + dy.abs() > SLOP {
            moved.set_value(true);
            if let Some(t) = ev
                .current_target()
                .and_then(|t| wasm_bindgen::JsCast::dyn_into::<web_sys::Element>(t).ok())
            {
                let _ = t.set_pointer_capture(ev.pointer_id());
            }
        }
        if moved.get_value() {
            live.set(Some((ox + dx, oy + dy)));
        }
    };
    let on_up = move |_: web_sys::PointerEvent| {
        if let Some((x, y)) = live.get_untracked() {
            f.moved(&id.get_value(), x, y);
        }
        drag.set(None);
        live.set(None);
    };
    let dragging = move || live.with(Option::is_some);
    let style = move || {
        let (x, y) = live.get().unwrap_or_else(saved);
        let lift = if dragging() {
            " rotate(-2deg) scale(1.03)"
        } else {
            ""
        };
        format!("transform:translate({x}px,{y}px){lift}")
    };
    let open_now = move || f.expanded.with(|e| e.contains(&id.get_value()));
    let detail = Memo::new(move |_| {
        now.track();
        card_detail(&get(), seconds)
    });
    // The ring is drawn to the card's measured height, so it wraps the details too.
    let card = NodeRef::<leptos::html::Div>::new();
    let height = RwSignal::new(CARD_H);
    let observer = StoredValue::new_local(None::<(web_sys::ResizeObserver, Closure<dyn FnMut()>)>);
    Effect::new(move |_| {
        let Some(el) = card.get() else { return };
        let el2 = el.clone();
        let cb = Closure::<dyn FnMut()>::new(move || {
            let h = el2.offset_height() as f64;
            if h > 0.0 {
                height.try_set(h);
            }
        });
        if let Ok(ro) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            ro.observe(&el);
            observer.set_value(Some((ro, cb)));
        }
    });
    on_cleanup(move || {
        if let Some((ro, _)) = observer.try_update_value(Option::take).flatten() {
            ro.disconnect();
        }
    });
    let open = move |_| {
        if moved.get_value() {
            return;
        }
        app.ui.set_tool(crate::state::Tool::Prs);
        app.ui.open_run.set(Some(id.get_value()));
    };
    let rect = move |h: f64, stroke: String, dash: Option<String>| {
        view! {
            <rect
                x=STROKE / 2.0
                y=STROKE / 2.0
                width=CARD_W - STROKE
                height=h - STROKE
                rx=R
                fill="none"
                stroke-width=STROKE
                stroke=stroke
                stroke-linecap="round"
                stroke-dasharray=dash
            />
        }
    };
    view! {
        <div
            node_ref=card
            class="ci-card"
            data-own-drag=""
            class:lifted=dragging
            class:open=open_now
            style=style
            aria-label=move || face.with(|f| format!("{}, {}", f.title, f.sub))
            on:pointerdown=on_down
            on:pointermove=on_move
            on:pointerup=on_up
            on:pointercancel=move |_| {
                drag.set(None);
                live.set(None);
            }
        >
            <svg class="ci-ring" width=CARD_W height=move || height.get() aria-hidden="true">
                {move || {
                    let fc = face.get();
                    let h = height.get();
                    let p = perimeter(h);
                    let ring = tint(fc.tone);
                    let base = if fc.tone == Tone::Run { "var(--line2)" } else { ring };
                    view! {
                        {rect(h, base.to_owned(), None)}
                        {(fc.tone == Tone::Run).then(|| rect(h, ring.to_owned(), Some(format!("{} {p}", fc.progress * p))))}
                    }
                }}
            </svg>
            <Show when=open_now>
                <Details detail=detail run=Signal::derive(get) />
            </Show>
            <div class="ci-card-in">
                <span class="ci-grip" aria-label="Drag">
                    {(0..6).map(|_| view! { <span class="ci-dot"></span> }).collect_view()}
                </span>
                <button class="ci-card-text" on:click=open>
                    <span class="ci-card-title">{move || face.with(|f| f.title.clone())}</span>
                    <span class="ci-card-sub t-mono">{move || face.with(|f| f.sub.clone())}</span>
                </button>
                {move || face.with(|f| f.pct.clone()).map(|pct| view! {
                    <span class="ci-card-pct t-mono" style=format!("color:{}", tint(face.with(|f| f.tone)))>{pct}</span>
                })}
                <button
                    class="ci-card-tog"
                    class:open=open_now
                    aria-expanded=move || open_now().to_string()
                    on:pointerdown=|ev| ev.stop_propagation()
                    on:click=move |_| f.toggle_expanded(&id.get_value())
                >
                    <Icon ico=Ico::ChevronDown size=10.0 />
                    {move || if open_now() { "Hide" } else { "Details" }}
                </button>
                <button
                    class="ci-card-x"
                    aria-label="Hide this CI card"
                    on:pointerdown=|ev| ev.stop_propagation()
                    on:click=move |_| f.dismiss(&id.get_value())
                >
                    <Icon ico=Ico::X size=12.0 />
                </button>
            </div>
        </div>
    }
}

/// The expanded part of a card: job groups, then Open run and Logs.
#[component]
fn Details(detail: Memo<ci_float::Detail>, run: Signal<Run>) -> impl IntoView {
    let app = crate::state::get();
    let open_run = move |_| {
        app.ui.set_tool(crate::state::Tool::Prs);
        app.ui
            .open_run
            .set(Some(run.with_untracked(|r| r.id.clone())));
    };
    // Logs goes to the first failed job's page, else the run's.
    let logs = move || {
        detail
            .with(|d| d.failed.first().and_then(|j| j.url.clone()))
            .or_else(|| run.with(|r| r.url.clone()))
    };
    let group = move |label: &'static str, jobs: Vec<DetailJob>| {
        let n = jobs.len();
        (n > 0).then(|| {
            let more = n.saturating_sub(ROWS);
            view! {
                <div class="ci-sec t-mono">{format!("{label} · {n}")}</div>
                {jobs.into_iter().take(ROWS).map(job_row).collect_view()}
                {(more > 0).then(|| view! { <div class="ci-jr ci-jr-more">{format!("+{more} more")}</div> })}
            }
        })
    };
    view! {
        <div class="ci-detail" on:pointerdown=|ev| ev.stop_propagation()>
            {move || {
                let d = detail.get();
                view! {
                    {group("FAILED", d.failed)}
                    {group("RUNNING", d.running)}
                    {group("QUEUED", d.queued)}
                    {(d.passed > 0).then(|| view! {
                        <div class="ci-jr">
                            <span class="ci-jd ok"></span>
                            <span class="ci-jn ci-quiet">{format!("{} passed", d.passed)}</span>
                        </div>
                    })}
                }
            }}
            <div class="ci-foot">
                <span class="ci-foot-fill"></span>
                {move || logs().map(|u| view! {
                    <button class="ci-btn" on:click=move |_| crate::native::open_external(&u)>"Logs"</button>
                })}
                <button class="ci-btn" on:click=open_run>"Open run"</button>
            </div>
        </div>
    }
}

fn job_row(j: DetailJob) -> impl IntoView {
    let fail = j.state == CiState::Fail;
    let right = match (j.state, j.secs) {
        (CiState::Wait, _) => "queued".to_owned(),
        (_, Some(s)) => dur(s),
        _ => String::new(),
    };
    let title = j.step.clone();
    let side = if fail { j.step.unwrap_or(right) } else { right };
    view! {
        <div class="ci-jr" title=title>
            <span class=format!("ci-jd {}", j.state.class())></span>
            <span class="ci-jn" class:ci-loud=fail>{j.name}</span>
            <span class="ci-jt t-mono">{side}</span>
        </div>
    }
}

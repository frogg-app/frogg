//! Small draggable cards for the checkout's live CI runs, floating over the chat (ui-next
//! `ci/FloatingCiCards.tsx`). The run's progress is a ring drawn round the whole card border; a
//! failed run closes the ring in coral.

use leptos::prelude::*;

use crate::components::{Ico, Icon};
use crate::state::ci::{seconds, Run};
use crate::state::ci_float::{self, card_face, is_run_active, Tone};

const CARD_W: f64 = 212.0;
const CARD_H: f64 = 40.0;
const R: f64 = 9.0;
const STROKE: f64 = 2.0;
const GAP: f64 = 8.0;
/// Movement under this many px is a tap, not a drag.
const SLOP: f64 = 4.0;

fn perimeter() -> f64 {
    2.0 * (CARD_W - STROKE + (CARD_H - STROKE)) - 8.0 * R + 2.0 * std::f64::consts::PI * R
}

fn tint(t: Tone) -> &'static str {
    match t {
        Tone::Run => "var(--cyan)",
        Tone::Ok => "var(--mint)",
        Tone::Fail => "var(--coral)",
        Tone::Cancel => "var(--faint)",
    }
}

/// Mounts the watch for `cwd` and floats its cards, stacked up from the bottom right.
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
    let each = move || shown.get().into_iter().enumerate().collect::<Vec<_>>();
    let key = |x: &(usize, Run)| (x.0, x.1.id.clone());
    let child = move |x: (usize, Run)| {
        let (slot, run) = x;
        let id = run.id.clone();
        let live = Memo::new(move |_| shown.with(|s| s.iter().find(|r| r.id == id).cloned()));
        view! { <Card run=live fallback=run index=slot /> }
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
fn Card(run: Memo<Option<Run>>, fallback: Run, index: usize) -> impl IntoView {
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
        format!(
            "bottom:{}px;transform:translate({x}px,{y}px){lift}",
            index as f64 * (CARD_H + GAP)
        )
    };
    let open = move |_| {
        if moved.get_value() {
            return;
        }
        app.ui.set_tool(crate::state::Tool::Prs);
        app.ui.open_run.set(Some(id.get_value()));
    };
    let p = perimeter();
    let rect = move |stroke: String, dash: Option<String>| {
        view! {
            <rect
                x=STROKE / 2.0
                y=STROKE / 2.0
                width=CARD_W - STROKE
                height=CARD_H - STROKE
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
            class="ci-card"
            class:lifted=dragging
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
            <svg class="ci-ring" width=CARD_W height=CARD_H aria-hidden="true">
                {move || {
                    let fc = face.get();
                    let ring = tint(fc.tone);
                    let base = if fc.tone == Tone::Run { "var(--line2)" } else { ring };
                    view! {
                        {rect(base.to_owned(), None)}
                        {(fc.tone == Tone::Run).then(|| rect(ring.to_owned(), Some(format!("{} {p}", fc.progress * p))))}
                    }
                }}
            </svg>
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

//! The rail (ui-next `Rail.tsx`, the polish bar): a 58px icon column that widens to 212px on
//! hover intent (140ms) or keyboard focus, floating over the content with a shadow; pinned it
//! takes the full width in flow, and in icon-only mode it never widens. After a pick it folds away until the pointer leaves or rests
//! on another item. One 2px indicator glides between items.

use std::time::Duration;

use leptos::html;
use leptos::prelude::*;

use super::tools::{badge, shown_groups, ToolMeta};
use crate::components::{Ico, Icon, Logo};
use crate::state::prefs::RailMode;
use crate::state::Tool;

const OPEN_DELAY: u64 = 140;
const CLOSE_MS: f64 = 240.0;
const REOPEN_DWELL: u64 = 450;

#[derive(Clone, Copy)]
struct RailCtl {
    hover: RwSignal<bool>,
    focus: RwSignal<bool>,
    suppressed: RwSignal<bool>,
    picked: StoredValue<Option<Tool>>,
    inside: StoredValue<bool>,
    closing_until: StoredValue<f64>,
    /// Bumped to cancel pending timers of each kind.
    open_gen: StoredValue<u64>,
    dwell_gen: StoredValue<u64>,
    blur_gen: StoredValue<u64>,
}

fn after(ms: u64, f: impl FnOnce() + 'static) {
    set_timeout(f, Duration::from_millis(ms));
}

impl RailCtl {
    fn new() -> Self {
        Self {
            hover: RwSignal::new(false),
            focus: RwSignal::new(false),
            suppressed: RwSignal::new(false),
            picked: StoredValue::new(None),
            inside: StoredValue::new(false),
            closing_until: StoredValue::new(0.0),
            open_gen: StoredValue::new(0),
            dwell_gen: StoredValue::new(0),
            blur_gen: StoredValue::new(0),
        }
    }

    /// Tolerates a disposed rail: removing it (the window shrinking to the phone layout) blurs
    /// its focused item, and that handler runs after disposal.
    fn bump(v: StoredValue<u64>) -> u64 {
        v.try_update_value(|g| {
            *g += 1;
            *g
        })
        .unwrap_or_default()
    }

    fn wait(&self, min: u64) -> u64 {
        let left = self.closing_until.get_value() - js_sys::Date::now();
        min.max(left.max(0.0) as u64)
    }

    fn enter(self) {
        self.inside.set_value(true);
        let g = Self::bump(self.open_gen);
        after(self.wait(OPEN_DELAY), move || {
            if self.open_gen.try_get_value() == Some(g) {
                self.hover.set(true);
            }
        });
    }

    fn leave(self) {
        self.inside.set_value(false);
        Self::bump(self.open_gen);
        Self::bump(self.dwell_gen);
        self.hover.set(false);
        self.suppressed.set(false);
        self.picked.set_value(None);
    }

    fn item_hover(self, id: Tool) {
        let g = Self::bump(self.dwell_gen);
        let picked = self.picked.get_value();
        if picked.is_none() || picked == Some(id) {
            return;
        }
        // Sweeping across items on the way out is not intent; resting on one is.
        after(self.wait(REOPEN_DWELL), move || {
            if self.dwell_gen.try_get_value() == Some(g) {
                self.picked.set_value(None);
                self.suppressed.set(false);
            }
        });
    }

    fn item_focus(self, ev: web_sys::FocusEvent) {
        Self::bump(self.blur_gen);
        // Mouse clicks focus too, and the window restores focus to the last clicked item when it
        // becomes active again; only keyboard focus (pointer elsewhere, :focus-visible) opens the rail.
        use wasm_bindgen::JsCast;
        let visible = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .is_some_and(|e| e.matches(":focus-visible").unwrap_or(false));
        if self.inside.get_value() || !visible {
            return;
        }
        self.suppressed.set(false);
        self.focus.set(true);
    }

    fn item_blur(self) {
        let g = Self::bump(self.blur_gen);
        after(60, move || {
            if self.blur_gen.try_get_value() == Some(g) {
                self.focus.set(false);
            }
        });
    }

    fn fold(self) {
        self.closing_until.set_value(js_sys::Date::now() + CLOSE_MS);
        self.suppressed.set(true);
    }
}

#[component]
pub fn Rail() -> impl IntoView {
    let app = crate::state::get();
    let ctl = RailCtl::new();
    let mode = Memo::new(move |_| app.prefs.rail_mode());
    let pinned = Memo::new(move |_| mode.get() == RailMode::Open);
    let open = Memo::new(move |_| match mode.get() {
        RailMode::Open => true,
        RailMode::Icons => false,
        RailMode::Hover => (ctl.hover.get() || ctl.focus.get()) && !ctl.suppressed.get(),
    });
    // The names the icon-only rail doesn't write out.
    let tip = move |name: String| (mode.get() == RailMode::Icons).then_some(name);
    let pin_label = move || {
        crate::i18n::t(match mode.get().next() {
            RailMode::Open => "rail.keep_open",
            RailMode::Icons => "rail.icons_only",
            RailMode::Hover => "rail.on_hover",
        })
    };
    let groups = Memo::new(move |_| {
        shown_groups(&app).map(|g| g.into_iter().map(|t| t.id).collect::<Vec<_>>())
    });

    // The glide indicator follows the active item's offset within the rail.
    let rail = NodeRef::<html::Div>::new();
    let glide_y = RwSignal::new(None::<f64>);
    Effect::new(move |_| {
        let tool = app.ui.tool.get();
        groups.track();
        request_animation_frame(move || {
            // The rail may have unmounted (e.g. resized to phone width) before
            // this frame runs; its NodeRef and signals are then disposed.
            let Some(root) = rail.try_get_untracked().flatten() else {
                return;
            };
            let el = root
                .query_selector(&format!("[data-tool=\"{}\"]", tool.id()))
                .ok()
                .flatten();
            use wasm_bindgen::JsCast;
            let _ = glide_y.try_set(
                el.and_then(|e| e.dyn_into::<web_sys::HtmlElement>().ok())
                    .map(|e| e.offset_top() as f64),
            );
        });
    });

    let pick = move |id: Tool| {
        app.ui.pick_tool(id);
        // A wait started by hovering would open the rail again over the list just picked.
        RailCtl::bump(ctl.dwell_gen);
        ctl.picked.set_value(Some(id));
        if !pinned.get_untracked() {
            ctl.fold();
        } else {
            ctl.suppressed.set(true);
        }
        ctl.focus.set(false);
    };
    let report_open = RwSignal::new(false);
    let toggle_pin = move |_| {
        let next = mode.get_untracked().next();
        app.prefs.set_rail_mode(next);
        if next != RailMode::Open {
            ctl.fold();
        }
    };

    let item = move |t: ToolMeta| {
        let id = t.id;
        let on = Memo::new(move |_| app.ui.tool.get() == id);
        view! {
            <div class="ri-wrap" data-tool=id.id()>
                <button
                    class="ri-press"
                    aria-label=move || super::tools::name(id)
                    title=move || tip(super::tools::name(id).to_string())
                    aria-current=move || on.get().then_some("page")
                    on:click=move |_| pick(id)
                    on:pointerenter=move |_| ctl.item_hover(id)
                    on:focus=move |ev| ctl.item_focus(ev)
                    on:blur=move |_| ctl.item_blur()
                >
                    <div
                        class="ri cut"
                        class:on=move || on.get()
                        class:ri-kbd=move || ctl.focus.get()
                        style=move || if on.get() { "--c:12px" } else { "--c:8px" }
                    >
                        <span class="ri-icon">
                            <Icon ico=t.icon size=18.0 />
                            {super::tools::work_ring(id)}
                            {move || badge(&app, id).map(|n| view! { <span class="badge">{n}</span> })}
                            {move || archive_tick(&app, id).then(|| view! { <span class="ri-tick"></span> })}
                        </span>
                        <span class="ri-label" class:shown=move || open.get()>
                            {move || super::tools::name(id)}
                            {move || archive_fig(&app, id).map(|f| view! { <span class="t-mono ri-fig">{f}</span> })}
                        </span>
                    </div>
                </button>
            </div>
        }
    };
    let group = move |g: usize| {
        move || {
            groups.get()[g]
                .iter()
                .map(|id| item(super::tools::meta(*id)))
                .collect_view()
        }
    };

    view! {
        <div class="rail-slot" class:pinned=move || pinned.get()>
            <div
                class="rail"
                class:open=move || open.get()
                class:float=move || open.get() && !pinned.get()
                node_ref=rail
                on:pointerenter=move |_| ctl.enter()
                on:pointerleave=move |_| ctl.leave()
            >
                <div
                    class="rail-glide"
                    style=move || match glide_y.get() {
                        Some(y) => format!("transform:translateY({}px)", y + 6.0),
                        None => "opacity:0".into(),
                    }
                ></div>
                <div class="rail-logo">
                    <span class="rail-mark">
                        <Logo size=26.0 motion=Signal::derive(move || app.prefs.text("logoMotion")) />
                    </span>
                    <span class="t-display rail-word" class:shown=move || open.get()>"frogg"</span>
                </div>
                {group(0)}
                <div class="rail-sep"></div>
                {group(1)}
                <div class="spacer"></div>
                {group(2)}
                <Show when=super::bug_report::available>
                    <button
                        class="ri-press rail-pin rail-report"
                        aria-label="Report a problem"
                        title=move || tip("Report a problem".to_owned())
                        on:click=move |_| report_open.set(true)
                    >
                        <span class="ri-icon">
                            <Icon ico=Ico::Bug size=15.0 />
                        </span>
                        <span class="rail-pin-t" class:shown=move || open.get()>"Report a problem"</span>
                    </button>
                </Show>
                <super::bug_report::BugReportSheet open=report_open />
                <button
                    class="ri-press rail-pin"
                    aria-label=pin_label
                    title=move || tip(pin_label().to_string())
                    on:click=toggle_pin
                >
                    <span class="ri-icon">
                        <Icon
                            ico=Signal::derive(move || if pinned.get() { Ico::PanelLeftClose } else { Ico::PanelLeftOpen })
                            size=15.0
                        />
                    </span>
                    <span class="rail-pin-t" class:shown=move || open.get()>
                        {pin_label}
                    </span>
                </button>
            </div>
        </div>
    }
}

/// D10: the Archive item's quiet corner tick when sessions are eligible for deletion or more
/// than 10 GB is reclaimable. Off when `railBadge = none`.
fn archive_tick(app: &crate::state::AppState, id: crate::state::Tool) -> bool {
    if id != crate::state::Tool::Archive || app.prefs.text("railBadge") == "none" {
        return false;
    }
    let a = crate::state::archive::store();
    a.any_eligible() || a.reclaimable() > crate::state::archive::TICK_BYTES
}

/// The open rail's reclaimable figure beside "Archive".
fn archive_fig(app: &crate::state::AppState, id: crate::state::Tool) -> Option<String> {
    if id != crate::state::Tool::Archive || app.prefs.text("railBadge") == "none" {
        return None;
    }
    let n = crate::state::archive::store().reclaimable();
    (n > 0.0).then(|| {
        crate::state::config::fmt_bytes(n)
            .replace("GiB", "GB")
            .replace("MiB", "MB")
    })
}

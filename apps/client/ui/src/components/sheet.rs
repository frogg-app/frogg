//! Overlays (ui-next `Floating.tsx`, the Select sheet, dialog styles): a modal `Sheet` (centred
//! card on wide layouts, bottom sheet on phones) and an anchored `Floating` popover. Both play
//! the overlay motion in and out and close on Escape or a scrim press.

use leptos::prelude::*;

use super::presence::use_presence;
use super::{Ico, Icon};
use crate::theme::{OVERLAY_OUT_MS, TOAST_OUT_MS};

#[component]
pub fn Sheet(
    #[prop(into)] open: Signal<bool>,
    on_close: Callback<()>,
    #[prop(optional, into)] title: Option<String>,
    /// Max width of the card on wide layouts.
    #[prop(default = 460.0)]
    width: f64,
    children: ChildrenFn,
) -> impl IntoView {
    let vp = crate::state::get().viewport;
    let p = use_presence(open, TOAST_OUT_MS.max(OVERLAY_OUT_MS));
    // One Escape (or system back) closes only the top layer.
    crate::shell::modal_stack::use_modal_layer(open, on_close);
    let children = StoredValue::new(children);
    let title = StoredValue::new(title);
    // Always portalled to <body>: a transformed ancestor (panels, the rail) would otherwise
    // trap the fixed overlay, and stacking stays one global scale (see components.css).
    view! {
        <leptos::portal::Portal>
        <Show when=move || p.mounted.get()>
            <div class="layer" class:closing=move || p.closing.get()>
                <div
                    class=move || {
                        format!("scrim {}", if p.closing.get() { "m-fade-out" } else { "m-fade-in" })
                    }
                    on:click=move |_| on_close.run(())
                ></div>
                <div
                    class=move || {
                        let phone = vp.phone();
                        let motion = match (phone, p.closing.get()) {
                            (true, false) => "m-sheet-in",
                            (true, true) => "m-sheet-out",
                            (false, false) => "m-rise",
                            (false, true) => "m-pop-out",
                        };
                        format!("sheet cut flip cut-stroke {} {motion}", if phone { "phone" } else { "wide" })
                    }
                    style=format!("--w:{width}px")
                    role="dialog"
                    aria-modal="true"
                >
                    {move || {
                        title
                            .get_value()
                            .map(|t| {
                                view! {
                                    <div class="sheet-head">
                                        <span class="t-display sheet-title">{t}</span>
                                        <button class="icon-btn" aria-label="Close" on:click=move |_| on_close.run(())>
                                            <Icon ico=Ico::X size=16.0 />
                                        </button>
                                    </div>
                                }
                            })
                    }}
                    <div class="sheet-body">{move || children.with_value(|c| c())}</div>
                </div>
            </div>
        </Show>
        </leptos::portal::Portal>
    }
}

/// A popover for the element it is placed in (its anchor): below it (`up = false`) or above it.
/// It renders on the top layer (a portal, `position: fixed`), so it is never clipped by a dialog
/// or scroller and never changes the layout under it. Once laid out it flips to the side with
/// more room, caps its height to that room, and shifts sideways to stay in the window.
#[component]
pub fn Floating(
    #[prop(into)] open: Signal<bool>,
    on_close: Callback<()>,
    #[prop(optional)] up: bool,
    #[prop(optional)] align_right: bool,
    #[prop(optional, into)] class: String,
    /// Opens at this viewport point (a right-click) instead of against the anchor.
    #[prop(optional, into)]
    point: MaybeProp<(f64, f64)>,
    /// Narrowest the popover gets (it is never narrower than its anchor). Default 180px.
    #[prop(optional)]
    min_width: Option<f64>,
    /// On phones, dock to the bottom edge as a sheet instead of hanging off the anchor.
    #[prop(optional)]
    sheet_on_phone: bool,
    children: ChildrenFn,
) -> impl IntoView {
    let vp = crate::state::get().viewport;
    let as_sheet = move || sheet_on_phone && vp.phone();
    let min_w = min_width.unwrap_or(180.0);
    let p = use_presence(open, OVERLAY_OUT_MS);
    // One Escape (or system back) closes only the top layer.
    crate::shell::modal_stack::use_modal_layer(open, on_close);
    let children = StoredValue::new(children);
    let class = StoredValue::new(class);
    let node = NodeRef::<leptos::html::Div>::new();
    // Marks the anchor in place; the popover itself lives in the portal.
    let marker = NodeRef::<leptos::html::Span>::new();
    let side_up = RwSignal::new(up);
    Effect::new(move |_| {
        if !p.mounted.get() {
            side_up.set(up);
            return;
        }
        let pt = point.get();
        if as_sheet() {
            request_animation_frame(move || {
                if let Some(el) = node.try_get_untracked().flatten() {
                    let _ = web_sys::HtmlElement::style(&el).remove_property("visibility");
                }
            });
            return;
        }
        request_animation_frame(move || place(node, marker, pt, up, align_right, min_w, side_up));
    });
    let resize = window_event_listener(leptos::ev::resize, move |_| {
        if p.mounted.get_untracked() && !as_sheet() {
            place(
                node,
                marker,
                point.get_untracked(),
                up,
                align_right,
                min_w,
                side_up,
            );
        }
    });
    on_cleanup(move || resize.remove());
    view! {
        <span node_ref=marker class="floating-anchor" aria-hidden="true"></span>
        <leptos::portal::Portal>
            <Show when=move || p.mounted.get()>
                <div
                    class="floating-catch"
                    class:sheet-scrim=as_sheet
                    on:click=move |_| on_close.run(())
                    on:contextmenu=move |ev| {
                        ev.prevent_default();
                        on_close.run(());
                    }
                ></div>
                <div
                    node_ref=node
                    class=move || {
                        let up = side_up.get();
                        if as_sheet() {
                            let motion = if p.closing.get() { "m-sheet-out" } else { "m-sheet-in" };
                            return format!("floating as-sheet {motion} {}", class.get_value());
                        }
                        let motion = match (up, p.closing.get()) {
                            (_, true) => "m-pop-out",
                            (true, false) => "m-pop-up",
                            (false, false) => "m-pop-down",
                        };
                        format!(
                            "floating {} {motion} {}",
                            if up { "up" } else { "down" },
                            class.get_value(),
                        )
                    }
                    style="visibility:hidden"
                >
                    {move || children.with_value(|c| c())}
                </div>
            </Show>
        </leptos::portal::Portal>
    }
}

/// Places a `Floating` against its anchor's rect: side with room, height capped to it, and
/// horizontally inside the window.
fn place(
    node: NodeRef<leptos::html::Div>,
    marker: NodeRef<leptos::html::Span>,
    point: Option<(f64, f64)>,
    prefer_up: bool,
    align_right: bool,
    min_width: f64,
    side_up: RwSignal<bool>,
) {
    use super::fit;
    // A menu row that leaves the view takes the popover with it before this frame runs.
    let (Some(el), Some(m)) = (
        node.try_get_untracked().flatten(),
        marker.try_get_untracked().flatten(),
    ) else {
        return;
    };
    // A pointer-opened menu anchors to a zero-size rect at the pointer, left-aligned.
    let (a_top, a_bottom, a_left, a_right, a_width) = match point {
        Some((x, y)) => (y, y, x, x, 0.0),
        None => {
            let Some(anchor) = m.parent_element() else {
                return;
            };
            let a = anchor.get_bounding_client_rect();
            (a.top(), a.bottom(), a.left(), a.right(), a.width())
        }
    };
    let align_right = align_right && point.is_none();
    let style = web_sys::HtmlElement::style(&el);
    let _ = style.set_property("min-width", &format!("{}px", a_width.max(min_width)));
    let _ = style.remove_property("max-height");
    let need = el.scroll_height() as f64 + 2.0;
    let (above, below) = fit::room_around(a_top, a_bottom, 4.0);
    let up = fit::flip_up(prefer_up, need, above, below);
    let room = if up { above } else { below }.max(80.0);
    let _ = style.set_property("max-height", &format!("{}px", need.min(room)));
    let (vw, vh) = web_sys::window()
        .map(|w| {
            (
                w.inner_width()
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(1024.0),
                w.inner_height()
                    .ok()
                    .and_then(|v| v.as_f64())
                    .unwrap_or(768.0),
            )
        })
        .unwrap_or((1024.0, 768.0));
    if up {
        let _ = style.set_property(
            "bottom",
            &format!("{}px", vh - a_top + if point.is_some() { 0.0 } else { 4.0 }),
        );
        let _ = style.remove_property("top");
    } else {
        let _ = style.set_property(
            "top",
            &format!("{}px", a_bottom + if point.is_some() { 0.0 } else { 4.0 }),
        );
        let _ = style.remove_property("bottom");
    }
    let w = el.get_bounding_client_rect().width();
    let left = if align_right { a_right - w } else { a_left };
    let left = left.min(vw - w - 8.0).max(8.0);
    let _ = style.set_property("left", &format!("{left}px"));
    let _ = style.remove_property("visibility");
    if up != side_up.get_untracked() {
        side_up.set(up);
    }
}

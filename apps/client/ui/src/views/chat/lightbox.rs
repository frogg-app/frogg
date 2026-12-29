//! One image at the largest size the window allows, on the dialog scrim (ui-next
//! `markdown/Lightbox.tsx`). Anywhere outside the picture, the close button and Esc close it; Save
//! downloads the image (Android: into the gallery). A right-click or long press on it, or on any
//! picture in the chat, opens a menu to copy or save it. Any `<img>` in the chat (sent attachments, markdown, tool
//! output) opens it on click. The mouse wheel, a pinch, a double-click and the buttons zoom; a drag
//! or a two-finger scroll moves a zoomed picture.

use std::cell::Cell;

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::JsCast;

use crate::components::{Ico, Icon, Menu, MenuItem};
use crate::native;
use crate::shell::toast::{Toast, ToastKind};

#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub src: String,
    pub alt: String,
}

thread_local! {
    static OPEN: Cell<Option<RwSignal<Option<Shown>>>> = const { Cell::new(None) };
}

fn state() -> RwSignal<Option<Shown>> {
    if let Some(s) = OPEN.with(Cell::get) {
        return s;
    }
    // The root owns the signal for the app's life: dropping it would dispose the signal.
    let owner = crate::state::app_root();
    let s = owner.with(|| RwSignal::new(None));
    std::mem::forget(owner);
    OPEN.with(|c| c.set(Some(s)));
    s
}

pub fn open(src: impl Into<String>, alt: impl Into<String>) {
    state().set(Some(Shown {
        src: src.into(),
        alt: alt.into(),
    }));
}

/// A click handler for a container: an `<img>` inside it opens the lightbox.
pub fn on_image_click(ev: leptos::ev::MouseEvent) {
    let Some(img) = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlImageElement>().ok())
    else {
        return;
    };
    if img.class_list().contains("no-lightbox") {
        return;
    }
    let src = img.current_src();
    if src.is_empty() {
        return;
    }
    ev.prevent_default();
    open(src, img.alt());
}

/// The picture a menu is open for, and where.
#[derive(Clone, PartialEq)]
struct Target {
    image: Shown,
    at: (f64, f64),
}

/// The picture under a right-click or long press, when it is one of ours to copy.
fn menu_target(ev: &web_sys::MouseEvent) -> Option<Target> {
    let img = ev.target()?.dyn_into::<web_sys::HtmlImageElement>().ok()?;
    img.closest(".chat-body, .lightbox").ok().flatten()?;
    let src = img.current_src();
    (!src.is_empty()).then(|| Target {
        image: Shown {
            src,
            alt: img.alt(),
        },
        at: (f64::from(ev.client_x()), f64::from(ev.client_y())),
    })
}

/// Whether a click on the image's box is on the picture: a tall or wide one leaves gaps at the
/// sides of its box, and those are outside it.
fn on_picture(rect: (f64, f64, f64, f64), natural: (f64, f64), at: (f64, f64)) -> bool {
    let (x, y, w, h) = rect;
    if natural.0 <= 0.0 || natural.1 <= 0.0 {
        return true;
    }
    let k = (w / natural.0).min(h / natural.1);
    let (pw, ph) = (natural.0 * k, natural.1 * k);
    (at.0 - (x + w / 2.0)).abs() <= pw / 2.0 && (at.1 - (y + h / 2.0)).abs() <= ph / 2.0
}

fn on_image(ev: &leptos::ev::MouseEvent) -> bool {
    let Some(img) = ev
        .target()
        .and_then(|t| t.dyn_into::<web_sys::HtmlImageElement>().ok())
    else {
        return false;
    };
    let r = img.get_bounding_client_rect();
    on_picture(
        (r.x(), r.y(), r.width(), r.height()),
        (
            f64::from(img.natural_width()),
            f64::from(img.natural_height()),
        ),
        (f64::from(ev.client_x()), f64::from(ev.client_y())),
    )
}

fn copy(src: String) {
    // Started here, inside the click: browsers only allow a copy while handling one.
    let copying = native::copy_image(src);
    spawn_local(async move {
        let toast = match copying.await {
            Ok(()) => Toast::new(ToastKind::Ok, "Image copied"),
            Err(e) => Toast::new(ToastKind::Error, "Couldn't copy the image").detail(e),
        };
        crate::state::get().toasts.push(toast);
    });
}

/// Saves the shown image; `busy` blocks a second tap while one runs.
fn save(src: String, alt: String, busy: RwSignal<bool>) {
    if busy.get_untracked() {
        return;
    }
    busy.set(true);
    spawn_local(async move {
        let result = native::save_image(&src, &alt).await;
        busy.set(false);
        let toast = match result {
            Ok(native::Saved::Gallery) => {
                Toast::new(ToastKind::Ok, "Saved").detail("Pictures/Frogg")
            }
            Ok(_) => return,
            Err(e) => Toast::new(ToastKind::Error, "Couldn't save the image").detail(e),
        };
        crate::state::get().toasts.push(toast);
    });
}

const MAX_ZOOM: f64 = 8.0;
/// One press of a zoom button.
const ZOOM_STEP: f64 = 1.5;
/// Wheel events further apart than this start a new scroll.
const SCROLL_GAP_MS: f64 = 200.0;

/// How the picture is shown: its scale, and its centre's offset from where it sits unzoomed.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Zoom {
    scale: f64,
    x: f64,
    y: f64,
}

impl Zoom {
    const FIT: Self = Self {
        scale: 1.0,
        x: 0.0,
        y: 0.0,
    };

    /// Scaled to `scale`, keeping the point at `at` (from the unzoomed centre) under the pointer.
    fn to(self, scale: f64, at: (f64, f64)) -> Self {
        let scale = scale.clamp(1.0, MAX_ZOOM);
        if scale <= 1.01 {
            return Self::FIT;
        }
        let k = scale / self.scale;
        Self {
            scale,
            x: at.0 - (at.0 - self.x) * k,
            y: at.1 - (at.1 - self.y) * k,
        }
    }

    /// Moved by a drag or scroll; an unzoomed picture stays put.
    fn moved(self, dx: f64, dy: f64) -> Self {
        if self.scale <= 1.0 {
            return Self::FIT;
        }
        Self {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    /// Kept over the window: an edge can come a little way in (clear of the buttons), no further.
    fn within(self, picture: (f64, f64), window: (f64, f64)) -> Self {
        const SLACK: f64 = 64.0;
        let limit = |p: f64, w: f64| ((p * self.scale - w) / 2.0 + SLACK).max(0.0);
        let (lx, ly) = (limit(picture.0, window.0), limit(picture.1, window.1));
        Self {
            x: self.x.clamp(-lx, lx),
            y: self.y.clamp(-ly, ly),
            ..self
        }
    }
}

/// Whether a scroll starting with this event is a mouse wheel (zooms) and not a trackpad (pans):
/// a wheel starts with a whole notch straight up or down, a trackpad with a few pixels.
fn is_mouse_wheel(delta_mode: u32, dx: f64, dy: f64) -> bool {
    delta_mode != 0 || (dx == 0.0 && dy.abs() >= 50.0)
}

/// The scale factor for one wheel event. A trackpad pinch comes as small ctrl+wheel steps.
fn wheel_factor(delta_mode: u32, dy: f64, pinch: bool) -> f64 {
    let px = if delta_mode == 0 { dy } else { dy * 33.0 };
    let rate = if pinch && px.abs() < 50.0 {
        0.01
    } else {
        0.002
    };
    (-px * rate).clamp(-0.5, 0.5).exp()
}

/// A touch or mouse gesture under way: the view and the pointer when it started.
#[derive(Clone, Copy)]
struct Gesture {
    from: Zoom,
    /// Finger distance for a pinch, 0 for a drag.
    d0: f64,
    /// The pointer, or the middle of a pinch, in the window.
    at: (f64, f64),
}

/// Start a pinch (two fingers) or a drag (one) from the current view.
fn begin(from: Zoom, pts: &[(f64, f64)]) -> Option<Gesture> {
    match pts {
        [a, b, ..] => Some(Gesture {
            from,
            d0: dist(*a, *b),
            at: mid(*a, *b),
        }),
        [a] => Some(Gesture {
            from,
            d0: 0.0,
            at: *a,
        }),
        [] => None,
    }
}

fn mid(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
}

/// A number off a WebKit `GestureEvent`, which web-sys has no type for.
fn gesture_num(ev: &web_sys::Event, key: &str) -> Option<f64> {
    js_sys::Reflect::get(ev, &key.into()).ok()?.as_f64()
}

fn touches(ev: &web_sys::TouchEvent) -> Vec<(f64, f64)> {
    let list = ev.touches();
    (0..list.length())
        .filter_map(|i| list.get(i))
        .map(|t| (f64::from(t.client_x()), f64::from(t.client_y())))
        .collect()
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    ((a.0 - b.0).powi(2) + (a.1 - b.1).powi(2)).sqrt().max(1.0)
}

/// Mount once per window.
#[component]
pub fn Lightbox() -> impl IntoView {
    let shown = state();
    let menu = RwSignal::new(None::<Target>);
    // Kept while the menu fades out.
    let last = RwSignal::new(None::<Target>);
    let saving = RwSignal::new(false);
    let menus = window_event_listener(leptos::ev::contextmenu, move |ev| {
        if let Some(t) = menu_target(&ev) {
            ev.prevent_default();
            last.set(Some(t.clone()));
            menu.set(Some(t));
        }
    });
    let items = vec![
        MenuItem::new("Copy image", move || {
            if let Some(t) = last.get_untracked() {
                copy(t.image.src);
            }
        })
        .icon(Ico::Copy),
        MenuItem::new("Save image", move || {
            if let Some(t) = last.get_untracked() {
                save(t.image.src, t.image.alt, saving);
            }
        })
        .icon(Ico::Download),
    ];
    let handle = window_event_listener(leptos::ev::keydown, move |ev| {
        // The menu over it closes first, through the modal stack.
        if ev.key() == "Escape" && menu.get_untracked().is_none() && shown.get_untracked().is_some()
        {
            ev.stop_immediate_propagation();
            shown.set(None);
        }
    });
    on_cleanup(move || {
        handle.remove();
        menus.remove();
    });
    view! {
        <Menu
            open=Signal::derive(move || menu.with(Option::is_some))
            on_close=Callback::new(move |_| menu.set(None))
            items=items
            point=Signal::derive(move || last.get().map(|t| t.at))
        />
        <leptos::portal::Portal>
            {move || shown.get().map(|s| {
                let alt = s.alt.clone();
                let caption = (!alt.is_empty() && alt != "Image").then(|| view! {
                    <span class="lightbox-alt t-mono">{alt.clone()}</span>
                });
                let busy = RwSignal::new(false);
                let (save_src, save_alt) = (s.src.clone(), s.alt.clone());
                let copy_src = s.src.clone();
                let img = NodeRef::<leptos::html::Img>::new();
                let zoom = RwSignal::new(Zoom::FIT);
                let gesture = StoredValue::new(None::<Gesture>);
                // Set once a mouse drag moved, so the click that ends it doesn't close the picture.
                let dragged = StoredValue::new(false);
                let dragging = RwSignal::new(false);
                let transform = move || {
                    let z = zoom.get();
                    format!("translate({}px, {}px) scale({})", z.x, z.y, z.scale)
                };
                let at_fit = move || zoom.get().scale <= 1.0;
                let at_max = move || zoom.get().scale >= MAX_ZOOM;
                let show = move |z: Zoom| {
                    let Some(el) = img.get_untracked() else { return };
                    let w = window();
                    let side = |v: Result<wasm_bindgen::JsValue, _>| {
                        v.ok().and_then(|v| v.as_f64()).unwrap_or(0.0)
                    };
                    zoom.set(z.within(
                        (f64::from(el.offset_width()), f64::from(el.offset_height())),
                        (side(w.inner_width()), side(w.inner_height())),
                    ));
                };
                // A window point, from the picture's unzoomed centre. Measured from the layout: the
                // drawn position lags when two events land in one frame.
                let from_centre = move |at: (f64, f64)| {
                    let Some(el) = img.get_untracked() else {
                        return (0.0, 0.0);
                    };
                    let Some(panel) = el.offset_parent() else {
                        return (0.0, 0.0);
                    };
                    let r = panel.get_bounding_client_rect();
                    let centre = |start: i32, size: i32| f64::from(start) + f64::from(size) / 2.0;
                    (
                        at.0 - r.x() - centre(el.offset_left(), el.offset_width()),
                        at.1 - r.y() - centre(el.offset_top(), el.offset_height()),
                    )
                };
                let step = move |k: f64| {
                    let z = zoom.get_untracked();
                    show(z.to(z.scale * k, (0.0, 0.0)));
                };
                let follow = move |pts: &[(f64, f64)]| {
                    let Some(g) = gesture.get_value() else { return };
                    match pts {
                        [a, b, ..] if g.d0 > 0.0 => {
                            let at = mid(*a, *b);
                            let scale = g.from.scale * dist(*a, *b) / g.d0;
                            show(
                                g.from
                                    .to(scale, from_centre(g.at))
                                    .moved(at.0 - g.at.0, at.1 - g.at.1),
                            );
                        }
                        [a] if g.d0 == 0.0 => show(g.from.moved(a.0 - g.at.0, a.1 - g.at.1)),
                        _ => {}
                    }
                };
                let on_start = move |ev: web_sys::TouchEvent| {
                    gesture.set_value(begin(zoom.get_untracked(), &touches(&ev)));
                };
                let on_move = move |ev: web_sys::TouchEvent| {
                    let pts = touches(&ev);
                    if pts.len() > 1 || zoom.get_untracked().scale > 1.0 {
                        ev.prevent_default();
                    }
                    follow(&pts);
                };
                // Touches come as touch events above.
                let on_down = move |ev: web_sys::PointerEvent| {
                    dragged.set_value(false);
                    if ev.pointer_type() == "touch"
                        || ev.button() != 0
                        || zoom.get_untracked().scale <= 1.0
                    {
                        return;
                    }
                    if let Some(el) = img.get_untracked() {
                        let _ = el.set_pointer_capture(ev.pointer_id());
                    }
                    let at = (f64::from(ev.client_x()), f64::from(ev.client_y()));
                    gesture.set_value(begin(zoom.get_untracked(), &[at]));
                    dragging.set(true);
                };
                let on_drag = move |ev: web_sys::PointerEvent| {
                    if !dragging.get_untracked() {
                        return;
                    }
                    let at = (f64::from(ev.client_x()), f64::from(ev.client_y()));
                    if !dragged.get_value() {
                        if gesture.get_value().is_none_or(|g| dist(g.at, at) < 4.0) {
                            return;
                        }
                        dragged.set_value(true);
                    }
                    follow(&[at]);
                };
                let on_drop = move |_: web_sys::PointerEvent| {
                    if dragging.get_untracked() {
                        dragging.set(false);
                        gesture.set_value(None);
                    }
                };
                // The last wheel event's time, and whether that scroll zooms.
                let scroll = StoredValue::new((f64::MIN, false));
                let on_wheel = move |ev: web_sys::WheelEvent| {
                    ev.prevent_default();
                    let (mode, dx, dy) = (ev.delta_mode(), ev.delta_x(), ev.delta_y());
                    let (last, mut zooms) = scroll.get_value();
                    if ev.time_stamp() - last > SCROLL_GAP_MS {
                        zooms = is_mouse_wheel(mode, dx, dy);
                    }
                    scroll.set_value((ev.time_stamp(), zooms));
                    let z = zoom.get_untracked();
                    let pinch = ev.ctrl_key() || ev.meta_key();
                    if pinch || zooms {
                        let at = from_centre((f64::from(ev.client_x()), f64::from(ev.client_y())));
                        show(z.to(z.scale * wheel_factor(mode, dy, pinch), at));
                    } else {
                        show(z.moved(-dx, -dy));
                    }
                };
                // A trackpad pinch in WebKit (macOS), which sends no ctrl+wheel for it.
                let pinch_from = StoredValue::new(1.0);
                let on_pinch_start = move |ev: web_sys::Event| {
                    ev.prevent_default();
                    pinch_from.set_value(zoom.get_untracked().scale);
                };
                let on_pinch = move |ev: web_sys::Event| {
                    ev.prevent_default();
                    // Fingers on a touch screen send these too, beside their touch events.
                    if gesture.with_value(Option::is_some) {
                        return;
                    }
                    let num = |key| gesture_num(&ev, key);
                    if let (Some(k), Some(x), Some(y)) =
                        (num("scale"), num("clientX"), num("clientY"))
                    {
                        let z = zoom.get_untracked();
                        show(z.to(pinch_from.get_value() * k, from_centre((x, y))));
                    }
                };
                // Double-click or double-tap toggles between fit and 2.5x, where it was pressed.
                let on_dbl = move |ev: leptos::ev::MouseEvent| {
                    ev.stop_propagation();
                    let z = zoom.get_untracked();
                    let to = if z.scale > 1.0 { 1.0 } else { 2.5 };
                    show(z.to(to, from_centre((f64::from(ev.client_x()), f64::from(ev.client_y())))));
                };
                view! {
                    <div
                        class="lightbox m-fade-in"
                        role="dialog"
                        aria-label="Image"
                        on:wheel=on_wheel
                        on:gesturestart=on_pinch_start
                        on:gesturechange=on_pinch
                    >
                        <div class="scrim blur" on:click=move |_| shown.set(None)></div>
                        <div class="lightbox-panel m-rise" on:click=move |_| shown.set(None)>
                            <img
                                class="lightbox-img no-lightbox"
                                src=s.src
                                alt=s.alt
                                node_ref=img
                                draggable="false"
                                class:zoomed=move || !at_fit()
                                class:dragging=move || dragging.get()
                                style:transform=transform
                                on:click=move |ev| {
                                    if dragged.get_value() || on_image(&ev) {
                                        ev.stop_propagation()
                                    }
                                }
                                on:pointerdown=on_down
                                on:pointermove=on_drag
                                on:pointerup=on_drop
                                on:pointercancel=on_drop
                                on:dblclick=on_dbl
                                on:touchstart=on_start
                                on:touchmove=on_move
                                on:touchend=on_start
                                on:touchcancel=on_start
                            />
                            {caption}
                        </div>
                        <div class="lightbox-actions">
                            <button
                                class="lightbox-x"
                                aria-label="Zoom out"
                                title="Zoom out"
                                disabled=at_fit
                                on:click=move |_| step(1.0 / ZOOM_STEP)
                            >
                                <Icon ico=Ico::Minus size=18.0 />
                            </button>
                            <button
                                class="lightbox-x"
                                aria-label="Zoom in"
                                title="Zoom in"
                                disabled=at_max
                                on:click=move |_| step(ZOOM_STEP)
                            >
                                <Icon ico=Ico::Plus size=18.0 />
                            </button>
                            <button
                                class="lightbox-x"
                                aria-label="Copy image"
                                title="Copy"
                                on:click={
                                    let src = copy_src.clone();
                                    move |_| copy(src.clone())
                                }
                            >
                                <Icon ico=Ico::Copy size=18.0 />
                            </button>
                            <button
                                class="lightbox-x"
                                aria-label="Save image"
                                title="Save"
                                disabled=move || busy.get()
                                on:click=move |_| save(save_src.clone(), save_alt.clone(), busy)
                            >
                                <Icon ico=Ico::Download size=18.0 />
                            </button>
                            <button class="lightbox-x" aria-label="Close" on:click=move |_| shown.set(None)>
                                <Icon ico=Ico::X size=18.0 />
                            </button>
                        </div>
                    </div>
                }
            })}
        </leptos::portal::Portal>
    }
}

#[cfg(test)]
mod tests {
    use super::{is_mouse_wheel, on_picture, wheel_factor, Zoom};

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let from = Zoom {
            scale: 2.0,
            x: 30.0,
            y: -10.0,
        };
        let at = (120.0, 80.0);
        let to = from.to(4.0, at);
        let under = |z: Zoom| ((at.0 - z.x) / z.scale, (at.1 - z.y) / z.scale);
        assert_eq!(under(from), under(to));
        assert_eq!(to.to(0.5, at), Zoom::FIT);
        assert_eq!(from.to(99.0, at).scale, 8.0);
    }

    #[test]
    fn a_zoomed_picture_pans_no_further_than_its_edges() {
        let z = Zoom {
            scale: 2.0,
            x: 0.0,
            y: 0.0,
        };
        // 800x100 at 2x in a 1000x800 window: 300 over each side, and nothing over the top.
        let far = z
            .moved(5000.0, 5000.0)
            .within((800.0, 100.0), (1000.0, 800.0));
        assert_eq!((far.x, far.y), (364.0, 0.0));
        assert_eq!(Zoom::FIT.moved(50.0, 50.0), Zoom::FIT);
    }

    #[test]
    fn a_wheel_notch_zooms_and_a_trackpad_scroll_pans() {
        assert!(is_mouse_wheel(0, 0.0, -100.0) && is_mouse_wheel(1, 0.0, 3.0));
        assert!(!is_mouse_wheel(0, 0.0, 4.0) && !is_mouse_wheel(0, 12.0, 80.0));
        assert!(wheel_factor(0, -100.0, false) > 1.0 && wheel_factor(0, 5.0, true) < 1.0);
    }

    #[test]
    fn the_gap_beside_a_tall_picture_is_outside_it() {
        // 100x200 shown in a 400x200 box at (10, 20): the picture spans x 160..260.
        let hit = |x, y| on_picture((10.0, 20.0, 400.0, 200.0), (100.0, 200.0), (x, y));
        assert!(hit(210.0, 120.0) && hit(161.0, 21.0));
        assert!(!hit(100.0, 120.0) && !hit(300.0, 120.0));
        assert!(on_picture((0.0, 0.0, 9.0, 9.0), (0.0, 0.0), (1.0, 1.0)));
    }
}

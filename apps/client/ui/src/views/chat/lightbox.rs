//! One image at the largest size the window allows, on the dialog scrim (ui-next
//! `markdown/Lightbox.tsx`). Anywhere outside the picture, the close button and Esc close it; Save
//! downloads the image (Android: into the gallery). A right-click or long press on it, or on any
//! picture in the chat, opens a menu to copy or save it. Any `<img>` in the chat (sent attachments, markdown, tool
//! output) opens it on click.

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

/// Pinch-zoom and pan state for the shown image: scale and offset, plus the gesture's start.
#[derive(Clone, Copy, Default)]
struct Gesture {
    scale: f64,
    x: f64,
    y: f64,
    // At gesture start: finger distance (pinch) or finger position (pan), and the view then.
    d0: f64,
    px: f64,
    py: f64,
    s0: f64,
    x0: f64,
    y0: f64,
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

/// Start a pinch (two fingers) or a pan (one finger) from the current view.
fn begin(g: &mut Gesture, pts: &[(f64, f64)]) {
    g.s0 = g.scale;
    g.x0 = g.x;
    g.y0 = g.y;
    match pts {
        [a, b, ..] => {
            g.d0 = dist(*a, *b);
            g.px = (a.0 + b.0) / 2.0;
            g.py = (a.1 + b.1) / 2.0;
        }
        [a] => {
            g.d0 = 0.0;
            g.px = a.0;
            g.py = a.1;
        }
        [] => {}
    }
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
                let g = RwSignal::new(Gesture { scale: 1.0, ..Default::default() });
                let transform = move || {
                    let g = g.get();
                    format!("translate({}px, {}px) scale({})", g.x, g.y, g.scale)
                };
                let on_start = move |ev: web_sys::TouchEvent| {
                    let pts = touches(&ev);
                    g.update(|g| begin(g, &pts));
                };
                let on_move = move |ev: web_sys::TouchEvent| {
                    let pts = touches(&ev);
                    let cur = g.get_untracked();
                    match pts.as_slice() {
                        [a, b, ..] if cur.d0 > 0.0 => {
                            ev.prevent_default();
                            let mx = (a.0 + b.0) / 2.0;
                            let my = (a.1 + b.1) / 2.0;
                            let scale = (cur.s0 * dist(*a, *b) / cur.d0).clamp(1.0, 8.0);
                            g.update(|g| {
                                g.scale = scale;
                                g.x = g.x0 + mx - g.px;
                                g.y = g.y0 + my - g.py;
                            });
                        }
                        [a] if cur.scale > 1.0 => {
                            ev.prevent_default();
                            g.update(|g| {
                                g.x = g.x0 + a.0 - g.px;
                                g.y = g.y0 + a.1 - g.py;
                            });
                        }
                        _ => {}
                    }
                };
                let on_end = move |ev: web_sys::TouchEvent| {
                    let pts = touches(&ev);
                    g.update(|g| {
                        if g.scale <= 1.01 {
                            *g = Gesture { scale: 1.0, ..Default::default() };
                        }
                        begin(g, &pts);
                    });
                };
                // Double-tap (dblclick) toggles between fit and 2.5x.
                let on_dbl = move |ev: leptos::ev::MouseEvent| {
                    ev.stop_propagation();
                    g.update(|g| {
                        let s = if g.scale > 1.0 { 1.0 } else { 2.5 };
                        *g = Gesture { scale: s, ..Default::default() };
                    });
                };
                view! {
                    <div class="lightbox m-fade-in" role="dialog" aria-label="Image">
                        <div class="scrim blur" on:click=move |_| shown.set(None)></div>
                        <div class="lightbox-panel m-rise" on:click=move |_| shown.set(None)>
                            <img
                                class="lightbox-img no-lightbox"
                                src=s.src
                                alt=s.alt
                                style:transform=transform
                                on:click=|ev| if on_image(&ev) { ev.stop_propagation() }
                                on:dblclick=on_dbl
                                on:touchstart=on_start
                                on:touchmove=on_move
                                on:touchend=on_end
                                on:touchcancel=on_end
                            />
                            {caption}
                        </div>
                        <div class="lightbox-actions">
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
    use super::on_picture;

    #[test]
    fn the_gap_beside_a_tall_picture_is_outside_it() {
        // 100x200 shown in a 400x200 box at (10, 20): the picture spans x 160..260.
        let hit = |x, y| on_picture((10.0, 20.0, 400.0, 200.0), (100.0, 200.0), (x, y));
        assert!(hit(210.0, 120.0) && hit(161.0, 21.0));
        assert!(!hit(100.0, 120.0) && !hit(300.0, 120.0));
        assert!(on_picture((0.0, 0.0, 9.0, 9.0), (0.0, 0.0), (1.0, 1.0)));
    }
}

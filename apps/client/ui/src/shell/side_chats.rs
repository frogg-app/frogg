//! The side chats' floating windows (`state::side_chats`): dragged by the title bar, resized at
//! every edge, over whatever the app shows. On a phone each is a sheet over most of the screen.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::components::{Ico, Icon};
use crate::state::side_chats::{store, Rect};
use crate::state::Conn;

const SIDES: [&str; 8] = ["n", "e", "s", "w", "ne", "se", "sw", "nw"];

#[component]
pub fn SideChats() -> impl IntoView {
    let app = crate::state::get();
    let chats = store();
    chats.restore();
    // What a window shows is the active host's, as in the rest of the app.
    let keys = Memo::new(move |_| {
        let host = app.active_host();
        chats.windows.with(|w| {
            w.iter()
                .filter(|w| Some(&w.host) == host.as_ref())
                .map(|w| w.key.clone())
                .collect::<Vec<_>>()
        })
    });
    let online = Memo::new(move |_| {
        let host = app.active_host()?;
        (app.conn.active_link().conn == Conn::Online).then_some(host)
    });
    Effect::new(move |_| {
        if let Some(host) = online.get() {
            chats.refresh(&host);
        }
    });
    view! {
        <div class="side-chats">
            <For each=move || keys.get() key=String::clone children=|key| view! { <SideWindow key=key /> } />
        </div>
    }
}

#[component]
fn SideWindow(#[prop(name = "key")] window_key: String) -> impl IntoView {
    let app = crate::state::get();
    let chats = store();
    let key = StoredValue::new(window_key);
    let window = Memo::new(move |_| {
        chats
            .windows
            .with(|w| key.with_value(|k| w.iter().find(|w| w.key == *k).cloned()))
    });
    let view_size = move || (app.viewport.width.get(), app.viewport.height.get());
    let phone = move || app.viewport.phone();
    // The drag under way: the sides it moves (none: the whole window), where it began and the
    // window's place then.
    let drag = StoredValue::new(None::<(&'static str, f64, f64, Rect)>);
    let live = RwSignal::new(None::<Rect>);
    let rect = Memo::new(move |_| {
        let saved = window.with(|w| w.as_ref().map(|w| w.rect));
        live.get().or(saved).map(|r| r.within(view_size()))
    });
    let down = move |sides: &'static str, ev: web_sys::PointerEvent| {
        let (Some(r), false) = (rect.get_untracked(), phone()) else {
            return;
        };
        if ev.button() != 0 {
            return;
        }
        ev.prevent_default();
        let el = ev.current_target();
        if let Some(el) = el.and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
            let _ = el.set_pointer_capture(ev.pointer_id());
        }
        drag.set_value(Some((
            sides,
            f64::from(ev.client_x()),
            f64::from(ev.client_y()),
            r,
        )));
    };
    let moved = move |ev: web_sys::PointerEvent| {
        let Some((sides, x, y, from)) = drag.get_value() else {
            return;
        };
        let (dx, dy) = (f64::from(ev.client_x()) - x, f64::from(ev.client_y()) - y);
        live.set(Some(match sides {
            "" => from.moved(dx, dy),
            _ => from.resized(sides, dx, dy),
        }));
    };
    let up = move |_: web_sys::PointerEvent| {
        drag.set_value(None);
        if let (Some(_), Some(r)) = (live.get_untracked(), rect.get_untracked()) {
            chats.place(&key.get_value(), r);
        }
        live.set(None);
    };
    let style = move || {
        let z = window.with(|w| w.as_ref().map_or(0, |w| w.z));
        match rect.get().filter(|_| !phone()) {
            Some(r) => format!(
                "left:{}px;top:{}px;width:{}px;height:{}px;z-index:{z}",
                r.x, r.y, r.w, r.h
            ),
            None => format!("z-index:{z}"),
        }
    };
    let title = Memo::new(move |_| window.with(|w| w.as_ref().map(|w| w.title.clone())));
    let agent = Memo::new(move |_| window.with(|w| w.as_ref().and_then(|w| w.agent.clone())));
    // Mounted once its agent is known: after a reload that is when the host answered.
    let ready = Memo::new(move |_| agent.get().filter(|id| chats.session(id).is_some()));
    view! {
        <section
            class="side-chat"
            class:phone=phone
            class:dragging=move || live.with(Option::is_some)
            style=style
            aria-label=move || format!("Side chat of {}", title.get().unwrap_or_default())
            on:pointerdown=move |_| chats.raise(&key.get_value())
        >
            <header
                class="side-chat-head"
                on:pointerdown=move |ev| down("", ev)
                on:pointermove=moved
                on:pointerup=up
                on:pointercancel=up
            >
                <Icon ico=Ico::Split size=13.0 />
                <span class="side-chat-title">"Side chat"</span>
                <span class="side-chat-of" title=move || title.get()>{move || title.get()}</span>
                <button
                    class="icon-btn"
                    aria-label="Close and delete this side chat"
                    title="Close and delete"
                    on:pointerdown=|ev| ev.stop_propagation()
                    on:click=move |_| chats.close(&key.get_value())
                >
                    <Icon ico=Ico::X size=14.0 />
                </button>
            </header>
            {move || match ready.get() {
                Some(id) => view! { <crate::views::chat::Chat agent_id=id side=true /> }.into_any(),
                None => view! {
                    <div class="side-chat-wait t-label" aria-busy="true">
                        <span class="m-shimmer-text">
                            {move || if agent.with(Option::is_some) { "loading the chat" } else { "forking the conversation" }}
                        </span>
                    </div>
                }
                .into_any(),
            }}
            {SIDES.map(|sides| view! {
                <div
                    class=format!("side-chat-edge {sides}")
                    aria-hidden="true"
                    on:pointerdown=move |ev| down(sides, ev)
                    on:pointermove=moved
                    on:pointerup=up
                    on:pointercancel=up
                ></div>
            })}
        </section>
    }
}

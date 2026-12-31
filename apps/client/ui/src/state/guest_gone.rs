//! When the sandbox behind this page stops answering: the page says so, stops dialing it, and
//! carries on by itself once the address answers again.
//!
//! A dropped socket alone says little, so the page asks its own address. While a sandbox is
//! stopped, Cloudflare answers there with an error, or nothing does.

use std::cell::Cell;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::{guest, Conn};

/// A blink of the network is not worth asking about.
const GRACE_MS: u64 = 4_000;
/// How often the address is asked, and for how long nobody has to press anything.
const ASK_MS: u64 = 15_000;
const ASK_FOR_MS: f64 = 10.0 * 60_000.0;
const ANSWER_MS: i32 = 8_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gone {
    /// Asked now and then.
    Watching,
    /// Not asked any more, until someone looks at the page again.
    Resting,
}

thread_local! {
    static GONE: RwSignal<Option<Gone>> = {
        // A root of its own, kept forever: without it the signal is gone at once.
        let owner = super::app_root();
        let gone = owner.with(|| RwSignal::new(None));
        std::mem::forget(owner);
        gone
    };
    /// Counts what is asked, so an older round ends when a new one starts.
    static ROUND: Cell<u32> = const { Cell::new(0) };
}

/// Reactive; None while the sandbox answers or nobody knows yet.
pub fn gone() -> Option<Gone> {
    GONE.with(|g| *g).get()
}

/// Whether this address can lead to another sandbox's life: a quick link never comes back.
pub fn quick_link(host: &str) -> bool {
    host.split(':')
        .next()
        .is_some_and(|h| h.ends_with(".trycloudflare.com"))
}

fn next(since: f64, now: f64) -> Gone {
    if now - since < ASK_FOR_MS {
        Gone::Watching
    } else {
        Gone::Resting
    }
}

/// Whether the daemon in the sandbox answers at the page's own address.
async fn answers() -> bool {
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;
    let Some(window) = web_sys::window() else {
        return false;
    };
    let asked = async {
        let options = web_sys::RequestInit::new();
        options.set_method("GET");
        let path = format!("/api/health?at={}", js_sys::Date::now());
        let sent = window.fetch_with_str_and_init(&path, &options);
        let reply = JsFuture::from(sent).await.ok()?;
        let reply = reply.dyn_into::<web_sys::Response>().ok()?;
        Some(reply.ok())
    };
    let late = crate::plugins::sandbox::sleep(ANSWER_MS);
    futures::pin_mut!(asked, late);
    match futures::future::select(asked, late).await {
        futures::future::Either::Left((said, _)) => said == Some(true),
        futures::future::Either::Right(_) => false,
    }
}

fn round() -> u32 {
    ROUND.with(|r| {
        r.set(r.get() + 1);
        r.get()
    })
}

fn current(mine: u32) -> bool {
    ROUND.with(|r| r.get() == mine)
}

/// Asks until the sandbox answers, or for as long as it is worth it.
fn ask(since: f64) {
    let mine = round();
    let shown = GONE.with(|g| *g);
    let conn = super::get().conn;
    spawn_local(async move {
        loop {
            let there = answers().await;
            if !current(mine) {
                return;
            }
            if there {
                // Dialing starts again only after it was stopped here.
                if shown.get_untracked().is_some() {
                    shown.set(None);
                    conn.resume_all(false);
                }
                // The socket has its own tries. Should they fail, the address is asked again.
                crate::plugins::sandbox::sleep(ASK_MS as i32).await;
                if !current(mine) || conn.active_link_untracked().conn == Conn::Online {
                    return;
                }
                continue;
            }
            let now = next(since, js_sys::Date::now());
            if shown.get_untracked().is_none() {
                conn.suspend_all();
            }
            shown.set(Some(now));
            if now == Gone::Resting {
                return;
            }
            crate::plugins::sandbox::sleep(ASK_MS as i32).await;
            if !current(mine) {
                return;
            }
        }
    });
}

/// Asks now, and goes on for a while again.
pub fn look_again() {
    if GONE.with(|g| g.get_untracked()).is_some() {
        ask(js_sys::Date::now());
    }
}

/// Watches the active link. Called by the sandbox's shell.
pub fn watch() {
    let app = super::get();
    let lost = Memo::new(move |_| {
        guest::on() && app.conn.active_link().conn != Conn::Online && gone().is_none()
    });
    let epoch = StoredValue::new(0u32);
    Effect::new(move |_| {
        epoch.update_value(|e| *e += 1);
        if !lost.get() {
            return;
        }
        let mine = epoch.get_value();
        set_timeout(
            move || {
                if epoch.try_get_value() == Some(mine) {
                    ask(js_sys::Date::now());
                }
            },
            Duration::from_millis(GRACE_MS),
        );
    });
    // Someone is back at the page, or the network is.
    let visible = window_event_listener(leptos::ev::visibilitychange, |_| look_again());
    let focus = window_event_listener(leptos::ev::focus, |_| look_again());
    let online = window_event_listener(leptos::ev::online, |_| look_again());
    on_cleanup(move || {
        visible.remove();
        focus.remove();
        online.remove();
        round();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_a_while_and_then_rests() {
        assert_eq!(next(0.0, 0.0), Gone::Watching);
        assert_eq!(next(0.0, ASK_FOR_MS - 1.0), Gone::Watching);
        assert_eq!(next(0.0, ASK_FOR_MS), Gone::Resting);
    }

    #[test]
    fn a_quick_link_is_told_from_an_address_that_stays() {
        assert!(quick_link("calm-river.trycloudflare.com"));
        assert!(!quick_link("shop.example.com:443"));
        assert!(!quick_link("trycloudflare.com.example.com"));
    }
}

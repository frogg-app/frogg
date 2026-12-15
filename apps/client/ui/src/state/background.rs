//! Background grace on Android and iOS: leaving the app keeps host connections up for
//! [`GRACE_MS`], so a quick app switch doesn't drop them. Past that every host is disconnected;
//! coming back dials them again at once.
//!
//! On Android the shell's `KeepAlivePlugin` runs a foreground service while the app is away and a
//! connection is worth keeping, so the OS doesn't freeze the process (and the sockets with it).
//! iOS has no such help and suspends the app within seconds, so there the return path does the
//! work: it pings links that still read as online and redials any that don't answer.
//!
//! With agent notifications on (`notifyEnabled`, state/notify.rs) Android keeps connections up
//! for as long as the app is away instead: the service runs while any host is connected and the
//! grace never runs out, so alerts keep arriving. iOS can't, so there the grace still applies.

use std::cell::{Cell, RefCell};
use std::time::Duration;

use leptos::prelude::*;

use super::connection::{Conn, Connections};
use super::prefs::Prefs;
use crate::native::{self, Platform};

/// How long connections outlive the app going to the background.
pub const GRACE_MS: f64 = 15.0 * 60_000.0;
/// Away at least this long: ping "online" links before trusting them.
pub const PROBE_AFTER_MS: f64 = 5_000.0;
/// A probe ping that takes longer than this redials the host.
pub const PROBE_TIMEOUT_MS: u64 = 3_000;

/// What coming back to the foreground should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// A blink: the connections are as they were.
    Nothing,
    /// Away long enough that a socket may have died quietly: check the live ones.
    Probe,
    /// Past the grace period: everything was (or should have been) disconnected.
    Reconnect,
}

/// The grace bookkeeping, apart from timers and the DOM so it can be tested.
#[derive(Debug, Default)]
pub struct Grace {
    hidden_at: Option<f64>,
    suspended: bool,
    /// Connections are held for as long as the app is away (Android with notifications on).
    pub persistent: bool,
}

impl Grace {
    /// The app went to the background at `now` (ms).
    pub fn hide(&mut self, now: f64) {
        if self.hidden_at.is_none() {
            self.hidden_at = Some(now);
        }
    }

    /// Time left before the hosts should be disconnected, while in the background.
    pub fn remaining(&self, now: f64) -> Option<f64> {
        match self.hidden_at {
            Some(_) if self.persistent => None,
            Some(at) if !self.suspended => Some((at + GRACE_MS - now).max(0.0)),
            _ => None,
        }
    }

    /// The grace timer fired: true when the hosts should be disconnected now (once).
    pub fn expire(&mut self, now: f64) -> bool {
        if self.remaining(now) == Some(0.0) {
            self.suspended = true;
            return true;
        }
        false
    }

    /// The app came back at `now`.
    pub fn show(&mut self, now: f64) -> Resume {
        let Some(at) = self.hidden_at.take() else {
            return Resume::Nothing;
        };
        let suspended = std::mem::take(&mut self.suspended);
        let away = now - at;
        if suspended || (away >= GRACE_MS && !self.persistent) {
            Resume::Reconnect
        } else if away >= PROBE_AFTER_MS {
            Resume::Probe
        } else {
            Resume::Nothing
        }
    }
}

/// How many links are connected right now.
pub fn online_count<'a>(conns: impl IntoIterator<Item = &'a Conn>) -> u32 {
    conns.into_iter().filter(|c| **c == Conn::Online).count() as u32
}

/// Whether any link is worth keeping alive in the background.
pub fn worth_keeping<'a>(conns: impl IntoIterator<Item = &'a Conn>) -> bool {
    conns.into_iter().any(|c| *c != Conn::Offline)
}

thread_local! {
    static GRACE: RefCell<Grace> = RefCell::new(Grace::default());
    static TIMER: Cell<Option<TimeoutHandle>> = const { Cell::new(None) };
}

fn now() -> f64 {
    js_sys::Date::now()
}

fn clear_timer() {
    if let Some(t) = TIMER.with(Cell::take) {
        t.clear();
    }
}

/// Fires when the grace runs out; a throttled or early timer just checks again.
fn arm_timer(conn: Connections) {
    clear_timer();
    let Some(left) = GRACE.with(|g| g.borrow().remaining(now())) else {
        return;
    };
    let fire = move || {
        TIMER.with(|t| t.set(None));
        if GRACE.with(|g| g.borrow_mut().expire(now())) {
            conn.suspend_all();
        } else {
            arm_timer(conn);
        }
    };
    let delay = Duration::from_millis(left.ceil() as u64 + 50);
    if let Ok(h) = set_timeout_with_handle(fire, delay) {
        TIMER.with(|t| t.set(Some(h)));
    }
}

fn on_visibility(conn: Connections, hidden: bool) {
    if hidden {
        GRACE.with(|g| g.borrow_mut().hide(now()));
        arm_timer(conn);
        return;
    }
    clear_timer();
    match GRACE.with(|g| g.borrow_mut().show(now())) {
        Resume::Nothing => {}
        Resume::Probe => conn.resume_all(true),
        // The timer may never have run (a frozen page): drop whatever still reads as live first.
        Resume::Reconnect => {
            conn.suspend_all();
            conn.resume_all(false);
        }
    }
}

/// Wires the grace up on Android and iOS; elsewhere the app never disconnects for being hidden.
pub fn install(conn: Connections, prefs: Prefs) {
    let platform = native::platform();
    if !matches!(platform, Platform::Android | Platform::Ios) {
        return;
    }
    if platform == Platform::Android {
        // Tell the shell whether leaving should start the keep-alive service, and whether
        // notifications want it running for as long as hosts are connected.
        let last = Cell::new(None::<(bool, bool, u32)>);
        Effect::new(move |_| {
            let (want, hosts) = conn.links.with(|l| {
                (
                    worth_keeping(l.values().map(|x| &x.conn)),
                    online_count(l.values().map(|x| &x.conn)),
                )
            });
            let persistent = prefs.flag("notifyEnabled");
            GRACE.with(|g| g.borrow_mut().persistent = persistent);
            if persistent {
                clear_timer();
            }
            let next = (want, persistent, hosts);
            if last.replace(Some(next)) != Some(next) {
                leptos::task::spawn_local(async move {
                    if let Err(e) = native::background_keepalive(want, persistent, hosts).await {
                        leptos::logging::warn!("background keep-alive: {e}");
                    }
                });
            }
        });
    }
    listen(conn);
}

#[cfg(target_arch = "wasm32")]
fn listen(conn: Connections) {
    use wasm_bindgen::prelude::*;
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    let target = doc.clone();
    let cb = Closure::<dyn Fn()>::new(move || on_visibility(conn, target.hidden()));
    let _ = doc.add_event_listener_with_callback("visibilitychange", cb.as_ref().unchecked_ref());
    cb.forget();
}

#[cfg(not(target_arch = "wasm32"))]
fn listen(conn: Connections) {
    let _ = (conn, on_visibility);
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: f64 = 1_000_000.0;

    #[test]
    fn a_blink_changes_nothing() {
        let mut g = Grace::default();
        g.hide(T0);
        assert_eq!(g.show(T0 + 1_000.0), Resume::Nothing);
    }

    #[test]
    fn showing_without_hiding_is_a_no_op() {
        assert_eq!(Grace::default().show(T0), Resume::Nothing);
    }

    #[test]
    fn a_short_absence_probes_live_links() {
        let mut g = Grace::default();
        g.hide(T0);
        assert_eq!(g.show(T0 + PROBE_AFTER_MS), Resume::Probe);
        assert_eq!(
            g.show(T0 + GRACE_MS),
            Resume::Nothing,
            "state resets on show"
        );
    }

    #[test]
    fn grace_holds_until_fifteen_minutes() {
        let mut g = Grace::default();
        g.hide(T0);
        assert_eq!(g.remaining(T0 + 60_000.0), Some(GRACE_MS - 60_000.0));
        assert!(
            !g.expire(T0 + GRACE_MS - 1.0),
            "an early timer doesn't disconnect"
        );
        assert!(g.expire(T0 + GRACE_MS));
        assert!(!g.expire(T0 + GRACE_MS + 1.0), "disconnects once");
        assert_eq!(g.remaining(T0 + GRACE_MS + 1.0), None);
        assert_eq!(g.show(T0 + GRACE_MS + 10.0), Resume::Reconnect);
    }

    #[test]
    fn a_missed_timer_still_reconnects_on_return() {
        // The OS froze the page, so the grace timer never ran.
        let mut g = Grace::default();
        g.hide(T0);
        assert_eq!(g.show(T0 + GRACE_MS + 5_000.0), Resume::Reconnect);
    }

    #[test]
    fn hiding_twice_keeps_the_first_time() {
        let mut g = Grace::default();
        g.hide(T0);
        g.hide(T0 + 600_000.0);
        assert!(g.expire(T0 + GRACE_MS));
    }

    #[test]
    fn persistent_grace_never_runs_out() {
        let mut g = Grace {
            persistent: true,
            ..Grace::default()
        };
        g.hide(T0);
        assert_eq!(g.remaining(T0 + GRACE_MS * 4.0), None);
        assert!(!g.expire(T0 + GRACE_MS * 4.0));
        assert_eq!(g.show(T0 + GRACE_MS * 4.0), Resume::Probe);
    }

    #[test]
    fn counts_online_links() {
        assert_eq!(
            online_count(&[Conn::Online, Conn::Connecting, Conn::Online]),
            2
        );
    }

    #[test]
    fn keep_alive_only_while_a_link_is_up_or_coming_up() {
        assert!(!worth_keeping(&[]));
        assert!(!worth_keeping(&[Conn::Offline, Conn::Offline]));
        assert!(worth_keeping(&[Conn::Offline, Conn::Online]));
        assert!(worth_keeping(&[Conn::Connecting]));
    }
}

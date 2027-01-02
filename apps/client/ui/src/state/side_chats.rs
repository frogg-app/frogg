//! Side chats: throwaway forks of a session, each in a floating window over the app
//! (`shell::side_chats`). Their agents are in no session list; the daemon tells only the clients
//! that show one. Closing a window deletes its chat on the host.
//!
//! Open windows are remembered on the device, so a reload or an update of the app keeps them.

use std::cell::Cell;
use std::collections::HashMap;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{storage, Session};
use crate::views::chat::composer::Att;

/// The session a side chat was opened from (the daemon's `side_chat::LABEL`).
const LABEL: &str = "frogg.side-chat-of";
const KEY: &str = "frogg.next.side-chats";

const WIDTH: f64 = 420.0;
const HEIGHT: f64 = 540.0;
pub const MIN_WIDTH: f64 = 300.0;
pub const MIN_HEIGHT: f64 = 260.0;
/// Room left to the window's edges, and the title bar's height.
const EDGE: f64 = 16.0;
const TOP: f64 = 48.0;
/// How far each new window is from the one before it.
const STEP: f64 = 28.0;
/// What stays in view of a window dragged over the edge.
const KEEP: f64 = 80.0;
const HEAD: f64 = 40.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    /// The place of the `n`th window: at the right, each a step down and left of the last.
    pub fn first(n: usize, view: (f64, f64)) -> Self {
        let step = (n % 6) as f64 * STEP;
        let (w, h) = (WIDTH, HEIGHT.min(view.1 - TOP - 2.0 * EDGE));
        Rect {
            x: view.0 - w - EDGE - step,
            y: TOP + EDGE + step,
            w,
            h,
        }
        .within(view)
    }

    /// Kept to a usable size, with its title bar in reach.
    pub fn within(self, view: (f64, f64)) -> Self {
        let w = self.w.min(view.0).max(MIN_WIDTH);
        let h = self.h.min(view.1).max(MIN_HEIGHT);
        Rect {
            x: self.x.min(view.0 - KEEP).max(KEEP - w),
            y: self.y.min(view.1 - HEAD).max(0.0),
            w,
            h,
        }
    }

    pub fn moved(self, dx: f64, dy: f64) -> Self {
        Rect {
            x: self.x + dx,
            y: self.y + dy,
            ..self
        }
    }

    /// Resized by dragging the sides in `sides` (`n`, `e`, `s`, `w`); the others stay put.
    pub fn resized(self, sides: &str, dx: f64, dy: f64) -> Self {
        let mut r = self;
        if sides.contains('e') {
            r.w = (self.w + dx).max(MIN_WIDTH);
        }
        if sides.contains('s') {
            r.h = (self.h + dy).max(MIN_HEIGHT);
        }
        if sides.contains('w') {
            r.w = (self.w - dx).max(MIN_WIDTH);
            r.x = self.x + self.w - r.w;
        }
        if sides.contains('n') {
            r.h = (self.h - dy).max(MIN_HEIGHT);
            r.y = self.y + self.h - r.h;
        }
        r
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Window {
    pub key: String,
    pub host: String,
    /// The side chat's agent; None while the daemon makes it.
    pub agent: Option<String>,
    /// The session it was opened from, and what that was called.
    pub parent: String,
    pub title: String,
    pub rect: Rect,
    /// Its place in the pile, the highest in front.
    pub z: u32,
}

#[derive(Clone, Copy)]
pub struct SideChats {
    pub windows: RwSignal<Vec<Window>>,
    /// The side chats' agents, by id.
    sessions: RwSignal<HashMap<String, Session>>,
}

thread_local! {
    static STORE: Cell<Option<SideChats>> = const { Cell::new(None) };
}

pub fn store() -> SideChats {
    if let Some(s) = STORE.with(Cell::get) {
        return s;
    }
    let owner = super::app_root();
    let s = owner.with(|| SideChats {
        windows: RwSignal::new(Vec::new()),
        sessions: RwSignal::new(HashMap::new()),
    });
    std::mem::forget(owner);
    STORE.with(|c| c.set(Some(s)));
    s
}

fn saved() -> Vec<Window> {
    storage::get_json(KEY).unwrap_or_default()
}

/// Changes one window in storage and leaves the rest: another window of the app has its own.
fn save(key: &str, window: Option<&Window>) {
    let mut all = saved();
    let at = all.iter().position(|w| w.key == key);
    match (at, window.filter(|w| w.agent.is_some())) {
        (Some(i), Some(w)) => all[i] = w.clone(),
        (Some(i), None) => {
            all.remove(i);
        }
        (None, Some(w)) => all.push(w.clone()),
        (None, None) => return,
    }
    storage::set_json(KEY, &all);
}

fn view() -> (f64, f64) {
    let v = super::get().viewport;
    (v.width.get_untracked(), v.height.get_untracked())
}

/// Whether an agent snapshot is a side chat's.
pub fn is_side_chat(agent: &Value) -> bool {
    agent
        .get("labels")
        .and_then(|l| l.get(LABEL))
        .is_some_and(Value::is_string)
}

impl SideChats {
    pub fn session(&self, id: &str) -> Option<Session> {
        self.sessions.with(|s| s.get(id).cloned())
    }

    pub fn session_untracked(&self, id: &str) -> Option<Session> {
        self.sessions.with_untracked(|s| s.get(id).cloned())
    }

    /// Brings back the windows this device had open. Once, at start.
    pub fn restore(&self) {
        let windows = saved();
        if !windows.is_empty() {
            self.windows.set(windows);
        }
    }

    /// Fetches the agents of a host's windows, after it connected: what changed meanwhile was
    /// not pushed. The window of a chat that is gone closes.
    pub fn refresh(&self, host: &str) {
        let this = *self;
        let Some(c) = super::get().conn.client_of(host) else {
            return;
        };
        let windows = self.windows.get_untracked();
        for w in windows.into_iter().filter(|w| w.host == host) {
            let Some(id) = w.agent else { continue };
            let c = c.clone();
            spawn_local(async move {
                let Ok(p) = c.fetch_agent(&id).await else {
                    return;
                };
                match Session::from_entry(&p.agent, p.project.as_ref()) {
                    Some(s) => this.put(s),
                    None => this.gone(&id),
                }
            });
        }
    }

    pub fn put(&self, s: Session) {
        self.sessions.update(|m| {
            m.insert(s.agent.id.clone(), s);
        });
    }

    /// The daemon deleted an agent: a side chat's window closes.
    pub fn gone(&self, id: &str) {
        let key = self.windows.with_untracked(|w| {
            let w = w.iter().find(|w| w.agent.as_deref() == Some(id));
            w.map(|w| w.key.clone())
        });
        if let Some(key) = key {
            self.drop_window(&key);
        }
        if self.sessions.with_untracked(|s| s.contains_key(id)) {
            self.sessions.update(|s| {
                s.remove(id);
            });
        }
    }

    fn drop_window(&self, key: &str) {
        self.windows.update(|w| w.retain(|w| w.key != key));
        save(key, None);
    }

    /// Opens a window on a fork of `parent`, and asks it `first` when there is something to ask.
    pub fn open(&self, parent: &Session, first: Option<(String, Vec<Att>)>) {
        let this = *self;
        let app = super::get();
        let Some(host) = app.hosts.active_id.get_untracked() else {
            return;
        };
        let Some(client) = app.conn.client() else {
            return crate::views::chat::toast_err(
                "Side chat not opened",
                "Not connected to a host",
            );
        };
        let key = crate::state::timeline::sent::new_message_id();
        let (n, z) = self.windows.with_untracked(|w| {
            let top = w.iter().map(|w| w.z).max().unwrap_or(0);
            (w.iter().filter(|w| w.host == host).count(), top + 1)
        });
        let of = parent.agent.id.clone();
        self.windows.update(|w| {
            w.push(Window {
                key: key.clone(),
                host,
                agent: None,
                parent: of.clone(),
                title: parent.agent.title_or_untitled(),
                rect: Rect::first(n, view()),
                z,
            })
        });
        spawn_local(async move {
            let reply = client.open_side_chat(&of).await.map_err(|e| e.to_string());
            let session = reply.and_then(|p| {
                Session::from_entry(&p.agent, p.project.as_ref())
                    .ok_or_else(|| p.error.unwrap_or_else(|| "The host sent no chat".into()))
            });
            let session = match session {
                Ok(s) => s,
                Err(e) => {
                    this.drop_window(&key);
                    return crate::views::chat::toast_err("Side chat not opened", e);
                }
            };
            let id = session.agent.id.clone();
            let open = this
                .windows
                .with_untracked(|w| w.iter().any(|w| w.key == key));
            if !open {
                // Closed while the host made it.
                let _ = client.delete_agent(&id).await;
                return;
            }
            this.put(session);
            this.change(&key, |w| w.agent = Some(id.clone()));
            if let Some((text, atts)) = first {
                let sent =
                    crate::views::chat::composer::send_on(&client, &id, &text, &atts, &[]).await;
                if let Err(e) = sent {
                    crate::views::chat::toast_err("Message not sent", e);
                }
            }
        });
    }

    /// Closes a window and deletes its chat.
    pub fn close(&self, key: &str) {
        let window = self
            .windows
            .with_untracked(|w| w.iter().find(|w| w.key == key).cloned());
        let Some(w) = window else { return };
        let Some(id) = w.agent else {
            return self.drop_window(key);
        };
        let Some(c) = super::get().conn.client_of(&w.host) else {
            return crate::views::chat::toast_err("Side chat not deleted", "The host is offline");
        };
        self.windows.update(|l| l.retain(|w| w.key != key));
        let this = *self;
        spawn_local(async move {
            match c.delete_agent(&id).await {
                Ok(()) => {
                    save(&w.key, None);
                    this.gone(&id);
                }
                // It is still there: so is its window.
                Err(e) => {
                    let w = Window {
                        agent: Some(id),
                        ..w
                    };
                    this.windows.update(|l| l.push(w));
                    crate::views::chat::toast_err("Side chat not deleted", e);
                }
            }
        });
    }

    fn change(&self, key: &str, f: impl FnOnce(&mut Window)) {
        let mut changed = None;
        self.windows.update(|l| {
            if let Some(w) = l.iter_mut().find(|w| w.key == key) {
                f(w);
                changed = Some(w.clone());
            }
        });
        if let Some(w) = changed {
            save(key, Some(&w));
        }
    }

    pub fn place(&self, key: &str, rect: Rect) {
        self.change(key, |w| w.rect = rect);
    }

    /// Brings a window to the front.
    pub fn raise(&self, key: &str) {
        let top = self
            .windows
            .with_untracked(|w| w.iter().max_by_key(|w| w.z).map(|w| (w.key.clone(), w.z)));
        if let Some((_, z)) = top.filter(|(front, _)| front != key) {
            self.change(key, |w| w.z = z + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: (f64, f64) = (1200.0, 800.0);

    #[test]
    fn new_windows_open_at_the_right_beside_each_other() {
        let (a, b) = (Rect::first(0, VIEW), Rect::first(1, VIEW));
        assert_eq!((a.x + a.w, a.y), (VIEW.0 - EDGE, TOP + EDGE));
        assert_eq!((a.x - b.x, b.y - a.y), (STEP, STEP));
        assert!(a.y + a.h <= VIEW.1);
        let small = Rect::first(0, (500.0, 420.0));
        assert!(small.y + small.h <= 420.0);
    }

    #[test]
    fn a_window_stays_in_reach() {
        let r = Rect::first(0, VIEW);
        let far = r.moved(5000.0, 5000.0).within(VIEW);
        assert_eq!((far.x, far.y), (VIEW.0 - KEEP, VIEW.1 - HEAD));
        let gone = r.moved(-5000.0, -5000.0).within(VIEW);
        assert_eq!((gone.x + gone.w, gone.y), (KEEP, 0.0));
    }

    #[test]
    fn resizing_keeps_the_other_side_in_place() {
        let r = Rect {
            x: 100.0,
            y: 100.0,
            w: 400.0,
            h: 400.0,
        };
        let nw = r.resized("nw", 1000.0, 1000.0);
        assert_eq!((nw.w, nw.h), (MIN_WIDTH, MIN_HEIGHT));
        assert_eq!((nw.x + nw.w, nw.y + nw.h), (500.0, 500.0));
        let se = r.resized("se", 50.0, -20.0);
        assert_eq!((se.x, se.y, se.w, se.h), (100.0, 100.0, 450.0, 380.0));
    }
}

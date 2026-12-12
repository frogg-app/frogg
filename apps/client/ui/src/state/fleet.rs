//! "All hosts" mode (Settings › You › Session list): the projects and sessions lists merge every
//! connected host, each row tagged by its host, and the host switcher hides. Off by default.
//!
//! The active host's projects stay in `projects::get()`; this store holds the other online
//! hosts' project lists, refreshed while the mode is on.

use std::cell::Cell;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::projects::{list_projects_on, Project};
use super::Conn;

pub const PREF: &str = "allHosts";
const REFRESH_MS: u64 = 15_000;

/// Whether "All hosts" is on (reactive).
pub fn on() -> bool {
    super::get().prefs.flag(PREF)
}

/// Other online hosts' projects: host id -> its projects (chats project left out).
pub type Others = RwSignal<Vec<(String, Vec<Project>)>>;

thread_local! {
    static OTHERS: Cell<Option<Others>> = const { Cell::new(None) };
}

/// The other hosts' projects, built (and kept fresh) on first use.
pub fn projects() -> Others {
    if let Some(o) = OTHERS.with(Cell::get) {
        return o;
    }
    let owner = super::app_root();
    let o = owner.with(build);
    std::mem::forget(owner);
    OTHERS.with(|c| c.set(Some(o)));
    o
}

fn build() -> Others {
    let others: Others = RwSignal::new(Vec::new());
    let app = super::get();
    // Reload when the mode, the active host or the set of online hosts changes.
    Effect::new(move |_| {
        let _ = on();
        app.hosts.active_id.track();
        let _: Vec<bool> = app
            .hosts
            .hosts
            .get()
            .iter()
            .map(|h| app.conn.link(&h.id).conn == Conn::Online)
            .collect();
        refresh(others);
    });
    // Lives for the app: the handle is never cleared.
    let _ = set_interval_with_handle(move || refresh(others), Duration::from_millis(REFRESH_MS));
    others
}

fn refresh(others: Others) {
    let app = super::get();
    if !app
        .prefs
        .all
        .with_untracked(|m| m.get(PREF).and_then(|v| v.as_bool()).unwrap_or(false))
    {
        others.set(Vec::new());
        return;
    }
    let active = app.hosts.active_id.get_untracked();
    let hosts: Vec<String> = app
        .hosts
        .hosts
        .get_untracked()
        .into_iter()
        .map(|h| h.id)
        .filter(|id| Some(id) != active.as_ref())
        .filter(|id| app.conn.link(id).conn == Conn::Online)
        .collect();
    others.update(|o| o.retain(|(h, _)| hosts.contains(h)));
    for host in hosts {
        let Some(c) = app.conn.client_of(&host) else {
            continue;
        };
        spawn_local(async move {
            let Ok(list) = list_projects_on(&c).await else {
                return;
            };
            let list: Vec<Project> = list.into_iter().filter(|p| p.chats != Some(true)).collect();
            others.update(|o| match o.iter_mut().find(|(h, _)| *h == host) {
                Some((_, l)) => *l = list,
                None => o.push((host, list)),
            });
        });
    }
}

/// Makes `host` active when it is another, so the active-host stores and RPCs act on it.
pub fn target(host: Option<&str>) {
    if let Some(h) = host {
        let app = super::get();
        if app.hosts.active_id.get_untracked().as_deref() != Some(h) {
            app.conn.activate(h);
        }
    }
}

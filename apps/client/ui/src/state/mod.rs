//! Reactive stores the whole app reads. `init()` builds them once in the root component; after
//! that `state::get()` (or `use_context::<AppState>()`) hands out the same `Copy` handle.

pub mod accounts;
pub mod agents;
pub mod archive;
pub mod background;
pub mod backup;
pub mod branches;
pub mod branches_mock;
pub mod checkout;
pub mod ci;
pub mod ci_float;
pub mod config;
pub mod connection;
pub mod devserver;
pub mod dictation;
pub mod disk;
pub mod disk_clean;
pub mod disk_job;
pub mod disk_mock;
pub mod explain;
pub mod files;
pub mod fleet;
pub mod forgotten;
pub mod gist;
pub mod guest;
pub mod guest_gone;
pub mod hosts;
pub mod hostview;
pub mod html_page;
pub mod kbd;
pub mod keymap;
pub mod look;
pub mod media;
pub mod merge_offer;
pub mod modes;
pub mod nav_history;
pub mod notify;
pub mod onboarding;
pub mod pairing;
pub mod plugin_contrib;
pub mod plugin_sessions;
pub mod prefs;
pub mod preview;
pub mod processes;
pub mod profile;
pub mod projects;
pub mod provider_install;
pub mod scm;
pub mod sessions;
pub mod shell_words;
pub mod side_chats;
pub mod signin;
pub mod storage;
pub mod tasks;
pub mod terminals;
pub mod timeline;
pub mod ui;
pub mod usage;
pub mod usage_meter;

use std::cell::Cell;

use leptos::prelude::*;

use crate::shell::toast::Toasts;
use crate::theme::layout::Viewport;
use crate::theme::ThemeStore;

pub use agents::{
    background_work, bucket_of, turn_bucket, waiting_on, Agent, Agents, Bucket, Session,
};
pub use connection::{Conn, Connections, Link};
pub use hosts::{Host, Hosts};
pub use prefs::Prefs;
pub use ui::{Tool, Ui};

#[derive(Clone, Copy)]
pub struct AppState {
    pub theme: ThemeStore,
    pub viewport: Viewport,
    pub prefs: Prefs,
    pub ui: Ui,
    pub hosts: Hosts,
    pub agents: Agents,
    pub conn: Connections,
    pub toasts: Toasts,
}

thread_local! {
    static APP: Cell<Option<AppState>> = const { Cell::new(None) };
}

impl AppState {
    /// The active host id (reactive).
    pub fn active_host(&self) -> Option<String> {
        self.hosts.active_id.get()
    }

    /// The active host's sessions, newest first (reactive).
    pub fn sessions(&self) -> Vec<Session> {
        self.agents.list(self.active_host().as_deref())
    }

    /// The open session on the active host (reactive).
    pub fn selected_session(&self) -> Option<Session> {
        let host = self.active_host()?;
        let id = self.ui.selected.get()?;
        self.agents.get(&host, &id)
    }
}

/// Builds every store and provides it as context. Call once, inside the root component.
pub fn init() -> AppState {
    let ui = Ui::init();
    let hosts = Hosts::init();
    let agents = Agents::init();
    let app = AppState {
        theme: ThemeStore::init(),
        viewport: Viewport::init(),
        prefs: Prefs::init(),
        ui,
        hosts,
        agents,
        conn: Connections::init(hosts, agents, ui),
        toasts: Toasts::init(),
    };
    APP.with(|a| a.set(Some(app)));
    provide_context(app);
    // Flows stream stores (settings, hosts tool, onboarding, sign-in); they read `get()`.
    config::init();
    hostview::init();
    onboarding::init();
    signin::init();
    look::init();
    crate::views::panels::plugins::init_plugin_themes();
    // Client plugins installed on this device (#184) start with the app, not with a theme preview.
    if !preview::on() {
        crate::plugins::runtime::load();
        crate::plugins::dev::init();
    }
    app
}

/// The app's stores. Panics before `init()`.
pub fn get() -> AppState {
    APP.with(|a| a.get()).expect("state::init() runs first")
}

/// A root owner for state that lives as long as the app (callers `forget` it). Unlike
/// `Owner::new_root`, it leaves the current owner as it was: `new_root` makes itself current, so a
/// store first read mid-render would otherwise move the rest of that component (its contexts and
/// children) onto the detached root, and `use_context` below it finds nothing.
pub fn app_root() -> leptos::prelude::Owner {
    use leptos::prelude::Owner;
    let prev = Owner::current();
    let root = Owner::new_root(None);
    // With no owner before (startup), leaving the root current is harmless.
    if let Some(p) = prev {
        p.set();
    }
    root
}

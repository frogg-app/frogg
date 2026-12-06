//! Frogg Development plugin (MOCK): a live dev server per session branch. The plugin toggle,
//! per-session servers and the "started by the agent" marker are client-side stand-ins until the
//! daemon plugin exists; nothing is actually launched yet.
//!
//! A dev stack launched by `npm run dev:live:rs` passes the launching session's title as
//! `?devTitle=`; the client keeps it per origin, titles the tab `Frogg [title]`, and shows that
//! session's server as running, started by the agent, at this page's own address.

use std::collections::HashMap;

use leptos::prelude::*;
use serde::{Deserialize, Serialize};

const ENABLED_KEY: &str = "frogg-dev:plugin-enabled";
const SERVERS_KEY: &str = "frogg-dev:servers";
const TITLE_KEY: &str = "frogg-dev:title";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DevServer {
    /// booting | running
    pub status: String,
    pub url: String,
    pub by_agent: bool,
    pub since: f64,
}

#[derive(Clone, Copy)]
pub struct DevServers {
    pub enabled: RwSignal<bool>,
    servers: RwSignal<HashMap<String, DevServer>>,
    /// The session title this page's dev stack was launched from, when it is one.
    pub dev_title: RwSignal<Option<String>>,
}

thread_local! {
    static STORE: std::cell::Cell<Option<DevServers>> = const { std::cell::Cell::new(None) };
}

pub fn get() -> DevServers {
    if let Some(s) = STORE.with(|s| s.get()) {
        return s;
    }
    let owner = Owner::new_root(None);
    let s = owner.with(|| DevServers {
        enabled: RwSignal::new(super::storage::get_json(ENABLED_KEY).unwrap_or(true)),
        servers: RwSignal::new(super::storage::get_json(SERVERS_KEY).unwrap_or_default()),
        dev_title: RwSignal::new(take_dev_title()),
    });
    std::mem::forget(owner);
    STORE.with(|c| c.set(Some(s)));
    s
}

/// `?devTitle=` from the launcher, kept per origin (each dev stack has its own port) and
/// removed from the address bar.
fn take_dev_title() -> Option<String> {
    let w = web_sys::window()?;
    let url = web_sys::Url::new(&w.location().href().ok()?).ok()?;
    if let Some(t) = url
        .search_params()
        .get("devTitle")
        .filter(|t| !t.is_empty())
    {
        super::storage::set_json(TITLE_KEY, &t);
        url.search_params().delete("devTitle");
        if let Ok(h) = w.history() {
            let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url.href()));
        }
    }
    super::storage::get_json(TITLE_KEY)
}

impl DevServers {
    pub fn set_enabled(self, on: bool) {
        super::storage::set_json(ENABLED_KEY, &on);
        self.enabled.set(on);
    }

    /// The server for a session: one started here, else this page itself when the session
    /// is the one that launched this dev stack.
    pub fn for_session(self, agent_id: &str, title: &str) -> Option<DevServer> {
        if let Some(s) = self.servers.with(|m| m.get(agent_id).cloned()) {
            return Some(s);
        }
        let own = self.dev_title.with(|t| t.as_deref() == Some(title));
        own.then(|| DevServer {
            status: "running".into(),
            url: web_sys::window()
                .and_then(|w| w.location().origin().ok())
                .unwrap_or_default(),
            by_agent: true,
            since: 0.0,
        })
    }

    fn save(self) {
        self.servers
            .with_untracked(|m| super::storage::set_json(SERVERS_KEY, m));
    }

    /// MOCK: boots for a moment, then reports a LAN address.
    pub fn start(self, agent_id: String) {
        let host = web_sys::window()
            .and_then(|w| w.location().hostname().ok())
            .unwrap_or_else(|| "localhost".into());
        let port = 38_000 + (js_sys::Math::random() * 900.0) as u32;
        self.servers.update(|m| {
            m.insert(
                agent_id.clone(),
                DevServer {
                    status: "booting".into(),
                    url: format!("http://{host}:{port}"),
                    by_agent: false,
                    since: js_sys::Date::now(),
                },
            );
        });
        self.save();
        set_timeout(
            move || {
                self.servers.update(|m| {
                    if let Some(s) = m.get_mut(&agent_id) {
                        s.status = "running".into();
                    }
                });
                self.save();
            },
            std::time::Duration::from_millis(2500),
        );
    }

    pub fn stop(self, agent_id: &str) {
        self.servers.update(|m| {
            m.remove(agent_id);
        });
        self.save();
    }
}

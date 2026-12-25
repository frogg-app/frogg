//! The client half of a plugin the active host has linked from a folder
//! (docs/plans/plugin-pages.md, B). The host sends the code, unsigned, so it runs only after the
//! user accepts it on this device, and only while that host is the active one. The code is kept in
//! memory; what is stored is what was accepted, per host and plugin, and the settings it saved.
//!
//! While the host links an id, this device's signed copy of that hybrid plugin is set aside, so
//! two copies never run at once. A signed plugin that lives on this device alone (`client` scope)
//! is never replaced: the linked one doesn't run then.
//!
//! What was accepted is shared by every window of the app, and so is a change to it. A stable
//! build, or one whose brand forbids developer mode, has none of this ([`allowed`]).

use std::cell::Cell;

use frogg_client_core::protocol::release_version::is_stable_version;
use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use super::index::check_manifest;
use super::runtime::{self, store, Record};
use super::verify::sha256_hex;
use super::Error;
use crate::state::storage;

const STORAGE_KEY: &str = "frogg.dev-plugin-halves.v1";
const FEATURE: &str = "pluginDevClient";
/// The host's limit (`plugins/service/dev.rs`), checked here too.
const MAX_SOURCE: usize = 4 * 1024 * 1024;

/// Whether this app may run linked plugins: the host's own rule (`dev_mode_active` in
/// `plugins/service.rs`), applied to this build, since a host the user pairs may not keep to it.
pub fn allowed() -> bool {
    allows(
        env!("CARGO_PKG_VERSION"),
        env!("FROGG_UI_PLUGIN_DEVELOPER_MODE"),
    )
}

fn allows(version: &str, developer_mode: &str) -> bool {
    !is_stable_version(version) && developer_mode == "allowed"
}

/// A saved host and the daemon that answered there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HostKey {
    pub host: String,
    pub server: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Waits for the user; `more` when an earlier version was accepted with fewer capabilities.
    Ask { more: bool },
    /// Accepted. Whether it runs is in the store's `status`.
    Ready,
    /// A signed client plugin on this device has the same id.
    Taken,
    /// The host refused, or sent something that can't run.
    Refused(String),
}

/// What the active host sent for one linked plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct Half {
    pub host: HostKey,
    pub state: State,
    pub record: Option<Record>,
}

impl Half {
    /// Whether it stands in for this device's signed copy.
    pub fn shadows(&self) -> bool {
        self.state != State::Taken
    }
}

/// One acceptance on this device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Accepted {
    #[serde(flatten)]
    host: HostKey,
    plugin: String,
    capabilities: Vec<String>,
    #[serde(default)]
    settings: Map<String, Value>,
}

impl Accepted {
    fn is(&self, host: &HostKey, plugin: &str) -> bool {
        self.host == *host && self.plugin == plugin
    }
}

// Read from storage every time: another window may have changed it.
fn all_accepted() -> Vec<Accepted> {
    storage::get_json(STORAGE_KEY).unwrap_or_default()
}

fn accepted(host: &HostKey, plugin: &str) -> Option<Accepted> {
    all_accepted().into_iter().find(|a| a.is(host, plugin))
}

fn save_accepted(list: &[Accepted]) -> Result<(), Error> {
    let text = serde_json::to_string(list).map_err(|e| Error::new("internal", e.to_string()))?;
    web_sys::window()
        .and_then(|w| w.local_storage().ok().flatten())
        .and_then(|s| s.set_item(STORAGE_KEY, &text).ok())
        .ok_or_else(|| {
            Error::new(
                "internal",
                "This device's plugin storage is full or blocked",
            )
        })
}

fn retain_accepted(keep: impl Fn(&Accepted) -> bool) {
    let mut list = all_accepted();
    let had = list.len();
    list.retain(keep);
    if list.len() != had {
        let _ = save_accepted(&list);
    }
}

fn capabilities(manifest: &Value) -> Vec<String> {
    crate::views::panels::plugins::strings(&manifest["capabilities"])
}

/// What to do with a linked plugin that wants `wants`.
fn decide(wants: &[String], accepted: Option<&[String]>, signed: Option<&Record>) -> State {
    if signed.is_some_and(|r| r.scope() != "hybrid") {
        return State::Taken;
    }
    match accepted {
        Some(a) if wants.iter().all(|c| a.contains(c)) => State::Ready,
        a => State::Ask { more: a.is_some() },
    }
}

/// The record a host's answer to `plugins.dev.get_client` for `id` runs under.
fn offered(id: &str, host: &HostKey, client: &Value) -> Result<Record, Error> {
    let bad = |why: &str| Err(Error::new("manifest_mismatch", format!("{id}: {why}")));
    let manifest = &client["manifest"];
    check_manifest(manifest)?;
    if manifest["id"] != id || manifest["scope"] != "hybrid" {
        return bad("the host sent another plugin");
    }
    let source = client["source"].as_str().unwrap_or_default();
    if source.is_empty() || source.len() > MAX_SOURCE {
        return bad("the client entry is empty or too large");
    }
    if client["sha256"] != sha256_hex(source.as_bytes()).as_str() {
        return bad("the client entry does not match its hash");
    }
    Ok(Record {
        id: id.to_owned(),
        version: manifest["version"].as_str().unwrap_or_default().to_owned(),
        source: "dev".into(),
        repo_url: None,
        enabled: true,
        granted_capabilities: capabilities(manifest),
        manifest: manifest.clone(),
        entry_source: source.to_owned(),
        settings: Map::new(),
        installed_at: String::new(),
        dev: Some(host.clone()),
    })
}

// ---- the active host ----------------------------------------------------------------------

fn active() -> Option<(DaemonClient, HostKey)> {
    let app = crate::state::get();
    let host = app.hosts.active_id.get_untracked()?;
    let client = app.conn.client_of(&host).filter(|c| c.is_connected())?;
    let server = client.server_info()?.server_id;
    Some((client, HostKey { host, server }))
}

/// The connection to `host`, while it is the active one: a linked half never reaches another.
pub fn client_for(host: &HostKey) -> Option<DaemonClient> {
    active().filter(|(_, key)| key == host).map(|(c, _)| c)
}

pub fn host_name(host: &HostKey) -> String {
    crate::state::get()
        .hosts
        .find_untracked(&host.host)
        .map_or_else(|| host.server.clone(), |h| h.name)
}

// ---- keeping up with it -------------------------------------------------------------------

thread_local! {
    /// Bumped per sync, so answers to an older one are dropped.
    static SYNC: Cell<u64> = const { Cell::new(0) };
}

fn put(id: &str, half: Half) {
    let old = store().with_untracked(|s| s.dev.get(id).cloned());
    if old.as_ref() == Some(&half) {
        return;
    }
    if old.as_ref().is_some_and(|old| only_settings(old, &half)) {
        // Saved in another window. A restart would have the two restart each other for good when
        // the plugin saves something as it starts.
        store().update(|s| {
            s.dev.insert(id.to_owned(), half);
        });
        return;
    }
    let was = old.is_some_and(|h| h.shadows());
    let now = half.shadows();
    let run = half
        .record
        .clone()
        .filter(|_| half.state == State::Ready)
        .or_else(|| (was && !now).then(|| signed(id)).flatten());
    if was || now {
        runtime::halt(id);
    }
    store().update(|s| {
        s.dev.insert(id.to_owned(), half);
    });
    if let Some(r) = run {
        spawn_local(runtime::start(r));
    }
}

/// Whether `a` and `b` are the same code in the same state, with other settings.
fn only_settings(a: &Half, b: &Half) -> bool {
    let (Some(ra), Some(rb)) = (&a.record, &b.record) else {
        return false;
    };
    let ra = Record {
        settings: rb.settings.clone(),
        ..ra.clone()
    };
    a.host == b.host && a.state == b.state && ra == *rb
}

fn signed(id: &str) -> Option<Record> {
    store().with_untracked(|s| s.signed(id).cloned())
}

/// Stops and forgets the linked halves `gone` picks; signed copies they stood in for run again.
fn drop_halves(gone: impl Fn(&str, &Half) -> bool) {
    let ids: Vec<(String, bool)> = store().with_untracked(|s| {
        s.dev
            .iter()
            .filter(|(id, h)| gone(id, h))
            .map(|(id, h)| (id.clone(), h.shadows()))
            .collect()
    });
    for (id, shadowed) in ids {
        if shadowed {
            runtime::halt(&id);
        }
        store().update(|s| {
            s.dev.remove(&id);
        });
        if let Some(r) = signed(&id).filter(|_| shadowed) {
            spawn_local(runtime::start(r));
        }
    }
}

/// `record` as this device's stored acceptance and signed copy have it now.
fn settled(
    host: &HostKey,
    mut record: Record,
    was: Option<Accepted>,
    signed: Option<&Record>,
) -> Half {
    let state = decide(
        &record.granted_capabilities,
        was.as_ref().map(|a| a.capabilities.as_slice()),
        signed,
    );
    record.settings = was.map(|a| a.settings).unwrap_or_default();
    Half {
        host: host.clone(),
        state,
        record: Some(record),
    }
}

fn settle(host: &HostKey, id: &str, record: Record) {
    let half = settled(host, record, accepted(host, id), signed(id).as_ref());
    put(id, half);
}

/// Matches what runs here with what the active host links now. A host that is offline keeps its
/// halves until it is back, another host is active, or it says otherwise.
pub fn sync() {
    if !allowed() {
        return;
    }
    let turn = SYNC.with(|s| {
        s.set(s.get() + 1);
        s.get()
    });
    let active_id = crate::state::get().hosts.active_id.get_untracked();
    drop_halves(|_, h| Some(&h.host.host) != active_id.as_ref());
    let Some((client, key)) = active() else {
        return;
    };
    let offers = client.has_feature("plugins") && client.has_feature(FEATURE);
    drop_halves(|_, h| !offers || h.host != key);
    if !offers {
        return;
    }
    spawn_local(async move {
        let current =
            || SYNC.with(Cell::get) == turn && active().is_some_and(|(_, now)| now == key);
        let Ok(list) = crate::views::panels::plugins::val(client.plugins_list().await) else {
            return;
        };
        if !current() {
            return;
        }
        let linked: Vec<String> = list["plugins"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["source"] == "dev" && p["scope"] == "hybrid")
            .filter_map(|p| p["id"].as_str().map(str::to_owned))
            .collect();
        drop_halves(|id, _| !linked.iter().any(|l| l == id));
        let unlisted = all_accepted()
            .into_iter()
            .filter(|a| a.host == key && !linked.contains(&a.plugin))
            .map(|a| a.plugin);
        for id in linked.iter().cloned().chain(unlisted) {
            let answer = client.plugins_dev_get_client(&id).await;
            if !current() {
                return;
            }
            let answer = match answer {
                Ok(v) => offered(&id, &key, &v["client"]).map_err(|e| e.message),
                // Unlinked, which a missing row alone doesn't prove: the host may be starting.
                Err(frogg_client_core::Error::Rpc { code: Some(c), .. })
                    if c == "not_found" && !linked.contains(&id) =>
                {
                    retain_accepted(|a| !a.is(&key, &id));
                    continue;
                }
                Err(e @ frogg_client_core::Error::Rpc { .. }) => Err(e.to_string()),
                // The connection, not the plugin: what runs stays, and the next connection asks again.
                Err(_) => continue,
            };
            match answer {
                Ok(record) => settle(&key, &id, record),
                Err(_) if !linked.contains(&id) => {}
                Err(why) => put(
                    &id,
                    Half {
                        host: key.clone(),
                        state: State::Refused(why),
                        record: None,
                    },
                ),
            }
        }
    });
}

/// Runs what `host` sends for `id` from now on, as long as it wants no more than `capabilities`,
/// the list the user was shown.
pub fn accept(host: &HostKey, id: &str, capabilities: &[String]) -> Result<(), Error> {
    if !allowed() {
        return Err(Error::new(
            "forbidden",
            "This build can't run linked plugins",
        ));
    }
    let mut list = all_accepted();
    let settings = list
        .iter()
        .position(|a| a.is(host, id))
        .map(|i| list.remove(i).settings)
        .unwrap_or_default();
    list.push(Accepted {
        host: host.clone(),
        plugin: id.to_owned(),
        capabilities: capabilities.to_vec(),
        settings,
    });
    save_accepted(&list)?;
    resettle(host, id);
    Ok(())
}

/// Takes the acceptance back: stops it, drops its settings, and asks again.
pub fn revoke(host: &HostKey, id: &str) {
    retain_accepted(|a| !a.is(host, id));
    resettle(host, id);
}

fn resettle(host: &HostKey, id: &str) {
    let record = store().with_untracked(|s| {
        s.dev
            .get(id)
            .filter(|h| h.host == *host)
            .and_then(|h| h.record.clone())
    });
    if let Some(r) = record {
        settle(host, id, r);
    }
}

/// Applies what another window accepted, took back or saved.
fn follow_storage() {
    let halves: Vec<(String, HostKey)> = store().with_untracked(|s| {
        s.dev
            .iter()
            .map(|(id, h)| (id.clone(), h.host.clone()))
            .collect()
    });
    for (id, host) in halves {
        resettle(&host, &id);
    }
}

/// `storage` events only reach the windows that didn't make the change.
fn watch_storage() {
    let on_change =
        Closure::<dyn FnMut(web_sys::StorageEvent)>::new(move |e: web_sys::StorageEvent| {
            // No key: all of it was cleared.
            if e.key().is_none_or(|k| k == STORAGE_KEY) {
                follow_storage();
            }
        });
    if let Some(w) = web_sys::window() {
        let _ = w.add_event_listener_with_callback("storage", on_change.as_ref().unchecked_ref());
    }
    on_change.forget();
}

pub fn save_settings(host: &HostKey, id: &str, settings: Map<String, Value>) -> Result<(), Error> {
    let mut list = all_accepted();
    let Some(a) = list.iter_mut().find(|a| a.is(host, id)) else {
        return Err(Error::new("not_active", "Plugin stopped"));
    };
    a.settings = settings.clone();
    save_accepted(&list)?;
    store().update(|s| {
        if let Some(r) = s.dev.get_mut(id).and_then(|h| h.record.as_mut()) {
            r.settings = settings;
        }
    });
    Ok(())
}

/// Follows the active host for as long as the app runs. Call once, after `runtime::load`.
pub fn init() {
    if !allowed() {
        return;
    }
    watch_storage();
    let app = crate::state::get();
    Effect::new(move |prev: Option<Option<(DaemonClient, u64)>>| {
        // Tracks the active host and its connection.
        app.conn.active_link();
        let client = app.conn.client();
        let old = prev.flatten();
        let sub = match (old, client) {
            (Some((c, sub)), Some(now)) if c.same_as(&now) => Some((c, sub)),
            (old, now) => {
                if let Some((c, sub)) = old {
                    c.unsubscribe(sub);
                }
                now.map(|c| {
                    let sub = c.subscribe(|e| {
                        let frogg_client_core::Event::Session(f) = e else {
                            return;
                        };
                        if f.kind != "plugins.changed" {
                            return;
                        }
                        // A badge or a setting changes neither the links nor the code.
                        let reason = &f.json()["payload"]["reason"];
                        if reason != "contributions" && reason != "settings" {
                            sync();
                        }
                    });
                    (c, sub)
                })
            }
        };
        sync();
        sub
    });
    // A forgotten host takes what was accepted for it along.
    Effect::new(move |_| {
        let hosts: Vec<String> = app
            .hosts
            .hosts
            .with(|h| h.iter().map(|h| h.id.clone()).collect());
        retain_accepted(|a| hosts.contains(&a.host.host));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn key(host: &str) -> HostKey {
        HostKey {
            host: host.into(),
            server: format!("srv-{host}"),
        }
    }

    fn client(source: &str) -> Value {
        json!({
            "manifest": {"id": "acme.a", "name": "A", "version": "1.0.0", "apiVersion": 2,
                "scope": "hybrid", "capabilities": ["rpc", "ui.view"],
                "entry": {"daemon": "d.js", "client": "c.js"}},
            "source": source, "sha256": sha256_hex(source.as_bytes()),
        })
    }

    fn caps(list: &[&str]) -> Vec<String> {
        list.iter().map(|c| c.to_string()).collect()
    }

    #[test]
    fn asks_until_accepted_and_again_for_more() {
        let wants = caps(&["rpc", "ui.view"]);
        let ask = |more| State::Ask { more };
        assert_eq!(decide(&wants, None, None), ask(false));
        assert_eq!(decide(&wants, Some(&wants), None), State::Ready);
        let wide = caps(&["ui.view", "network", "rpc"]);
        assert_eq!(decide(&wants, Some(&wide), None), State::Ready, "fewer");
        assert_eq!(decide(&wide, Some(&wants), None), ask(true));
        assert_eq!(decide(&[], None, None), ask(false), "none still asks");
    }

    #[test]
    fn stable_builds_and_brands_that_forbid_it_have_no_linked_plugins() {
        assert!(allows("1.8.0-next.33", "allowed"));
        assert!(!allows("1.8.0", "allowed"));
        assert!(!allows("1.8.0-acme.2", "allowed"), "a rebuild of a stable");
        assert!(!allows("1.8.0-next.33", "forbidden"));
    }

    /// What a window does when another one accepts, takes back or saves.
    #[test]
    fn follows_the_stored_acceptance() {
        let record = offered("acme.a", &key("a"), &client("x")).unwrap();
        let stored = |caps_: &[&str], n: i32| Accepted {
            host: key("a"),
            plugin: "acme.a".into(),
            capabilities: caps(caps_),
            settings: json!({ "n": n }).as_object().unwrap().clone(),
        };
        let with = |was: Option<Accepted>| settled(&key("a"), record.clone(), was, None);
        let all = ["rpc", "ui.view"];
        let runs = with(Some(stored(&all, 1)));
        assert_eq!(runs.state, State::Ready);

        let revoked = with(None);
        assert_eq!(revoked.state, State::Ask { more: false });
        assert!(!only_settings(&runs, &revoked), "it must stop");
        assert!(!only_settings(&revoked, &runs), "it must start");

        let saved = with(Some(stored(&all, 2)));
        assert!(only_settings(&runs, &saved), "it must not restart");
        assert_eq!(saved.record.unwrap().settings["n"], 2);
        let mut changed = runs.clone();
        changed.record.as_mut().unwrap().entry_source = "y".into();
        assert!(!only_settings(&runs, &changed));
    }

    #[test]
    fn a_signed_client_plugin_keeps_its_id() {
        let mut signed = offered("acme.a", &key("a"), &client("x")).unwrap();
        signed.dev = None;
        let wants = caps(&["rpc"]);
        assert_eq!(decide(&wants, Some(&wants), Some(&signed)), State::Ready);
        signed.manifest["scope"] = json!("client");
        assert_eq!(decide(&wants, Some(&wants), Some(&signed)), State::Taken);
    }

    #[test]
    fn checks_what_the_host_sent() {
        let ok = offered("acme.a", &key("a"), &client("code")).unwrap();
        assert_eq!(ok.dev, Some(key("a")));
        assert_eq!(ok.granted_capabilities, caps(&["rpc", "ui.view"]));
        assert!(offered("acme.b", &key("a"), &client("code")).is_err());
        assert!(offered("acme.a", &key("a"), &client("")).is_err());
        assert!(offered("acme.a", &key("a"), &client(&" ".repeat(MAX_SOURCE + 1))).is_err());
        assert!(offered("acme.a", &key("a"), &Value::Null).is_err());
        let edit = |at: &str, v: Value| {
            let mut c = client("code");
            *c.pointer_mut(at).unwrap() = v;
            offered("acme.a", &key("a"), &c)
        };
        assert!(edit("/sha256", json!("00")).is_err());
        assert!(edit("/manifest/scope", json!("client")).is_err());
        assert!(edit("/manifest/capabilities", json!(["root"])).is_err());
    }

    #[test]
    fn acceptance_is_per_host_and_plugin() {
        let a = Accepted {
            host: key("a"),
            plugin: "acme.a".into(),
            capabilities: caps(&["rpc"]),
            settings: Map::new(),
        };
        assert!(a.is(&key("a"), "acme.a"));
        assert!(!a.is(&key("b"), "acme.a"));
        assert!(!a.is(&key("a"), "acme.b"));
        let moved = HostKey {
            server: "srv-other".into(),
            ..key("a")
        };
        assert!(!a.is(&moved, "acme.a"), "another daemon at that address");
        let text = serde_json::to_string(&[a.clone()]).unwrap();
        assert_eq!(serde_json::from_str::<Vec<Accepted>>(&text).unwrap(), [a]);
    }

    /// The linked half and the signed copy never answer for each other.
    #[test]
    fn the_store_gives_one_record_per_id() {
        let dev = offered("acme.a", &key("a"), &client("dev")).unwrap();
        let mut copy = dev.clone();
        copy.dev = None;
        copy.entry_source = "signed".into();
        let mut s = runtime::Store {
            records: vec![copy],
            ..Default::default()
        };
        let source = |s: &runtime::Store| s.record("acme.a").map(|r| r.entry_source.clone());
        assert_eq!(source(&s).as_deref(), Some("signed"));
        let mut with = |state: State| {
            s.dev.insert(
                "acme.a".into(),
                Half {
                    host: key("a"),
                    state,
                    record: Some(dev.clone()),
                },
            );
            source(&s)
        };
        assert_eq!(with(State::Ready).as_deref(), Some("dev"));
        assert_eq!(with(State::Ask { more: false }), None);
        assert_eq!(with(State::Refused("x".into())), None);
        assert_eq!(with(State::Taken).as_deref(), Some("signed"));
    }
}

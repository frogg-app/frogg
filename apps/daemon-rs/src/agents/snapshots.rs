//! What each provider offers in a project folder, kept until something asks for it again
//! (Node `ProviderSnapshotManager`).
//!
//! A read answers at once, with `loading` for a provider that is still being asked. Every
//! provider that settles is told to all clients, so one that hangs holds up nobody else.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::watch;

use super::provider::Provider;
use super::{encode_snapshot, now, provider_refresh_timeout, providers, user_home};
use super::{EventKind, Hub};

/// A failure is tried again by the next read after this long; there may be no one who knows
/// to ask for a refresh.
const RETRY_ERROR_AFTER: Duration = Duration::from_secs(60);

/// By folder ("" when a client named none), then provider.
#[derive(Default)]
pub(super) struct Snapshots(Mutex<BTreeMap<String, HashMap<String, Cached>>>);

struct Cached {
    /// The provider that was asked: a new one in the registry makes this entry stale.
    provider: Arc<dyn Provider>,
    /// What the entry says beyond its configuration: status, models, modes, error. While a
    /// load runs, the models and modes from before it.
    found: Value,
    settled: Instant,
    load: Option<Load>,
}

/// One running load. Its channel closes when it has ended, whether or not it still counted.
#[derive(Clone)]
struct Load {
    token: Arc<()>,
    ended: watch::Receiver<()>,
}

impl Cached {
    fn usable(&self, provider: &Arc<dyn Provider>) -> bool {
        Arc::ptr_eq(&self.provider, provider)
            && (self.load.is_some()
                || self.found["status"] != "error"
                || self.settled.elapsed() < RETRY_ERROR_AFTER)
    }
}

impl Hub {
    /// The provider to ask for a listed one: configured, enabled and installed.
    fn askable(&self, listed: &providers::Listed) -> Option<Arc<dyn Provider>> {
        self.provider(&listed.id)
            .filter(|p| listed.enabled && p.available())
    }

    /// `getSnapshot`: one entry per configured provider (`only` narrows to one), shaped like
    /// `ProviderSnapshotEntry`. `unavailable` when disabled, not built or not installed.
    /// Providers not asked yet for this folder are asked now and say `loading`.
    pub(super) fn cached_snapshot(&self, cwd: &str, only: Option<&str>) -> Vec<Value> {
        self.warm(cwd, |id| only.is_none_or(|o| o == id), false);
        self.entries(cwd, only)
    }

    /// `listProviders({ cwd, wait: true })`: [`Self::cached_snapshot`] once nothing in it is
    /// loading any more.
    ///
    /// Without a project folder (`cwd` empty) providers are asked in the home folder.
    pub async fn provider_snapshot(&self, cwd: &str, only: Option<&str>) -> Vec<Value> {
        let wanted = |id: &str| only.is_none_or(|o| o == id);
        self.warm(cwd, wanted, false);
        self.settled(cwd, wanted).await;
        self.entries(cwd, only)
    }

    /// `refreshSnapshotForCwd` and, without a folder, `refreshSettingsSnapshot`: forgets what
    /// was found (without a folder: in every folder), asks again and waits for the answers.
    /// `only` names the providers; empty means all.
    pub(super) async fn refresh_snapshot(&self, cwd: &str, only: &[String]) {
        let wanted = |id: &str| only.is_empty() || only.iter().any(|o| o == id);
        if cwd.is_empty() {
            let cleared: Vec<String> = {
                let mut folders = self.snapshots.0.lock().unwrap();
                let others = folders.iter_mut().filter(|(folder, _)| !folder.is_empty());
                others
                    .map(|(folder, cached)| {
                        cached.retain(|id, _| !wanted(id));
                        folder.clone()
                    })
                    .collect()
            };
            // Asked again when someone next looks at that folder.
            for folder in cleared {
                self.emit_snapshot(&folder);
            }
        }
        self.reload_snapshot(cwd, wanted).await;
    }

    /// Asks the providers `wanted` again for one folder and waits for the answers.
    pub(super) async fn reload_snapshot(&self, cwd: &str, wanted: impl Fn(&str) -> bool) {
        self.warm(cwd, &wanted, true);
        self.emit_snapshot(cwd);
        self.settled(cwd, wanted).await;
    }

    /// Tells clients about every folder read so far, after the configuration or the accounts
    /// changed. Only providers that are new, were changed, or had failed are asked again.
    pub fn republish_snapshots(&self) {
        let folders: Vec<String> = {
            let mut folders = self.snapshots.0.lock().unwrap();
            folders.entry(String::new()).or_default();
            for cached in folders.values_mut() {
                cached.retain(|_, c| c.load.is_some() || c.found["status"] != "error");
            }
            folders.keys().cloned().collect()
        };
        for folder in folders {
            self.warm(&folder, |_| true, false);
            self.emit_snapshot(&folder);
        }
    }

    /// Starts the loads that are missing for the providers `wanted`, or all of theirs anew.
    fn warm(&self, cwd: &str, wanted: impl Fn(&str) -> bool, force: bool) {
        self.sync_providers();
        let Some(hub) = self.me.upgrade() else { return };
        for listed in self.provider_listing() {
            if !wanted(&listed.id) {
                continue;
            }
            let Some(provider) = self.askable(&listed) else {
                continue;
            };
            let mut folders = self.snapshots.0.lock().unwrap();
            let folder = folders.entry(cwd.to_string()).or_default();
            let before = folder.get(&listed.id);
            if !force && before.is_some_and(|c| c.usable(&provider)) {
                continue;
            }
            let mut found = json!({ "status": "loading" });
            if let Some(known) = before.filter(|_| !force) {
                for key in ["models", "modes", "fetchedAt"] {
                    if let Some(value) = known.found.get(key) {
                        found[key] = value.clone();
                    }
                }
            }
            let (running, ended) = watch::channel(());
            let token = Arc::new(());
            let cached = Cached {
                provider: provider.clone(),
                found,
                settled: Instant::now(),
                load: Some(Load {
                    token: token.clone(),
                    ended,
                }),
            };
            folder.insert(listed.id.clone(), cached);
            drop(folders);
            let (hub, cwd) = (hub.clone(), cwd.to_string());
            tokio::spawn(async move {
                let before = hub.features_of(&*provider);
                let found = {
                    let (hub, provider, cwd) = (hub.clone(), provider.clone(), cwd.clone());
                    // On its own task, so that a panic in a provider ends as an error too.
                    tokio::spawn(async move { hub.ask(&listed, &*provider, &cwd).await }).await
                };
                let found = found.unwrap_or_else(
                    |_| json!({ "status": "error", "error": "The provider check stopped" }),
                );
                if found["status"] == "ready" {
                    hub.publish_changed_features(&*provider, before);
                }
                if hub.settle(&cwd, provider.id(), &token, found) {
                    hub.emit_snapshot(&cwd);
                }
                drop(running);
            });
        }
    }

    async fn ask(&self, listed: &providers::Listed, provider: &dyn Provider, cwd: &str) -> Value {
        let home = user_home();
        let cwd = if cwd.is_empty() { &home } else { cwd };
        match tokio::time::timeout(provider_refresh_timeout(&self.home), provider.models(cwd)).await
        {
            Ok(Ok(discovered)) => json!({
                "status": "ready",
                "models": self.effective_models(&listed.id, discovered),
                "modes": provider.modes(),
                "fetchedAt": now(),
            }),
            Ok(Err(error)) => json!({ "status": "error", "error": error }),
            Err(_) => json!({
                "status": "error",
                "error": format!("Timed out loading {}", listed.label),
            }),
        }
    }

    /// Records what a load found, unless a newer load replaced it.
    fn settle(&self, cwd: &str, id: &str, token: &Arc<()>, found: Value) -> bool {
        let mut folders = self.snapshots.0.lock().unwrap();
        let cached = folders.get_mut(cwd).and_then(|f| f.get_mut(id));
        let current = cached.filter(|c| {
            c.load
                .as_ref()
                .is_some_and(|l| Arc::ptr_eq(&l.token, token))
        });
        let Some(cached) = current else { return false };
        cached.found = found;
        cached.settled = Instant::now();
        cached.load = None;
        true
    }

    /// Waits until no load runs for the providers `wanted`, those that replace one included.
    async fn settled(&self, cwd: &str, wanted: impl Fn(&str) -> bool) {
        loop {
            let running = {
                let folders = self.snapshots.0.lock().unwrap();
                let cached = folders.get(cwd).into_iter().flatten();
                cached
                    .filter(|(id, _)| wanted(id))
                    .find_map(|(_, c)| c.load.clone())
            };
            let Some(mut load) = running else { return };
            while load.ended.changed().await.is_ok() {}
        }
    }

    fn entries(&self, cwd: &str, only: Option<&str>) -> Vec<Value> {
        let listed = self.provider_listing().into_iter();
        listed
            .filter(|l| only.is_none_or(|id| id == l.id))
            .map(|l| {
                let mut entry = json!({
                    "provider": l.id,
                    "label": l.label,
                    "description": l.description,
                    "enabled": l.enabled,
                    "source": if providers::is_builtin(&l.id) { "builtin" } else { "custom" },
                    "defaultModeId": l.default_mode,
                    "status": "unavailable",
                });
                if let Some((id, name)) = &l.plugin {
                    entry["plugin"] = json!({ "id": id, "name": name });
                }
                if self.askable(&l).is_none() {
                    let provider = self.provider(&l.id).filter(|_| l.enabled);
                    if let Some(reason) = provider.and_then(|p| p.unavailable_reason()) {
                        entry["error"] = json!(reason);
                    }
                    return entry;
                }
                entry["status"] = json!("loading");
                let folders = self.snapshots.0.lock().unwrap();
                let cached = folders.get(cwd).and_then(|f| f.get(&l.id));
                for (key, value) in cached.iter().filter_map(|c| c.found.as_object()).flatten() {
                    entry[key] = value.clone();
                }
                if let Some(why) = self.guest.as_ref().and_then(|g| g.sign_in_problem(&l.id)) {
                    entry["status"] = json!("error");
                    entry["error"] = json!(why);
                }
                entry
            })
            .collect()
    }

    /// `providers_snapshot_update` for one folder, to every client in the form it reads.
    fn emit_snapshot(&self, cwd: &str) {
        let entries = self.entries(cwd, None);
        for custom_icons in [true, false] {
            let entries = self.client_entries(entries.clone(), custom_icons);
            for compact in [true, false] {
                let mut payload = if compact {
                    let (snapshot, hash) = encode_snapshot(&entries);
                    json!({ "entries": [], "compactSnapshot": snapshot, "snapshotHash": hash })
                } else {
                    json!({ "entries": entries })
                };
                payload["generatedAt"] = json!(now());
                if !cwd.is_empty() {
                    payload["cwd"] = json!(cwd);
                }
                self.emit(
                    "",
                    EventKind::Providers {
                        custom_icons,
                        compact,
                    },
                    json!({ "type": "providers_snapshot_update", "payload": payload }),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::sync::{mpsc, Semaphore};

    use super::super::provider::{BoxFut, BoxValue, ProviderEvent, TurnInput};
    use super::*;

    /// Lists its models once `answers` allows it.
    struct Slow {
        id: &'static str,
        asked: AtomicUsize,
        answers: Arc<Semaphore>,
    }

    impl Slow {
        fn new(id: &'static str) -> Arc<Self> {
            Arc::new(Self {
                id,
                asked: AtomicUsize::new(0),
                answers: Arc::new(Semaphore::new(0)),
            })
        }
    }

    impl Provider for Slow {
        fn id(&self) -> &str {
            self.id
        }
        fn models(&self, _cwd: &str) -> BoxValue {
            let n = self.asked.fetch_add(1, Ordering::SeqCst) + 1;
            let (id, answers) = (self.id, self.answers.clone());
            Box::pin(async move {
                answers.acquire().await.unwrap().forget();
                Ok(json!([{ "provider": id, "id": format!("m{n}"), "label": "M" }]))
            })
        }
        fn run_turn(
            &self,
            _input: TurnInput,
            _out: mpsc::Sender<ProviderEvent>,
            _cancel: watch::Receiver<bool>,
        ) -> BoxFut {
            Box::pin(async {})
        }
    }

    fn status(entries: &[Value], id: &str) -> String {
        let entry = entries.iter().find(|e| e["provider"] == id).unwrap();
        entry["status"].as_str().unwrap().to_string()
    }

    #[tokio::test]
    async fn a_provider_that_hangs_holds_up_only_itself() {
        let home = std::env::temp_dir().join(format!("frogg-snap-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        let (quick, hung) = (Slow::new("claude"), Slow::new("codex"));
        quick.answers.add_permits(1);
        let hub = Hub::load_with(&home, vec![quick.clone(), hung.clone()]);
        let mut events = hub.subscribe();

        let first = hub.cached_snapshot("/repo", None);
        assert_eq!(status(&first, "claude"), "loading");
        assert_eq!(status(&first, "codex"), "loading");
        // Every client hears of the one that answered while the other is still out.
        loop {
            let event = events.recv().await.unwrap();
            let frame: Value = serde_json::from_str(&event.frame).unwrap();
            let payload = &frame["message"]["payload"];
            let entries = payload["entries"].as_array().unwrap();
            if entries.is_empty() {
                assert!(payload["compactSnapshot"].is_object());
                continue;
            }
            assert_eq!(payload["cwd"], "/repo");
            assert_eq!(status(entries, "codex"), "loading");
            if status(entries, "claude") == "ready" {
                break;
            }
        }
        // Reading again asks nobody again, and whoever wants the quick one gets it at once.
        let ready = hub.provider_snapshot("/repo", Some("claude")).await;
        assert_eq!(status(&ready, "claude"), "ready");
        hub.cached_snapshot("/repo", None);
        assert_eq!(quick.asked.load(Ordering::SeqCst), 1);
        assert_eq!(hung.asked.load(Ordering::SeqCst), 1);

        // A reload replaces the load that hangs: its late answer does not count.
        let reload = {
            let hub = hub.clone();
            tokio::spawn(async move { hub.refresh_snapshot("/repo", &["codex".into()]).await })
        };
        while hung.asked.load(Ordering::SeqCst) < 2 {
            tokio::task::yield_now().await;
        }
        hung.answers.add_permits(2);
        reload.await.unwrap();
        let all = hub.provider_snapshot("/repo", None).await;
        let codex = all.iter().find(|e| e["provider"] == "codex").unwrap();
        assert_eq!(codex["models"][0]["id"], "m2", "{codex}");
        assert_eq!(quick.asked.load(Ordering::SeqCst), 1);
        std::fs::remove_dir_all(home).ok();
    }
}

//! Port of `plugin-service.ts`'s dev links: `devLink`, `devUnlink`, `loadDevLink`,
//! `reloadDev` and the hot-reload watcher. Linked plugins run in the embedded engine; one that
//! needs Node is handed to the Node host, which links and runs it itself.

use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use notify::{EventKind, RecursiveMode, Watcher};
use serde_json::{json, Value};

use super::{err, read_manifest, read_new_manifest, s, str_list, Fail, Loaded, PluginService};
use crate::plugins::state::{DevLink, InstalledRecord};

/// `devReloadDebounceMs` default.
const RELOAD_DEBOUNCE: Duration = Duration::from_millis(300);

/// `path.resolve` for an absolute path: `.` and `..` folded lexically.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

/// The record a dev link runs under: every declared capability granted.
fn dev_record(manifest: &Value) -> InstalledRecord {
    InstalledRecord {
        id: s(manifest, "id").into(),
        version: s(manifest, "version").into(),
        tier: "dev".into(),
        repo_url: String::new(),
        granted_capabilities: str_list(manifest.get("capabilities")),
        enabled: true,
        installed_at: String::new(),
        preinstalled: None,
    }
}

fn dev_loaded(dir: &Path, manifest: Value, node: bool) -> Loaded {
    Loaded {
        dev: Some(dir.to_path_buf()),
        record: dev_record(&manifest),
        manifest,
        root: dir.to_path_buf(),
        engine: None,
        status: "inactive".into(),
        error: None,
        node,
        badges: Arc::new(Mutex::new(json!({}))),
    }
}

impl PluginService {
    /// `devLink`.
    pub(super) async fn dev_link(
        self: &Arc<Self>,
        client_id: &str,
        m: &Value,
    ) -> Result<Value, Fail> {
        if !self.dev_mode_active() {
            return Err(err("forbidden", "Linking local plugins needs a beta build"));
        }
        let raw = Path::new(s(m, "path"));
        if !raw.is_absolute() {
            return Err(err("invalid_request", "path must be absolute on the host"));
        }
        let dir = normalize(raw);
        let _guard = self.manage.lock().await;
        let (id, node) = self.load_dev_link(&dir, true).await?;
        if node {
            // The engine cannot run it: the Node host links (and watches) it instead.
            self.drop_dev(&id).await;
            let linked = self.node_dev_link(client_id, m, &dir).await?;
            // Known from here on, so requests about it go to the Node host.
            if let Ok(manifest) = read_manifest(&dir) {
                self.plugins
                    .lock()
                    .await
                    .insert(id, dev_loaded(&dir, manifest, true));
            }
            self.state.load();
            return Ok(linked);
        }
        let path = dir.to_string_lossy().to_string();
        self.state
            .update(|st| {
                st.dev_links.retain(|l| l.path != path);
                st.dev_links.push(DevLink {
                    path: path.clone(),
                    enabled: None,
                });
            })
            .map_err(|e| err("internal", e.to_string()))?;
        self.sync_node(&id, false).await;
        self.changed(Some(&id), "installed");
        self.report_features().await;
        self.installed_view(&id).await
    }

    /// Forwards a link to the Node host and unwraps its reply.
    async fn node_dev_link(
        self: &Arc<Self>,
        client_id: &str,
        m: &Value,
        dir: &Path,
    ) -> Result<Value, Fail> {
        let host = self
            .host
            .as_ref()
            .ok_or_else(|| err("not_active", "The plugin host is not available"))?;
        let mut message = m.clone();
        message["path"] = json!(dir.to_string_lossy());
        let reply = host.session(client_id, &message).await;
        let payload = reply
            .first()
            .map(|r| r["payload"].clone())
            .unwrap_or(Value::Null);
        if let Some(e) = payload.get("error").filter(|e| !e.is_null()) {
            return Err(err(s(e, "code"), s(e, "message")));
        }
        Ok(json!({ "plugin": payload["plugin"] }))
    }

    /// `loadDevLink`: Ok((id, needs Node)). Not `strict`: a clash is skipped, not an error.
    pub(super) async fn load_dev_link(
        self: &Arc<Self>,
        dir: &Path,
        strict: bool,
    ) -> Result<(String, bool), Fail> {
        let read = if strict {
            read_new_manifest
        } else {
            read_manifest
        };
        let manifest = read(dir).map_err(|(_, e)| {
            tracing::warn!(dir = %dir.display(), error = %e, "dev-linked plugin has an invalid manifest");
            err("invalid_request", e)
        })?;
        let id = s(&manifest, "id").to_string();
        let mut plugins = self.plugins.lock().await;
        if let Some(existing) = plugins.get(&id) {
            if existing.dev.as_deref() != Some(dir) {
                if !strict {
                    return Ok((id, false));
                }
                let what = match &existing.dev {
                    Some(d) => format!("linked from {}", d.display()),
                    None => "installed".into(),
                };
                return Err(err("already_installed", format!("{id} is already {what}")));
            }
        }
        let mut p = match plugins.remove(&id) {
            Some(mut p) => {
                p.record = dev_record(&manifest);
                p.manifest = manifest;
                p
            }
            None => dev_loaded(dir, manifest, false),
        };
        self.start_runtime(&mut p).await;
        let node = p.node;
        plugins.insert(id.clone(), p);
        drop(plugins);
        if !node {
            self.watch_dev(&id, dir);
        }
        Ok((id, node))
    }

    /// `dropDev`.
    async fn drop_dev(&self, id: &str) {
        self.dev_watchers.lock().unwrap().remove(id);
        let p = {
            let mut plugins = self.plugins.lock().await;
            match plugins.get(id) {
                Some(p) if p.dev.is_some() => plugins.remove(id),
                _ => None,
            }
        };
        if let Some(p) = p {
            self.stop_engine(id, p.engine).await;
        }
    }

    /// `devUnlink`.
    pub(super) async fn dev_unlink(self: &Arc<Self>, id: &str) -> Result<Value, Fail> {
        let _guard = self.manage.lock().await;
        let path = self
            .plugins
            .lock()
            .await
            .get(id)
            .and_then(|p| p.dev.clone())
            .ok_or_else(|| err("not_found", format!("{id} is not dev-linked")))?;
        self.drop_dev(id).await;
        let path = path.to_string_lossy().to_string();
        self.state
            .update(|st| {
                st.dev_links.retain(|l| l.path != path);
                st.remote_control.retain(|x| x != id);
            })
            .map_err(|e| err("internal", e.to_string()))?;
        self.sync_node(id, false).await;
        self.changed(Some(id), "uninstalled");
        self.report_features().await;
        Ok(json!({ "success": true }))
    }

    /// `reloadDev`: re-reads the manifest and restarts the plugin.
    pub(super) async fn reload_dev(self: &Arc<Self>, id: &str) {
        let mut to_node = false;
        {
            let _guard = self.manage.lock().await;
            let Some(dir) = self
                .plugins
                .lock()
                .await
                .get(id)
                .and_then(|p| p.dev.clone())
            else {
                return;
            };
            match read_new_manifest(&dir) {
                Ok(manifest) if s(&manifest, "id") != id => {
                    self.drop_dev(id).await;
                    let _ = self.load_dev_link(&dir, false).await;
                }
                Ok(manifest) => {
                    let mut plugins = self.plugins.lock().await;
                    if let Some(p) = plugins.get_mut(id) {
                        p.record = dev_record(&manifest);
                        p.manifest = manifest;
                        self.start_runtime(p).await;
                        to_node = p.node;
                    }
                }
                Err((_, e)) => {
                    let engine = {
                        let mut plugins = self.plugins.lock().await;
                        plugins.get_mut(id).and_then(|p| {
                            p.status = "error".into();
                            p.error = Some(e);
                            p.engine.take()
                        })
                    };
                    self.stop_engine(id, engine).await;
                }
            }
        }
        if to_node {
            // It needs Node now: the host runs it and watches the folder from here.
            self.dev_watchers.lock().unwrap().remove(id);
            self.sync_node(id, true).await;
        }
        self.changed(Some(id), "reloaded");
        self.report_features().await;
    }

    /// `watch`: reloads `id` 300 ms after its folder stops changing.
    fn watch_dev(self: &Arc<Self>, id: &str, dir: &Path) {
        if self.dev_watchers.lock().unwrap().contains_key(id) {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let root = dir.to_path_buf();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let Ok(ev) = res else { return };
            if matches!(ev.kind, EventKind::Access(_)) {
                return;
            }
            let relevant = ev.paths.iter().any(|p| {
                let rel = p.strip_prefix(&root).unwrap_or(p);
                !rel.components().any(|c| {
                    matches!(c.as_os_str().to_str(), Some("node_modules"))
                        || c.as_os_str().to_string_lossy().starts_with(".git")
                })
            });
            if relevant {
                let _ = tx.send(());
            }
        });
        let mut watcher = match watcher {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(dir = %dir.display(), error = %e, "could not watch dev-linked plugin; hot reload is off");
                return;
            }
        };
        if let Err(e) = watcher.watch(dir, RecursiveMode::Recursive) {
            tracing::warn!(dir = %dir.display(), error = %e, "could not watch dev-linked plugin; hot reload is off");
            return;
        }
        self.dev_watchers
            .lock()
            .unwrap()
            .insert(id.to_string(), watcher);
        let me = Arc::downgrade(self);
        let id = id.to_string();
        tokio::spawn(async move {
            while rx.recv().await.is_some() {
                // Debounce: wait for a quiet period.
                loop {
                    match tokio::time::timeout(RELOAD_DEBOUNCE, rx.recv()).await {
                        Ok(Some(())) => continue,
                        Ok(None) => return,
                        Err(_) => break,
                    }
                }
                let Some(me) = me.upgrade() else { return };
                me.reload_dev(&id).await;
            }
        });
    }
}

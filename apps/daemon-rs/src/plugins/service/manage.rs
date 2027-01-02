//! Port of `plugin-service.ts`'s repo-facing half: repositories (`listRepos`, `addRepo`,
//! `removeRepo`), the catalog (`getCatalog`), `install`, `update`, `uninstall`,
//! `installPreinstalled` and `runAutoUpdate`. Plugins that need Node at runtime are still
//! installed here; the Node host is told to (re)load or drop them after state.json changes.

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use serde_json::{json, Value};

use super::super::tar;
use super::super::updates::{self, Index, IndexVersion};
use super::{err, s, str_list, Fail, FailedUpdate, PluginService, API_VERSIONS, MANIFEST_FILENAME};
use crate::plugins::state::{InstalledRecord, UserRepo};

/// `ResolvedRepo`.
#[derive(Debug, Clone)]
pub(super) struct Repo {
    pub url: String,
    pub name: String,
    pub public_key: String,
    pub tier: &'static str,
    pub removable: bool,
}

/// `sameUrl`.
fn same_url(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn iso(t: std::time::SystemTime) -> String {
    let ms = t
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    crate::files::iso_from_ms(ms)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn now_iso() -> String {
    crate::files::iso_from_ms(now_ms())
}

fn fetch_fail((code, message): updates::FetchError) -> Fail {
    err(code, message)
}

/// `addedCapabilities`.
fn added_capabilities(old: &[String], new: &[String]) -> Vec<String> {
    new.iter().filter(|c| !old.contains(c)).cloned().collect()
}

impl PluginService {
    fn require_enabled(&self) -> Result<(), Fail> {
        if self.policy.enabled {
            Ok(())
        } else {
            Err(err("forbidden", "Plugins are disabled for this build"))
        }
    }

    /// `repos()`, with names, tiers and removability.
    pub(super) fn resolved_repos(&self) -> Vec<Repo> {
        let mut out = Vec::new();
        if self.policy.official_repo {
            out.push(Repo {
                url: updates::OFFICIAL_URL.into(),
                name: updates::OFFICIAL_NAME.into(),
                public_key: updates::OFFICIAL_KEY.into(),
                tier: "official",
                removable: false,
            });
        }
        for (url, key) in &self.policy.repos {
            out.push(Repo {
                url: url.clone(),
                name: self
                    .policy
                    .repo_names
                    .get(url)
                    .cloned()
                    .unwrap_or_else(|| url.clone()),
                public_key: key.clone(),
                tier: "brand",
                removable: false,
            });
        }
        if self.policy.allow_user_repos {
            for r in self.state.get().user_repos {
                out.push(Repo {
                    url: r.url,
                    name: r.name,
                    public_key: r.public_key,
                    tier: "user",
                    removable: true,
                });
            }
        }
        out
    }

    fn find_resolved(&self, url: &str) -> Option<Repo> {
        self.resolved_repos()
            .into_iter()
            .find(|r| same_url(&r.url, url))
    }

    /// `repoView`.
    fn repo_view(&self, repo: &Repo) -> Value {
        let cached = self.indexes.get(&repo.url);
        json!({
            "url": repo.url, "name": repo.name, "tier": repo.tier,
            "publicKey": repo.public_key, "removable": repo.removable,
            "pluginCount": cached.as_ref().and_then(|c| c.index.as_ref()).map(Index::len),
            "lastFetchedAt": cached.as_ref().map(|c| iso(c.fetched_at)),
            "error": cached.as_ref().and_then(|c| c.error.clone()),
        })
    }

    /// `getIndex`.
    async fn get_index(&self, repo: &Repo, refresh: bool) -> Result<Index, Fail> {
        if !refresh {
            if let Some(i) = self.indexes.fresh(&repo.url) {
                return Ok(i);
            }
        }
        match updates::fetch_index_coded(&repo.url, &repo.public_key).await {
            Ok(index) => {
                self.indexes.put_result(&repo.url, Ok(index.clone()));
                Ok(index)
            }
            Err((code, message)) => {
                self.indexes.put_result(&repo.url, Err(message.clone()));
                Err(err(code, message))
            }
        }
    }

    pub(super) fn list_repos(&self) -> Result<Value, Fail> {
        self.require_enabled()?;
        let repos: Vec<Value> = self
            .resolved_repos()
            .iter()
            .map(|r| self.repo_view(r))
            .collect();
        Ok(json!({ "repos": repos }))
    }

    pub(super) async fn add_repo(&self, m: &Value) -> Result<Value, Fail> {
        self.require_enabled()?;
        if !self.policy.allow_user_repos {
            return Err(err(
                "forbidden",
                "This build does not allow adding repositories",
            ));
        }
        let url =
            updates::assert_repo_url(s(m, "url").trim()).map_err(|e| err("invalid_request", e))?;
        if self.find_resolved(&url).is_some() {
            return Err(err(
                "already_installed",
                format!("Repository already added: {url}"),
            ));
        }
        let given = s(m, "publicKey").trim().to_string();
        if !given.is_empty() && !super::super::signing::is_valid_public_key(&given) {
            return Err(err(
                "invalid_request",
                "publicKey must be base64 of a raw 32-byte ed25519 key",
            ));
        }
        // TOFU: pin the key the repo serves now; the user sees it in the response.
        let public_key = if given.is_empty() {
            updates::fetch_public_key(&url).await.map_err(fetch_fail)?
        } else {
            given
        };
        let index = updates::fetch_index_coded(&url, &public_key)
            .await
            .map_err(fetch_fail)?;
        let name = match s(m, "name").trim() {
            "" => index.name.clone(),
            n => n.to_string(),
        };
        self.indexes.put_result(&url, Ok(index));
        {
            let _guard = self.manage.lock().await;
            let added_at = now_iso();
            self.state
                .update(|st| {
                    st.user_repos.push(UserRepo {
                        url: url.clone(),
                        name,
                        public_key,
                        added_at,
                    })
                })
                .map_err(|e| err("internal", e.to_string()))?;
        }
        self.sync_node_state().await;
        self.changed(None, "repos");
        let repo = self
            .find_resolved(&url)
            .ok_or_else(|| err("forbidden", "This build does not allow adding repositories"))?;
        Ok(json!({ "repo": self.repo_view(&repo) }))
    }

    pub(super) async fn remove_repo(&self, url: &str) -> Result<Value, Fail> {
        self.require_enabled()?;
        let repo = self
            .find_resolved(url)
            .ok_or_else(|| err("not_found", format!("No repository {url}")))?;
        if !repo.removable {
            return Err(err("forbidden", "Built-in repositories cannot be removed"));
        }
        {
            let _guard = self.manage.lock().await;
            self.state
                .update(|st| st.user_repos.retain(|r| !same_url(&r.url, url)))
                .map_err(|e| err("internal", e.to_string()))?;
        }
        self.indexes.remove(&repo.url);
        self.sync_node_state().await;
        self.changed(None, "repos");
        Ok(json!({ "success": true }))
    }

    /// `getCatalog`.
    pub(super) async fn catalog(&self, refresh: bool) -> Result<Value, Fail> {
        self.require_enabled()?;
        let repos = self.resolved_repos();
        let fetched =
            futures_util::future::join_all(repos.iter().map(|r| self.get_index(r, refresh))).await;
        let installed: std::collections::HashMap<String, Value> = {
            let plugins = self.plugins.lock().await;
            plugins
                .iter()
                .map(|(id, p)| (id.clone(), p.manifest["version"].clone()))
                .collect()
        };
        let mut plugins = Vec::new();
        for (repo, index) in repos.iter().zip(fetched) {
            // A source that can't be reached shows what it had; its view has the error.
            let known = index
                .ok()
                .or_else(|| self.indexes.get(&repo.url).and_then(|c| c.index));
            let Some(index) = known else { continue };
            for entry in &index.plugins {
                if !self.policy.allows(&entry.id) {
                    continue;
                }
                let mut v = catalog_entry(repo, entry);
                v["installedVersion"] = installed.get(&entry.id).cloned().unwrap_or(Value::Null);
                plugins.push(v);
            }
        }
        let views: Vec<Value> = repos.iter().map(|r| self.repo_view(r)).collect();
        Ok(json!({ "plugins": plugins, "repos": views }))
    }

    /// `resolveVersion`.
    async fn resolve_version(
        &self,
        repo: &Repo,
        id: &str,
        range: Option<&str>,
        refresh: bool,
    ) -> Result<IndexVersion, Fail> {
        let index = self.get_index(repo, refresh).await?;
        let entry = index
            .get(id)
            .ok_or_else(|| err("not_found", format!("{id} is not in {}", repo.name)))?;
        if let Some(v) = updates::pick(&entry.versions, range) {
            return Ok(v.clone());
        }
        if let Some(any) = updates::pick_any(&entry.versions, range) {
            return Err(err(
                "incompatible",
                format!(
                    "{id} {} needs plugin API v{}, which this host does not support",
                    any.version, any.api_version
                ),
            ));
        }
        Err(err(
            "not_found",
            format!("No version of {id} matches {}", range.unwrap_or("latest")),
        ))
    }

    /// `fetchAndExtract`: download, verify, check the manifest against the index, extract.
    async fn fetch_and_extract(&self, id: &str, v: &IndexVersion) -> Result<(), Fail> {
        let tgz = updates::fetch_tarball(&v.tarball, &v.sha256)
            .await
            .map_err(fetch_fail)?;
        let entries = tar::read_tar_gz(&tgz)
            .map_err(|e| err("manifest_mismatch", format!("{}: {e}", v.tarball)))?;
        check_manifest(id, v, &entries)?;
        let dir = self.plugins_dir.join(id).join(&v.version);
        let staging = self.plugins_dir.join(id).join(format!(
            "{}.staging-{}-{}",
            v.version,
            std::process::id(),
            now_ms()
        ));
        let (dir2, staging2) = (dir.clone(), staging.clone());
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let r = (|| {
                tar::write_entries(&entries, &staging2).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_dir_all(&dir2);
                std::fs::rename(&staging2, &dir2).map_err(|e| e.to_string())
            })();
            if r.is_err() {
                let _ = std::fs::remove_dir_all(&staging2);
            }
            r
        })
        .await
        .map_err(|e| err("internal", e.to_string()))?
        .map_err(|e| err("internal", e))
    }

    /// The newest version a source has of a dev-linked plugin, when newer than the linked one.
    pub(super) fn published(&self, record: &InstalledRecord) -> Option<(Repo, IndexVersion)> {
        if !self.policy.allows(&record.id) {
            return None;
        }
        self.resolved_repos().into_iter().find_map(|repo| {
            let index = self.indexes.get(&repo.url)?.index?;
            let v = updates::pick(&index.get(&record.id)?.versions, None)?;
            (assert_installable(&v.scope).is_ok()
                && updates::compare(&v.version, &record.version) == std::cmp::Ordering::Greater)
                .then(|| (repo, v.clone()))
        })
    }

    /// Status and error of a plugin, asking the Node host about one it runs.
    async fn running_status(&self, id: &str) -> (String, String) {
        let (own, node) = match self.plugins.lock().await.get(id) {
            Some(p) => (
                (p.status.clone(), p.error.clone().unwrap_or_default()),
                p.node,
            ),
            None => return Default::default(),
        };
        if !node {
            return own;
        }
        let list = self
            .node_session_if_running(
                "",
                json!({ "type": "plugins.list.request", "requestId": "rs" }),
            )
            .await;
        list.as_ref()
            .and_then(|l| l["plugins"].as_array()?.iter().find(|p| p["id"] == id))
            .map(|p| (s(p, "status").to_string(), s(p, "error").to_string()))
            .unwrap_or(own)
    }

    fn update_failed(&self, id: &str, version: &str, message: &str, broken: bool) {
        self.failed_updates.lock().unwrap().insert(
            id.to_string(),
            FailedUpdate {
                version: version.to_string(),
                message: message.to_string(),
                broken,
            },
        );
    }

    /// Whether the Node host has `id` dev-linked.
    async fn node_dev_linked(&self, id: &str) -> bool {
        if self
            .plugins
            .lock()
            .await
            .get(id)
            .is_some_and(|p| p.dev.is_some())
        {
            return true;
        }
        if !self.dev_mode_active() || self.state.get().dev_links.is_empty() {
            return false;
        }
        let Some(list) = self
            .node_session_if_running(
                "",
                json!({ "type": "plugins.list.request", "requestId": "rs" }),
            )
            .await
        else {
            return false;
        };
        list["plugins"]
            .as_array()
            .is_some_and(|a| a.iter().any(|p| p["id"] == id && p["source"] == "dev"))
    }

    /// Loads the record just written and lets the Node host follow (and run it, if it must).
    async fn load_written(self: &Arc<Self>, id: &str) {
        self.reconcile().await;
        let node = self.plugins.lock().await.get(id).is_some_and(|p| p.node);
        self.sync_node(id, node).await;
        self.report_features().await;
    }

    pub(super) async fn installed_view(&self, id: &str) -> Result<Value, Fail> {
        let plugins = self.plugins.lock().await;
        let p = plugins
            .get(id)
            .ok_or_else(|| err("not_found", format!("Plugin {id} is not installed")))?;
        Ok(json!({ "plugin": self.view(p) }))
    }

    /// `install`.
    pub(super) async fn install(
        self: &Arc<Self>,
        m: &Value,
        preinstalled: bool,
    ) -> Result<Value, Fail> {
        self.require_enabled()?;
        let id = s(m, "id").to_string();
        if !self.policy.allows(&id) {
            return Err(err(
                "forbidden",
                format!("{id} is not allowed by this build's plugin policy"),
            ));
        }
        let repo_url = s(m, "repoUrl");
        let repo = self
            .find_resolved(repo_url)
            .ok_or_else(|| err("not_found", format!("Unknown repository {repo_url}")))?;
        let _guard = self.manage.lock().await;
        let dev = self.plugins.lock().await.get(&id).map(|p| p.dev.is_some());
        let replace =
            dev == Some(true) && m.get("replaceDevLink").and_then(Value::as_bool) == Some(true);
        if (dev == Some(true) && !replace) || (dev.is_none() && self.node_dev_linked(&id).await) {
            return Err(err(
                "already_installed",
                format!("{id} is dev-linked; unlink it first"),
            ));
        }
        if dev == Some(false) {
            return Err(err(
                "already_installed",
                format!("{id} is already installed; use update"),
            ));
        }
        let range = m.get("version").and_then(Value::as_str);
        let v = self.resolve_version(&repo, &id, range, true).await?;
        assert_installable(&v.scope)?;
        let granted = str_list(m.get("grantedCapabilities"));
        let missing: Vec<String> = v
            .capabilities
            .iter()
            .filter(|c| !granted.contains(c))
            .cloned()
            .collect();
        if !missing.is_empty() {
            return Err(Fail(
                "forbidden".into(),
                format!("Capabilities not granted: {}", missing.join(", ")),
                Some(missing),
            ));
        }
        self.fetch_and_extract(&id, &v).await?;
        // Only once the files are here does the link go; its folder stays as it is.
        let before = self.state.get();
        let was_active = replace && self.running_status(&id).await.0 == "active";
        let link = if replace {
            // Remote control was given to the local copy; only built-in sources keep it.
            Some(self.unlink(&id, repo.tier != "user").await?)
        } else {
            None
        };
        let record = InstalledRecord {
            id: id.clone(),
            version: v.version.clone(),
            tier: repo.tier.into(),
            repo_url: repo.url.clone(),
            granted_capabilities: v.capabilities.clone(),
            enabled: true,
            installed_at: now_iso(),
            preinstalled: preinstalled.then_some(true),
            pinned: None,
        };
        self.state
            .update(|st| {
                st.installed.insert(id.clone(), record);
            })
            .map_err(|e| err("internal", e.to_string()))?;
        self.load_written(&id).await;
        if let Some(link) = link.filter(|_| was_active) {
            let (status, error) = self.running_status(&id).await;
            if status == "error" {
                let dir = std::path::PathBuf::from(&link);
                self.state
                    .update(|st| {
                        st.installed.remove(&id);
                        st.dev_links = before.dev_links;
                        st.remote_control = before.remote_control;
                    })
                    .map_err(|e| err("internal", e.to_string()))?;
                self.reconcile().await;
                let (_, node) = self.load_dev_link(&dir, false).await?;
                self.sync_node(&id, node).await;
                self.report_features().await;
                let _ =
                    tokio::fs::remove_dir_all(self.plugins_dir.join(&id).join(&v.version)).await;
                let message = format!(
                    "{} did not start, so the linked folder is back: {error}",
                    v.version
                );
                self.update_failed(&id, &v.version, &message, true);
                self.changed(Some(&id), "reloaded");
                return Err(err("update_failed", message));
            }
        }
        self.failed_updates.lock().unwrap().remove(&id);
        self.changed(Some(&id), "installed");
        self.installed_view(&id).await
    }

    /// `rangeFor`.
    fn range_for(&self, record: &InstalledRecord) -> Option<String> {
        if record.preinstalled != Some(true) {
            return None;
        }
        self.policy.preinstalled_ranges.get(&record.id).cloned()
    }

    /// `update`.
    pub(super) async fn update(self: &Arc<Self>, m: &Value) -> Result<Value, Fail> {
        self.require_enabled()?;
        let id = s(m, "id").to_string();
        let _guard = self.manage.lock().await;
        let record = self
            .plugins
            .lock()
            .await
            .get(&id)
            .filter(|p| p.dev.is_none())
            .map(|p| p.record.clone());
        let Some(record) = record else {
            if self.node_dev_linked(&id).await {
                return Err(err("invalid_request", format!("{id} is dev-linked")));
            }
            return Err(err("not_found", format!("Plugin {id} is not installed")));
        };
        let repo = self.find_resolved(&record.repo_url).ok_or_else(|| {
            err(
                "not_found",
                format!("Repository {} is no longer configured", record.repo_url),
            )
        })?;
        let pinned = match m.get("pinned").and_then(Value::as_bool) {
            Some(pin) => pin.then_some(true),
            None => record.pinned,
        };
        let asked = m.get("version").and_then(Value::as_str);
        // Keeping or letting go of the version it has needs nothing from the repository.
        if asked == Some(record.version.as_str()) {
            return self.set_pinned(&id, pinned).await;
        }
        let range = asked.map(String::from).or_else(|| self.range_for(&record));
        let v = self
            .resolve_version(&repo, &id, range.as_deref(), true)
            .await?;
        if v.version == record.version {
            return self.set_pinned(&id, pinned).await;
        }
        assert_installable(&v.scope)?;
        let added = added_capabilities(&record.granted_capabilities, &v.capabilities);
        let mut granted = record.granted_capabilities.clone();
        granted.extend(str_list(m.get("grantedCapabilities")));
        let missing: Vec<String> = added.into_iter().filter(|c| !granted.contains(c)).collect();
        if !missing.is_empty() {
            return Err(Fail(
                "consent_required".into(),
                format!(
                    "{id} {} adds capabilities: {}",
                    v.version,
                    missing.join(", ")
                ),
                Some(missing),
            ));
        }
        self.fetch_and_extract(&id, &v).await?;
        let old = record.clone();
        let was_active = self.running_status(&id).await.0 == "active";
        let next = InstalledRecord {
            version: v.version.clone(),
            granted_capabilities: v.capabilities.clone(),
            pinned,
            ..record
        };
        self.state
            .update(|st| {
                st.installed.insert(id.clone(), next);
            })
            .map_err(|e| err("internal", e.to_string()))?;
        self.load_written(&id).await;
        let (status, error) = self.running_status(&id).await;
        if was_active && status == "error" {
            let back_to = old.version.clone();
            self.state
                .update(|st| {
                    st.installed.insert(id.clone(), old);
                })
                .map_err(|e| err("internal", e.to_string()))?;
            self.load_written(&id).await;
            let _ = tokio::fs::remove_dir_all(self.plugins_dir.join(&id).join(&v.version)).await;
            let message = format!("{} did not start, so {back_to} is back: {error}", v.version);
            self.update_failed(&id, &v.version, &message, true);
            self.changed(Some(&id), "status");
            return Err(err("update_failed", message));
        }
        self.failed_updates.lock().unwrap().remove(&id);
        let _ = tokio::fs::remove_dir_all(self.plugins_dir.join(&id).join(&old.version)).await;
        self.changed(Some(&id), "updated");
        self.installed_view(&id).await
    }

    fn notify(&self, id: &str, message: &str, level: &str) {
        self.emit(json!({
            "type": "plugins.notify",
            "payload": { "pluginId": id, "message": message, "level": level },
        }));
    }

    async fn set_pinned(self: &Arc<Self>, id: &str, pinned: Option<bool>) -> Result<Value, Fail> {
        let mut changed = false;
        if let Some(p) = self.plugins.lock().await.get_mut(id) {
            changed = p.record.pinned != pinned;
            p.record.pinned = pinned;
        }
        if changed {
            self.state
                .update(|st| {
                    if let Some(r) = st.installed.get_mut(id) {
                        r.pinned = pinned;
                    }
                })
                .map_err(|e| err("internal", e.to_string()))?;
            self.changed(Some(id), "status");
        }
        self.installed_view(id).await
    }

    /// `uninstall`.
    pub(super) async fn uninstall(self: &Arc<Self>, id: &str) -> Result<Value, Fail> {
        self.require_enabled()?;
        let _guard = self.manage.lock().await;
        let record = self
            .plugins
            .lock()
            .await
            .get(id)
            .filter(|p| p.dev.is_none())
            .map(|p| p.record.clone());
        let Some(record) = record else {
            if self.node_dev_linked(id).await {
                return Err(err(
                    "invalid_request",
                    format!("{id} is dev-linked; use unlink"),
                ));
            }
            return Err(err("not_found", format!("Plugin {id} is not installed")));
        };
        if record.preinstalled == Some(true) && self.policy.preinstalled.iter().any(|p| p == id) {
            return Err(err(
                "forbidden",
                format!("{id} is preinstalled by this build; disable it instead"),
            ));
        }
        if let Some(p) = self.plugins.lock().await.remove(id) {
            self.stop_engine(id, p.engine).await;
        }
        self.state
            .update(|st| {
                st.installed.remove(id);
                st.remote_control.retain(|x| x != id);
            })
            .map_err(|e| err("internal", e.to_string()))?;
        // The Node host drops it (if it ran it) before its files go.
        self.sync_node_state().await;
        let _ = tokio::fs::remove_dir_all(self.plugins_dir.join(id)).await;
        let _ = tokio::fs::remove_dir_all(self.data_dir(id)).await;
        self.settings.lock().unwrap().remove(id);
        self.failed_updates.lock().unwrap().remove(id);
        self.logs.drop_plugin(id);
        self.changed(Some(id), "uninstalled");
        self.report_features().await;
        Ok(json!({ "success": true }))
    }

    /// The Node host re-reads state.json, when it is up.
    async fn sync_node_state(&self) {
        if let Some(host) = self.host.as_ref() {
            if let Some(Err(e)) = host.call_if_running("sync", json!({})).await {
                tracing::warn!(error = %e, "the Node plugin host did not re-read plugin state");
            }
        }
    }

    /// `installPreinstalled`: every runtime-scope preinstall that is missing. Brand policy is
    /// consent.
    pub(super) async fn install_preinstalled(self: &Arc<Self>) {
        if !self.policy.enabled {
            return;
        }
        for want in self.policy.preinstalled.clone() {
            if self.plugins.lock().await.contains_key(&want) {
                continue;
            }
            let all = self.resolved_repos();
            let repos = all
                .iter()
                .filter(|r| r.tier == "brand")
                .chain(all.iter().filter(|r| r.tier == "official"));
            let range = self.policy.preinstalled_ranges.get(&want).cloned();
            for repo in repos {
                let Ok(v) = self
                    .resolve_version(repo, &want, range.as_deref(), false)
                    .await
                else {
                    continue;
                };
                if v.scope == "build" || v.scope == "client" {
                    break;
                }
                let m = json!({ "id": want, "version": v.version, "repoUrl": repo.url,
                    "grantedCapabilities": v.capabilities });
                if let Err(Fail(_, e, _)) = self.install(&m, true).await {
                    tracing::warn!(plugin = %want, error = %e, "preinstalling plugin failed");
                }
                break;
            }
        }
    }

    /// `runAutoUpdate`: plugins the effective mode covers, skipping any that add capabilities.
    pub(super) async fn run_auto_update(self: &Arc<Self>) -> Vec<String> {
        let mode = self.auto_update_mode();
        if !self.policy.enabled || mode == "off" {
            return Vec::new();
        }
        let records: Vec<InstalledRecord> = self
            .plugins
            .lock()
            .await
            .values()
            .filter(|p| p.dev.is_none())
            .map(|p| p.record.clone())
            .collect();
        let mut updated = Vec::new();
        for record in records {
            if record.pinned == Some(true) || (mode == "brand-repos" && record.tier != "brand") {
                continue;
            }
            let Some(repo) = self.find_resolved(&record.repo_url) else {
                continue;
            };
            let range = self.range_for(&record);
            let v = match self
                .resolve_version(&repo, &record.id, range.as_deref(), false)
                .await
            {
                Ok(v) => v,
                Err(Fail(_, e, _)) => {
                    tracing::warn!(plugin = %record.id, error = %e, "auto-update failed");
                    continue;
                }
            };
            if updates::compare(&v.version, &record.version) != std::cmp::Ordering::Greater
                || !added_capabilities(&record.granted_capabilities, &v.capabilities).is_empty()
            {
                continue;
            }
            let broken = self
                .failed_updates
                .lock()
                .unwrap()
                .get(&record.id)
                .is_some_and(|f| f.broken && f.version == v.version);
            if broken {
                continue;
            }
            match self
                .update(&json!({ "id": record.id, "version": v.version }))
                .await
            {
                Ok(_) => {
                    self.notify(&record.id, &format!("Updated to {}", v.version), "info");
                    updated.push(record.id)
                }
                Err(Fail(code, e, _)) => {
                    tracing::warn!(plugin = %record.id, error = %e, "auto-update failed");
                    if code == "update_failed" {
                        self.notify(&record.id, &e, "error");
                    } else {
                        self.update_failed(&record.id, &v.version, &e, false);
                        self.changed(Some(&record.id), "status");
                    }
                }
            }
        }
        updated
    }
}

/// `assertInstallable`.
fn assert_installable(scope: &str) -> Result<(), Fail> {
    match scope {
        "build" => Err(err(
            "invalid_request",
            "build-scope plugins are applied by the brand build pipeline",
        )),
        "client" => Err(err(
            "invalid_request",
            "client-scope plugins are installed on the client, not the host",
        )),
        _ => Ok(()),
    }
}

/// `readManifestFromTarball` + `assertManifestMatches` + the API check.
fn check_manifest(id: &str, v: &IndexVersion, entries: &[tar::TarEntry]) -> Result<(), Fail> {
    let where_ = &v.tarball;
    let mismatch = |m: String| err("manifest_mismatch", m);
    let entry = entries
        .iter()
        .find(|e| e.path == MANIFEST_FILENAME)
        .ok_or_else(|| {
            mismatch(format!(
                "{where_}: no {MANIFEST_FILENAME} at the tarball root"
            ))
        })?;
    let manifest: Value = serde_json::from_slice(&entry.data)
        .map_err(|e| mismatch(format!("{where_}: invalid manifest JSON: {e}")))?;
    for key in ["id", "name", "version", "scope"] {
        if !manifest.get(key).is_some_and(Value::is_string) {
            return Err(mismatch(format!("{where_}: {key} is required")));
        }
    }
    let api = manifest.get("apiVersion").and_then(Value::as_u64);
    let caps = str_list(manifest.get("capabilities"));
    let mut problems = Vec::new();
    if s(&manifest, "id") != id {
        problems.push(format!("id {} != {id}", s(&manifest, "id")));
    }
    if s(&manifest, "version") != v.version {
        problems.push(format!(
            "version {} != {}",
            s(&manifest, "version"),
            v.version
        ));
    }
    if s(&manifest, "scope") != v.scope {
        problems.push(format!("scope {} != {}", s(&manifest, "scope"), v.scope));
    }
    let sorted = |c: &[String]| {
        let mut c = c.to_vec();
        c.sort();
        c
    };
    if sorted(&caps) != sorted(&v.capabilities) {
        problems.push(format!(
            "capabilities [{}] != [{}]",
            caps.join(", "),
            v.capabilities.join(", ")
        ));
    }
    if !problems.is_empty() {
        return Err(mismatch(format!(
            "{where_}: manifest does not match index: {}",
            problems.join("; ")
        )));
    }
    let issues = crate::plugins::manifest::issues(&manifest);
    match api {
        Some(a) if API_VERSIONS.contains(&a) && issues.is_empty() => Ok(()),
        Some(a) if API_VERSIONS.contains(&a) => Err(mismatch(format!(
            "{where_}: invalid manifest: {}",
            issues.join("; ")
        ))),
        Some(a) => Err(err("incompatible", format!("{id} needs plugin API v{a}"))),
        None => Err(mismatch(format!("{where_}: apiVersion is required"))),
    }
}

/// `catalogEntry` (without `installedVersion`).
fn catalog_entry(repo: &Repo, entry: &updates::IndexPlugin) -> Value {
    let mut sorted: Vec<&IndexVersion> = entry.versions.iter().collect();
    sorted.sort_by(|a, b| updates::compare(&b.version, &a.version));
    let view = |v: &IndexVersion| {
        json!({
            "version": v.version, "apiVersion": v.api_version, "scope": v.scope,
            "capabilities": v.capabilities, "compatible": API_VERSIONS.contains(&v.api_version),
            "publishedAt": v.raw.get("publishedAt").cloned().unwrap_or(Value::Null),
            "tarball": v.tarball, "sha256": v.sha256,
        })
    };
    let latest = updates::pick(&entry.versions, None);
    let meta = latest.unwrap_or(&entry.versions[0]);
    let field = |k: &str| meta.raw.get(k).cloned().unwrap_or(Value::Null);
    json!({
        "id": entry.id,
        "name": meta.raw.get("name").cloned().unwrap_or_else(|| json!(entry.id)),
        "description": field("description"), "author": field("author"),
        "homepage": field("homepage"), "category": entry.category,
        "repoUrl": repo.url, "repoName": repo.name, "tier": repo.tier,
        "latest": latest.map(view),
        "versions": sorted.into_iter().map(view).collect::<Vec<_>>(),
        "installedVersion": null,
    })
}

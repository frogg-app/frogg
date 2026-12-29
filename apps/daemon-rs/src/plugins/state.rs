//! Port of `plugins/state-store.ts`: `$FROGG_HOME/plugins/state.json` (installed plugins,
//! user repos, dev links, remote control). Serialized atomic writes; an invalid file is moved
//! aside to `state.json.corrupt-<ms>` and the store starts empty.

use crate::store::atomic::write_json_atomic;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRecord {
    pub id: String,
    pub version: String,
    /// official | brand | user
    pub tier: String,
    pub repo_url: String,
    pub granted_capabilities: Vec<String>,
    pub enabled: bool,
    pub installed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preinstalled: Option<bool>,
    /// The owner keeps it on this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserRepo {
    pub url: String,
    pub name: String,
    pub public_key: String,
    pub added_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DevLink {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginState {
    pub version: StateVersion,
    // zod's z.record keeps insertion order; a sorted map is stable and equivalent to readers.
    #[serde(default)]
    pub installed: BTreeMap<String, InstalledRecord>,
    #[serde(default)]
    pub user_repos: Vec<UserRepo>,
    #[serde(default)]
    pub dev_links: Vec<DevLink>,
    #[serde(default)]
    pub remote_control: Vec<String>,
    /// Host-owner overrides of the brand plugin policy (`plugins.policy.set`).
    #[serde(default)]
    pub owner_policy: OwnerPolicy,
}

/// `ownerPolicy`: absent keys fall back to brand defaults.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_remote_control: Option<bool>,
    /// "off" | "brand-repos" | "all"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_update: Option<String>,
}

/// `z.literal(1)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateVersion;

impl Serialize for StateVersion {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(1)
    }
}
impl<'de> Deserialize<'de> for StateVersion {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match f64::deserialize(d)? {
            v if v == 1.0 => Ok(StateVersion),
            v => Err(serde::de::Error::custom(format!(
                "expected version 1, got {v}"
            ))),
        }
    }
}

impl Default for PluginState {
    fn default() -> Self {
        Self {
            version: StateVersion,
            installed: BTreeMap::new(),
            user_repos: vec![],
            dev_links: vec![],
            remote_control: vec![],
            owner_policy: OwnerPolicy::default(),
        }
    }
}

pub struct StateStore {
    pub plugins_dir: PathBuf,
    pub file: PathBuf,
    state: Mutex<PluginState>,
}

impl StateStore {
    pub fn new(plugins_dir: &Path) -> Self {
        Self {
            plugins_dir: plugins_dir.to_path_buf(),
            file: plugins_dir.join("state.json"),
            state: Mutex::new(PluginState::default()),
        }
    }

    pub fn load(&self) -> PluginState {
        let next = match std::fs::read_to_string(&self.file) {
            Err(_) => PluginState::default(),
            Ok(text) => match serde_json::from_str::<PluginState>(&text) {
                Ok(s) => s,
                Err(e) => {
                    let ms = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let aside = PathBuf::from(format!("{}.corrupt-{ms}", self.file.display()));
                    tracing::warn!(error = %e, aside = %aside.display(), "plugins/state.json is invalid; starting empty");
                    let _ = std::fs::rename(&self.file, &aside);
                    PluginState::default()
                }
            },
        };
        *self.state.lock().unwrap() = next.clone();
        next
    }

    pub fn get(&self) -> PluginState {
        self.state.lock().unwrap().clone()
    }

    /// Applies `mutate` to a copy and persists it, serialized with other updates.
    pub fn update(&self, mutate: impl FnOnce(&mut PluginState)) -> std::io::Result<PluginState> {
        let mut guard = self.state.lock().unwrap();
        let mut next = guard.clone();
        mutate(&mut next);
        *guard = next.clone();
        let value = serde_json::to_value(&next).expect("state serializes");
        write_json_atomic(&self.file, &value)?;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        std::env::temp_dir().join(format!("frogg-pstate-{}", uuid::Uuid::new_v4()))
    }

    #[test]
    fn owner_policy_round_trips_node_shape() {
        let d = dir();
        std::fs::create_dir_all(&d).unwrap();
        let node = r#"{"version":1,"ownerPolicy":{"allowRemoteControl":false,"autoUpdate":"off"}}"#;
        std::fs::write(d.join("state.json"), node).unwrap();
        let st = StateStore::new(&d).load();
        assert_eq!(st.owner_policy.allow_remote_control, Some(false));
        assert_eq!(st.owner_policy.auto_update.as_deref(), Some("off"));
        let v = serde_json::to_value(&st).unwrap();
        assert_eq!(v["ownerPolicy"]["autoUpdate"], "off");
        let empty = serde_json::to_value(PluginState::default()).unwrap();
        assert_eq!(empty["ownerPolicy"], serde_json::json!({}));
    }

    #[test]
    fn reads_node_shape_and_round_trips() {
        let d = dir();
        std::fs::create_dir_all(&d).unwrap();
        let node = r#"{"version":1,"installed":{"a":{"id":"a","version":"1.0.0","tier":"user","repoUrl":"https://r","grantedCapabilities":["settings.store"],"enabled":true,"installedAt":"2026-01-01T00:00:00.000Z"}},"devLinks":[{"path":"/p"}]}"#;
        std::fs::write(d.join("state.json"), node).unwrap();
        let s = StateStore::new(&d);
        let st = s.load();
        assert_eq!(
            st.installed["a"].granted_capabilities,
            vec!["settings.store"]
        );
        assert!(st.user_repos.is_empty() && st.remote_control.is_empty());
        s.update(|st| st.remote_control.push("a".into())).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("state.json")).unwrap()).unwrap();
        assert_eq!(v["remoteControl"][0], "a");
        assert_eq!(v["version"], 1);
        assert!(v["installed"]["a"].get("preinstalled").is_none());
        assert_eq!(v["devLinks"][0], serde_json::json!({"path": "/p"}));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn corrupt_file_moves_aside() {
        let d = dir();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("state.json"), r#"{"version":2}"#).unwrap();
        let s = StateStore::new(&d);
        assert_eq!(s.load(), PluginState::default());
        let names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().any(|n| n.starts_with("state.json.corrupt-")),
            "{names:?}"
        );
        assert!(!d.join("state.json").exists());
        let _ = std::fs::remove_dir_all(d);
    }
}

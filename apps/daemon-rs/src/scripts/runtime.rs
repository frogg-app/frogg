//! Port of `workspace-script-runtime-store.ts`. Like the TS store this is
//! in-memory only: script state does not survive a daemon restart, because the
//! script's terminal does not either.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ScriptType {
    Script,
    Service,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Lifecycle {
    Running,
    Stopped,
}

/// `ScriptRuntimeEntry`, serialised with the TS field names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeEntry {
    pub workspace_id: String,
    pub script_name: String,
    #[serde(rename = "type")]
    pub kind: ScriptType,
    pub lifecycle: Lifecycle,
    pub terminal_id: String,
    pub exit_code: Option<i32>,
}

#[derive(Debug, Default)]
pub struct RuntimeStore {
    // workspace -> script -> entry; BTreeMap keeps listings deterministic.
    entries: BTreeMap<String, BTreeMap<String, RuntimeEntry>>,
}

impl RuntimeStore {
    pub fn get(&self, workspace_id: &str, script_name: &str) -> Option<RuntimeEntry> {
        self.entries.get(workspace_id)?.get(script_name).cloned()
    }

    pub fn set(&mut self, entry: RuntimeEntry) {
        self.entries
            .entry(entry.workspace_id.clone())
            .or_default()
            .insert(entry.script_name.clone(), entry);
    }

    pub fn remove(&mut self, workspace_id: &str, script_name: &str) {
        if let Some(scripts) = self.entries.get_mut(workspace_id) {
            scripts.remove(script_name);
            if scripts.is_empty() {
                self.entries.remove(workspace_id);
            }
        }
    }

    pub fn list_for_workspace(&self, workspace_id: &str) -> Vec<RuntimeEntry> {
        self.entries
            .get(workspace_id)
            .map(|s| s.values().cloned().collect())
            .unwrap_or_default()
    }

    pub fn remove_for_workspace(&mut self, workspace_id: &str) {
        self.entries.remove(workspace_id);
    }

    pub fn is_running(&self, workspace_id: &str, script_name: &str) -> bool {
        self.get(workspace_id, script_name)
            .is_some_and(|e| e.lifecycle == Lifecycle::Running)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(ws: &str, name: &str, lifecycle: Lifecycle) -> RuntimeEntry {
        RuntimeEntry {
            workspace_id: ws.into(),
            script_name: name.into(),
            kind: ScriptType::Service,
            lifecycle,
            terminal_id: "t1".into(),
            exit_code: None,
        }
    }

    #[test]
    fn tracks_entries_per_workspace() {
        let mut store = RuntimeStore::default();
        store.set(entry("a", "web", Lifecycle::Running));
        store.set(entry("a", "api", Lifecycle::Stopped));
        store.set(entry("b", "web", Lifecycle::Running));
        assert!(store.is_running("a", "web"));
        assert!(!store.is_running("a", "api"));
        assert_eq!(store.list_for_workspace("a").len(), 2);
        store.set(entry("a", "web", Lifecycle::Stopped));
        assert!(!store.is_running("a", "web"));
        store.remove("a", "web");
        store.remove("a", "api");
        assert!(store.list_for_workspace("a").is_empty());
        store.remove_for_workspace("b");
        assert!(store.get("b", "web").is_none());
    }

    #[test]
    fn serialises_with_the_ts_field_names() {
        let value = serde_json::to_value(entry("a", "web", Lifecycle::Running)).unwrap();
        assert_eq!(
            value,
            json!({"workspaceId":"a","scriptName":"web","type":"service",
                   "lifecycle":"running","terminalId":"t1","exitCode":null})
        );
    }
}

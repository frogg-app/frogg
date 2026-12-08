//! Plugin contributions that live outside the Plugins panel (#187): `commands` (Command
//! Center), `sessionActions` (chat header ⋯) and `composerActions` (composer toolbar). The list
//! is re-read from `plugins.get_contributions` whenever the active host comes online and on
//! every `plugins.changed` (see `views::panels::plugins::init_plugin_themes`). Invoking one calls
//! the plugin RPC method named by its id (docs/plans/plugins.md, "Contribution → RPC method").

use std::cell::Cell;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use crate::shell::toast::{Toast, ToastKind};

/// One invokable contribution.
#[derive(Debug, Clone, PartialEq)]
pub struct Contribution {
    pub plugin_id: String,
    /// Also the plugin RPC method it invokes.
    pub id: String,
    pub title: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Contributions {
    pub commands: Vec<Contribution>,
    pub session_actions: Vec<Contribution>,
    pub composer_actions: Vec<Contribution>,
}

thread_local! {
    static STORE: Cell<Option<RwSignal<Contributions>>> = const { Cell::new(None) };
}

pub fn store() -> RwSignal<Contributions> {
    if let Some(s) = STORE.with(Cell::get) {
        return s;
    }
    // Lives for the whole app: keep the root owner alive so the signal is never disposed.
    let owner = Owner::new_root(None);
    let s = owner.with(|| RwSignal::new(Contributions::default()));
    std::mem::forget(owner);
    STORE.with(|c| c.set(Some(s)));
    s
}

/// Parses a `plugins.get_contributions` payload.
pub fn parse(v: &Value) -> Contributions {
    let mut out = Contributions::default();
    for c in v["contributions"].as_array().into_iter().flatten() {
        let plugin = c["pluginId"].as_str().unwrap_or_default();
        if plugin.is_empty() {
            continue;
        }
        let list = |key: &str| -> Vec<Contribution> {
            c[key]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| {
                    let id = x["id"].as_str().filter(|s| !s.is_empty())?;
                    Some(Contribution {
                        plugin_id: plugin.to_owned(),
                        id: id.to_owned(),
                        title: x["title"].as_str().unwrap_or(id).to_owned(),
                        description: x["description"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                    })
                })
                .collect()
        };
        out.commands.extend(list("commands"));
        out.session_actions.extend(list("sessionActions"));
        out.composer_actions.extend(list("composerActions"));
    }
    out
}

/// The params each slot sends: commands `{}`, session and composer actions `{ agentId, cwd }`
/// (either null when the composer is not attached to an agent).
pub fn params(agent_id: Option<&str>, cwd: Option<&str>) -> Value {
    json!({ "agentId": agent_id, "cwd": cwd })
}

/// A short toast line for a plugin's result: a string, or `{ message }`; nothing otherwise.
pub fn result_message(v: &Value) -> Option<String> {
    v.as_str()
        .or_else(|| v["message"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(300).collect())
}

/// Invokes a contribution through `plugins.rpc.call` and toasts the outcome.
pub fn invoke(c: &Contribution, params: Value) {
    let c = c.clone();
    spawn_local(async move {
        let app = crate::state::get();
        let Some(client) = app.conn.client() else {
            app.toasts
                .push(Toast::new(ToastKind::Error, "Host is not connected"));
            return;
        };
        let res = client
            .plugins_rpc_call(&c.plugin_id, &c.id, Some(params))
            .await;
        let res = crate::views::panels::plugins::val(res).map(|v| v["result"].clone());
        let t = match res {
            Ok(v) => {
                let t = Toast::new(ToastKind::Done, c.title.clone());
                match result_message(&v) {
                    Some(m) => t.detail(m),
                    None => t.detail(format!("Ran {}", c.plugin_id)),
                }
            }
            Err(e) => Toast::new(ToastKind::Error, format!("{} failed", c.title)).detail(e),
        };
        app.toasts.push(t);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_slot_with_owner() {
        let v = json!({"contributions": [
            {"pluginId": "acme.jira", "commands": [{"id": "acme.jira.open", "title": "Open Jira", "description": "d"}],
             "sessionActions": [{"id": "acme.jira.link", "title": "Link ticket"}],
             "composerActions": [{"id": "acme.jira.insert", "title": "Insert ticket"}],
             "panels": [{"id": "p", "title": "P"}]},
            {"pluginId": "", "commands": [{"id": "x", "title": "X"}]},
            {"pluginId": "b", "commands": [{"id": "", "title": "bad"}, {"id": "b.go"}]}
        ]});
        let c = parse(&v);
        assert_eq!(c.commands.len(), 2);
        assert_eq!(c.commands[0].plugin_id, "acme.jira");
        assert_eq!(c.commands[0].description.as_deref(), Some("d"));
        assert_eq!(c.commands[1].title, "b.go");
        assert_eq!(c.session_actions[0].id, "acme.jira.link");
        assert_eq!(c.composer_actions[0].title, "Insert ticket");
        assert_eq!(parse(&json!({})), Contributions::default());
    }

    #[test]
    fn params_and_result_messages() {
        assert_eq!(params(None, None), json!({"agentId": null, "cwd": null}));
        assert_eq!(
            params(Some("a"), Some("/w")),
            json!({"agentId": "a", "cwd": "/w"})
        );
        assert_eq!(result_message(&json!("ok ")).as_deref(), Some("ok"));
        assert_eq!(
            result_message(&json!({"message": "Linked"})).as_deref(),
            Some("Linked")
        );
        assert_eq!(result_message(&json!({"n": 1})), None);
        assert_eq!(result_message(&Value::Null), None);
    }
}

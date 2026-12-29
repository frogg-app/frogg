//! Plugin contributions that live outside the Plugins panel (#187): `commands` (Command
//! Center), `sessionActions` (chat header ⋯) and `composerActions` (composer toolbar). The list
//! is re-read from `plugins.get_contributions` whenever the active host comes online and on
//! every `plugins.changed` (see `views::panels::plugins::init_plugin_themes`). Invoking one calls
//! the plugin RPC method named by its id (docs/plans/plugins.md, "Contribution → RPC method").

use std::cell::Cell;
use std::collections::HashMap;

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
    /// Questions waiting for an answer.
    pub notices: Vec<Notice>,
}

thread_local! {
    static STORE: Cell<Option<(RwSignal<Contributions>, Memo<Contributions>)>> = const { Cell::new(None) };
}

fn signals() -> (RwSignal<Contributions>, Memo<Contributions>) {
    if let Some(s) = STORE.with(Cell::get) {
        return s;
    }
    // Lives for the whole app: keep the root owner alive so the signals are never disposed.
    let owner = crate::state::app_root();
    let s = owner.with(|| {
        let host = RwSignal::new(Contributions::default());
        let all = Memo::new(move |_| {
            let mut c = host.get();
            // Client-scope plugins running on this device (#184).
            let local = crate::plugins::runtime::store()
                .with(|s| parse(&crate::plugins::runtime::contributions(s)));
            c.commands.extend(local.commands);
            c.session_actions.extend(local.session_actions);
            c.composer_actions.extend(local.composer_actions);
            c
        });
        (host, all)
    });
    std::mem::forget(owner);
    STORE.with(|c| c.set(Some(s)));
    s
}

/// The active host's contributions plus those of client plugins running on this device.
pub fn store() -> Memo<Contributions> {
    signals().1
}

/// Replaces the active host's contributions (`plugins.get_contributions`).
pub fn set_host(c: Contributions) {
    signals().0.set(c);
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
    out.notices = parse_notices(v).into_values().collect();
    out.notices
        .sort_by(|a, b| (&a.plugin_id, &a.id).cmp(&(&b.plugin_id, &b.id)));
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

/// Invokes a contribution and toasts the outcome: in this device's sandbox when its client
/// half handles the method, else through the host's `plugins.rpc.call`.
pub fn invoke(c: &Contribution, params: Value) {
    let c = c.clone();
    spawn_local(async move {
        let app = crate::state::get();
        let res =
            crate::views::panels::plugins::call_plugin(&c.plugin_id, &c.id, Some(params)).await;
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

/// `(label, method, params)`.
pub type NoticeAction = (String, String, Value);

/// A plugin's `ctx.ui.setNotice`. Its toast stays up until the plugin clears it or the person
/// closes it; the Inbox keeps it until the plugin clears it.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub plugin_id: String,
    pub id: String,
    pub title: String,
    pub detail: Option<String>,
    kind: ToastKind,
    /// The main one first.
    pub actions: Vec<NoticeAction>,
}

/// How many plugin questions wait on the active host (reactive).
pub fn waiting() -> usize {
    store().with(|c| c.notices.len())
}

/// Presses a notice's button. The plugin clears the notice once it has the answer.
pub fn answer(plugin: &str, (_, method, params): &NoticeAction) {
    let (plugin, method, params) = (plugin.to_owned(), method.clone(), params.clone());
    spawn_local(async move {
        let call = crate::views::panels::plugins::call_plugin;
        if let Err(e) = call(&plugin, &method, Some(params)).await {
            let t = Toast::new(ToastKind::Error, "That didn't work").detail(e);
            crate::state::get().toasts.push(t);
        }
    });
}

thread_local! {
    /// Notices already raised here, with their toast, by plugin and notice id.
    static NOTICES: std::cell::RefCell<HashMap<(String, String), (Notice, u64)>> = Default::default();
}

fn parse_notices(v: &Value) -> HashMap<(String, String), Notice> {
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let mut out = HashMap::new();
    for c in v["contributions"].as_array().into_iter().flatten() {
        let Some(plugin) = text(&c["pluginId"]) else {
            continue;
        };
        for n in c["notices"].as_array().into_iter().flatten() {
            let (Some(id), Some(title)) = (text(&n["id"]), text(&n["title"])) else {
                continue;
            };
            let actions = n["actions"].as_array().into_iter().flatten();
            let actions: Vec<_> = actions
                .filter_map(|a| {
                    Some((text(&a["label"])?, text(&a["method"])?, a["params"].clone()))
                })
                .take(2)
                .collect();
            let kind = match n["level"].as_str() {
                Some("error") => ToastKind::Error,
                _ if !actions.is_empty() => ToastKind::Needs,
                Some("success") => ToastKind::Ok,
                _ => ToastKind::Info,
            };
            let notice = Notice {
                plugin_id: plugin.clone(),
                id: id.clone(),
                title,
                detail: text(&n["detail"]),
                kind,
                actions,
            };
            out.insert((plugin.clone(), id), notice);
        }
    }
    out
}

/// Raises new notices from a `plugins.get_contributions` payload and takes down cleared ones, so
/// an answer given in one app removes the question from the others.
pub fn sync_notices(v: &Value) {
    let toasts = crate::state::get().toasts;
    let mut now = parse_notices(v);
    NOTICES.with_borrow_mut(|shown| {
        shown.retain(|key, (notice, toast)| {
            if now.get(key) == Some(notice) {
                now.remove(key);
                return true;
            }
            toasts.dismiss(*toast);
            false
        });
        for (key, n) in now {
            let run = |a: &NoticeAction| {
                let (plugin, a) = (n.plugin_id.clone(), a.clone());
                move || answer(&plugin, &a)
            };
            // The plugin clears the notice once it has the answer, so a failed press can be retried.
            let mut t = Toast::new(n.kind, n.title.clone())
                .sticky()
                .keep_on_action();
            if let Some(d) = &n.detail {
                t = t.detail(d.clone());
            }
            if let Some(a) = n.actions.first() {
                t = t.action(a.0.clone(), run(a));
            }
            if let Some(a) = n.actions.get(1) {
                t = t.secondary(a.0.clone(), run(a));
            }
            let id = toasts.push(t);
            shown.insert(key, (n, id));
        }
    });
}

/// `ctx.ui.notify`: a passing toast.
pub fn notify(payload: &Value) {
    let Some(message) = payload["message"].as_str().filter(|m| !m.is_empty()) else {
        return;
    };
    let kind = match payload["level"].as_str() {
        Some("error") => ToastKind::Error,
        Some("warning") => ToastKind::Needs,
        Some("success") => ToastKind::Ok,
        _ => ToastKind::Info,
    };
    crate::state::get().toasts.push(Toast::new(kind, message));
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
    fn notices_keep_two_actions_and_skip_unusable_ones() {
        let v = json!({"contributions": [{"pluginId": "frogg.workers", "notices": [
            {"id": "a", "title": "New computer", "level": "info", "actions": [
                {"label": "Approve", "method": "approve", "params": {"code": "x"}},
                {"label": "Reject", "method": "reject"}, {"label": "More", "method": "more"}]},
            {"id": "b", "level": "info", "actions": []},
        ]}, {"pluginId": "old.host"}]});
        let all = parse_notices(&v);
        assert_eq!(all.len(), 1);
        let n = &all[&("frogg.workers".to_owned(), "a".to_owned())];
        assert_eq!(n.kind, ToastKind::Needs);
        assert_eq!(n.actions.len(), 2);
        assert_eq!(n.actions[0].2, json!({"code": "x"}));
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

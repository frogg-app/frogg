//! Which tabs a plugin's page has and in what order (`contributes.tabs` in its manifest). A
//! plugin places its panels and commands on tabs of its own, and orders them among its views and
//! the built-in tabs. What it leaves out follows in the usual order, so no built-in tab can be
//! hidden, and panels and commands on no tab stay under Panels & commands.

use serde_json::{json, Value};

use super::plugins::{s, strings};
use crate::state::plugin_contrib::{self, Contribution};

/// `(id, title)` in order.
pub(super) type Tabs = Vec<(String, String)>;

/// Prefixes of a plugin's tab ids, so none can take the place of a built-in tab.
pub(super) const VIEW_TAB: &str = "view:";
pub(super) const OWN_TAB: &str = "tab:";
/// The built-in tab with the panels and commands placed on no other.
pub(super) const PANELS_TAB: &str = "panels";

/// One `contributes.tabs` entry.
#[derive(Clone, PartialEq)]
enum Entry {
    /// A built-in tab or `view:<id>`.
    Known(String),
    Own {
        id: String,
        title: String,
        panels: Vec<String>,
        commands: Vec<String>,
    },
}

/// The parts of a plugin's contributions its page is made of. Without its badges: those change
/// often and must not redraw a form in use.
#[derive(Clone, PartialEq)]
pub(super) struct Declared {
    views: Tabs,
    panels: Tabs,
    commands: Vec<Contribution>,
    actions: Vec<Contribution>,
    tabs: Vec<Entry>,
}

/// What a tab of panels and commands shows.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Content {
    pub panels: Tabs,
    pub commands: Vec<Contribution>,
    pub actions: Vec<Contribution>,
}

impl Content {
    pub fn is_empty(&self) -> bool {
        self.panels.is_empty() && self.commands.is_empty() && self.actions.is_empty()
    }
}

fn entry(v: &Value) -> Option<Entry> {
    if let Some(known) = v.as_str() {
        return Some(Entry::Known(known.to_owned()));
    }
    let id = v["id"].as_str()?;
    Some(Entry::Own {
        id: format!("{OWN_TAB}{id}"),
        title: v["title"].as_str().unwrap_or(id).to_owned(),
        panels: strings(&v["panels"]),
        commands: strings(&v["commands"]),
    })
}

impl Declared {
    /// `c` is a manifest's `contributes`, or the host's answer about the plugin.
    pub fn of(plugin_id: &str, c: &Value) -> Self {
        let list = |key: &str| c[key].as_array().into_iter().flatten();
        let titled = |key: &str| list(key).map(|v| (s(v, "id"), s(v, "title"))).collect();
        let invokable = plugin_contrib::parse(&json!({ "contributions": [{
            "pluginId": plugin_id,
            "commands": c["commands"],
            "sessionActions": c["sessionActions"],
        }] }));
        Declared {
            views: titled("views"),
            panels: titled("panels"),
            commands: invokable.commands,
            actions: invokable.session_actions,
            tabs: list("tabs").filter_map(entry).collect(),
        }
    }

    /// The plugin's views, its own tabs and `built_in`, in the order the plugin asks for.
    pub fn arrange(&self, built_in: Tabs) -> Tabs {
        let views = self.views.iter();
        let mut rest: Tabs = views
            .map(|(id, title)| (format!("{VIEW_TAB}{id}"), title.clone()))
            .chain(built_in)
            .collect();
        let mut out = Tabs::new();
        for e in &self.tabs {
            match e {
                Entry::Known(id) => {
                    if let Some(i) = rest.iter().position(|(r, _)| r == id) {
                        out.push(rest.remove(i));
                    }
                }
                Entry::Own { id, title, .. } => {
                    if !out.iter().any(|(o, _)| o == id) {
                        out.push((id.clone(), title.clone()));
                    }
                }
            }
        }
        out.extend(rest);
        out
    }

    /// The tab to show: the one asked for while it exists, else the first if the plugin orders
    /// its tabs or has a view, else Overview.
    pub fn pick(&self, asked: &str, tabs: &Tabs) -> String {
        if tabs.iter().any(|(id, _)| id == asked) {
            return asked.to_owned();
        }
        // "Open panels" when the plugin put them all on tabs of its own.
        let with_panels = self.tabs.iter().find_map(|e| match e {
            Entry::Own { id, panels, .. } if !panels.is_empty() => Some(id.clone()),
            _ => None,
        });
        if let Some(id) = with_panels.filter(|_| asked == PANELS_TAB) {
            return id;
        }
        tabs.first()
            .filter(|(id, _)| !self.tabs.is_empty() || id.starts_with(VIEW_TAB))
            .map_or_else(|| "overview".to_owned(), |(id, _)| id.clone())
    }

    /// What `tab` shows: one of the plugin's own, or [`PANELS_TAB`] for what those leave over.
    pub fn content(&self, tab: &str) -> Content {
        if tab == PANELS_TAB {
            let placed = |id: &str, on: fn(&Entry) -> &[String]| {
                self.tabs.iter().any(|e| on(e).iter().any(|p| p == id))
            };
            let loose = |list: &[Contribution]| -> Vec<Contribution> {
                let list = list.iter().filter(|c| !placed(&c.id, Entry::commands));
                list.cloned().collect()
            };
            let panels = self.panels.iter();
            return Content {
                panels: panels
                    .filter(|(id, _)| !placed(id, Entry::panels))
                    .cloned()
                    .collect(),
                commands: loose(&self.commands),
                actions: loose(&self.actions),
            };
        }
        let own = |e: &&Entry| matches!(e, Entry::Own { id, .. } if id == tab);
        let Some(e) = self.tabs.iter().find(own) else {
            return Content::default();
        };
        let named = |list: &[Contribution]| -> Vec<Contribution> {
            let ids = e.commands().iter();
            ids.filter_map(|id| list.iter().find(|c| c.id == *id).cloned())
                .collect()
        };
        let panels = e.panels().iter();
        Content {
            panels: panels
                .filter_map(|id| self.panels.iter().find(|(p, _)| p == id).cloned())
                .collect(),
            commands: named(&self.commands),
            actions: named(&self.actions),
        }
    }
}

impl Entry {
    fn panels(&self) -> &[String] {
        match self {
            Entry::Own { panels, .. } => panels,
            Entry::Known(_) => &[],
        }
    }
    fn commands(&self) -> &[String] {
        match self {
            Entry::Own { commands, .. } => commands,
            Entry::Known(_) => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn built_in() -> Tabs {
        ["overview", "settings", "panels", "danger"]
            .map(|id| (id.to_owned(), id.to_uppercase()))
            .to_vec()
    }

    fn ids(tabs: &Tabs) -> Vec<&str> {
        tabs.iter().map(|(id, _)| id.as_str()).collect()
    }

    fn workers(tabs: Value) -> Declared {
        Declared::of(
            "frogg.workers",
            &json!({
                "panels": [{ "id": "computers", "title": "Computers" }, { "id": "add", "title": "Add" }],
                "commands": [{ "id": "status", "title": "Status" }],
                "sessionActions": [{ "id": "lend", "title": "Lend" }],
                "tabs": tabs,
            }),
        )
    }

    #[test]
    fn without_tabs_opens_on_the_first_view() {
        let d = Declared::of(
            "a.b",
            &json!({ "views": [{ "id": "main", "title": "Main" }, { "id": "overview", "title": "Second" }] }),
        );
        let tabs = d.arrange(built_in());
        assert_eq!(ids(&tabs)[..3], ["view:main", "view:overview", "overview"]);
        assert_eq!(d.pick("", &tabs), "view:main");
        assert_eq!(d.pick("overview", &tabs), "overview");
        assert_eq!(d.pick("view:overview", &tabs), "view:overview");
        assert_eq!(d.pick("view:gone", &tabs), "view:main");
        let none = Declared::of("a.b", &Value::Null);
        assert_eq!(none.arrange(built_in()), built_in());
        assert_eq!(none.pick("", &built_in()), "overview");
        assert_eq!(none.pick("view:main", &built_in()), "overview");
    }

    #[test]
    fn tabs_come_in_the_declared_order_and_none_is_lost() {
        let d = workers(json!([
            { "id": "computers", "title": "Computers", "panels": ["computers"] },
            "settings", "logs", "settings",
            { "id": "overview", "title": "Add", "panels": ["add"] },
        ]));
        let tabs = d.arrange(built_in());
        assert_eq!(
            ids(&tabs),
            [
                "tab:computers",
                "settings",
                "tab:overview",
                "overview",
                "panels",
                "danger"
            ]
        );
        assert_eq!(d.pick("", &tabs), "tab:computers");
        assert_eq!(d.pick("danger", &tabs), "danger");
        // A built-in tab may come first too.
        let d = workers(json!(["settings"]));
        assert_eq!(d.pick("", &d.arrange(built_in())), "settings");
    }

    #[test]
    fn what_is_on_no_tab_stays_under_panels_and_commands() {
        let d = workers(json!([
            { "id": "t", "title": "T", "panels": ["add", "gone"], "commands": ["lend"] },
        ]));
        let own = d.content("tab:t");
        assert_eq!(ids(&own.panels), ["add"]);
        assert_eq!((own.commands.len(), own.actions.len()), (0, 1));
        let left = d.content(PANELS_TAB);
        assert_eq!(ids(&left.panels), ["computers"]);
        assert_eq!((left.commands.len(), left.actions.len()), (1, 0));

        let all = workers(json!([{
            "id": "t", "title": "T", "panels": ["computers", "add"], "commands": ["status", "lend"],
        }]));
        assert!(all.content(PANELS_TAB).is_empty());
        let mut tabs = all.arrange(built_in());
        tabs.retain(|(id, _)| id != PANELS_TAB);
        assert_eq!(all.pick(PANELS_TAB, &tabs), "tab:t");
    }
}

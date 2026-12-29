//! The tool list the rail, phone tabs and palette share (ui-next `Rail.tsx` `TOOLS`).

use leptos::prelude::*;

use crate::components::Ico;
use crate::state::{AppState, Tool};

#[derive(Debug, Clone, Copy)]
pub struct ToolMeta {
    pub id: Tool,
    pub icon: Ico,
    pub label: &'static str,
    pub group: usize,
}

pub const TOOLS: [ToolMeta; 16] = [
    ToolMeta {
        id: Tool::Projects,
        icon: Ico::FolderOpen,
        label: "Projects",
        group: 0,
    },
    ToolMeta {
        id: Tool::Sessions,
        icon: Ico::Layers,
        label: "Sessions",
        group: 0,
    },
    ToolMeta {
        id: Tool::Search,
        icon: Ico::Search,
        label: "Search",
        group: 0,
    },
    ToolMeta {
        id: Tool::Files,
        icon: Ico::Files,
        label: "Files",
        group: 0,
    },
    ToolMeta {
        id: Tool::Scm,
        icon: Ico::FolderGit2,
        label: "Source control",
        group: 0,
    },
    ToolMeta {
        id: Tool::Prs,
        icon: Ico::GitPullRequest,
        label: "PRs & CI",
        group: 0,
    },
    ToolMeta {
        id: Tool::Terminals,
        icon: Ico::SquareTerminal,
        label: "Terminals",
        group: 0,
    },
    ToolMeta {
        id: Tool::Tasks,
        icon: Ico::ListChecks,
        label: "Tasks",
        group: 0,
    },
    ToolMeta {
        id: Tool::Archive,
        icon: Ico::Archive,
        label: "Archive",
        group: 1,
    },
    ToolMeta {
        id: Tool::Hosts,
        icon: Ico::Server,
        label: "Hosts",
        group: 1,
    },
    ToolMeta {
        id: Tool::Usage,
        icon: Ico::CircleGauge,
        label: "Usage",
        group: 1,
    },
    ToolMeta {
        id: Tool::Storage,
        icon: Ico::HardDrive,
        label: "Storage",
        group: 1,
    },
    ToolMeta {
        id: Tool::Plugins,
        icon: Ico::Puzzle,
        label: "Plugins",
        group: 1,
    },
    ToolMeta {
        id: Tool::Inbox,
        icon: Ico::Bell,
        label: "Inbox",
        group: 2,
    },
    ToolMeta {
        id: Tool::Companion,
        icon: Ico::Bot,
        label: "Companion",
        group: 2,
    },
    ToolMeta {
        id: Tool::Settings,
        icon: Ico::Settings,
        label: "Settings",
        group: 2,
    },
];

pub const GROUP_NAMES: [&str; 3] = ["Work", "Host", "App"];
const GROUP_KEYS: [&str; 3] = ["group.work", "group.host", "group.app"];

/// A tool's string key (`tool.<id>`); its English value is `label`.
pub fn key(tool: Tool) -> &'static str {
    match tool {
        Tool::Projects => "tool.projects",
        Tool::Sessions => "tool.sessions",
        Tool::Search => "tool.search",
        Tool::Files => "tool.files",
        Tool::Scm => "tool.scm",
        Tool::Prs => "tool.prs",
        Tool::Terminals => "tool.terminals",
        Tool::Tasks => "tool.tasks",
        Tool::Archive => "tool.archive",
        Tool::Hosts => "tool.hosts",
        Tool::Usage => "tool.usage",
        Tool::Storage => "tool.storage",
        Tool::Plugins => "tool.plugins",
        Tool::Inbox => "tool.inbox",
        Tool::Companion => "tool.companion",
        Tool::Settings => "tool.settings",
    }
}

/// A tool's name in the interface language (reactive).
pub fn name(tool: Tool) -> &'static str {
    crate::i18n::t(key(tool))
}

/// A rail group's name in the interface language (reactive).
pub fn group_name(g: usize) -> &'static str {
    crate::i18n::t(GROUP_KEYS[g.min(2)])
}

pub fn meta(tool: Tool) -> ToolMeta {
    TOOLS
        .iter()
        .copied()
        .find(|t| t.id == tool)
        .unwrap_or(TOOLS[0])
}

/// Whether a tool is offered (reactive). The Companion is a plugin feature: shown only when the
/// host's server_info says it runs it and this device hasn't turned it off. Terminals listed
/// among sessions replace the tool.
pub fn shown(app: &AppState, tool: Tool) -> bool {
    match tool {
        Tool::Terminals => !app.prefs.flag("sessionsWithTerminals"),
        Tool::Companion => app.prefs.flag("companion") && crate::state::config::companion_gate(),
        Tool::Storage => crate::state::disk::available(),
        _ => true,
    }
}

/// Tools by group without the ones this host doesn't offer (reactive).
/// Ordered as set in Settings → Appearance, without the tools this device hid.
pub fn shown_groups(app: &AppState) -> [Vec<ToolMeta>; 3] {
    let order: Vec<String> = app.prefs.get("railOrder");
    let hidden: Vec<String> = app.prefs.get("railHidden");
    let mut out = arrange(&order, &hidden);
    for g in &mut out {
        g.retain(|t| shown(app, t.id));
    }
    out
}

/// Whether the rail can hide a tool. Settings always stays so the choice can be undone.
pub fn hideable(tool: Tool) -> bool {
    tool != Tool::Settings
}

/// Every tool by group, ordered by `order` (tool ids; unknown ids ignored, unlisted tools after
/// the listed ones in their default order) and without the `hidden` ones.
pub fn arrange(order: &[String], hidden: &[String]) -> [Vec<ToolMeta>; 3] {
    let rank = |t: &ToolMeta| {
        let i = TOOLS.iter().position(|x| x.id == t.id).unwrap_or(0);
        order
            .iter()
            .position(|o| o == t.id.id())
            .unwrap_or(TOOLS.len() + i)
    };
    let mut all = TOOLS.to_vec();
    all.sort_by_key(rank);
    let mut out: [Vec<ToolMeta>; 3] = Default::default();
    for t in all {
        if hideable(t.id) && hidden.iter().any(|h| h == t.id.id()) {
            continue;
        }
        out[t.group].push(t);
    }
    out
}

/// The full order with `tool` moved one place up (`delta < 0`) or down within its group. The
/// result lists every tool id.
pub fn move_in_order(order: &[String], tool: Tool, delta: i32) -> Vec<String> {
    let mut groups: Vec<Vec<Tool>> = arrange(order, &[])
        .iter()
        .map(|g| g.iter().map(|t| t.id).collect())
        .collect();
    let g = &mut groups[meta(tool).group];
    if let Some(i) = g.iter().position(|t| *t == tool) {
        let j = i as i32 + delta;
        if j >= 0 && (j as usize) < g.len() {
            g.swap(i, j as usize);
        }
    }
    groups
        .into_iter()
        .flatten()
        .map(|t| t.id().to_owned())
        .collect()
}

/// Rail / tab badges per the `railBadge` pref: "attention" counts sessions needing you (and
/// needs + unread failures on the inbox), "unread" counts every unread session, "none" shows nothing.
/// Sessions a plugin started and the list hides count on Plugins instead of Sessions, failed ones
/// included; the inbox has them all. Questions from plugins count on both.
pub fn badge(app: &AppState, tool: Tool) -> Option<usize> {
    use crate::state::plugin_sessions;
    if !matches!(tool, Tool::Sessions | Tool::Inbox | Tool::Plugins) {
        return None;
    }
    let mode = app.prefs.text("railBadge");
    let host = app.active_host();
    let host = host.as_deref();
    let n = match mode.as_str() {
        "none" => 0,
        "unread" => {
            let unread = |v: Vec<crate::state::Session>| {
                v.iter()
                    .filter(|s| s.agent.requires_attention == Some(true))
                    .count()
            };
            match tool {
                Tool::Sessions => unread(plugin_sessions::listed(host)),
                Tool::Inbox => unread(app.sessions()),
                _ => unread(app.sessions()) - unread(plugin_sessions::listed(host)),
            }
        }
        _ => match tool {
            Tool::Sessions => app.agents.listed_buckets(host).needs,
            Tool::Inbox => app.agents.buckets(host).waiting,
            _ => app.agents.buckets(host).waiting - app.agents.listed_buckets(host).waiting,
        },
    };
    // Questions from plugins always wait for a person, whichever sessions are counted.
    let asked = match tool {
        Tool::Inbox | Tool::Plugins if mode != "none" => crate::state::plugin_contrib::waiting(),
        _ => 0,
    };
    (n + asked > 0).then_some(n + asked)
}

/// The ring turning around the Plugins icon while a plugin's session works; nothing on other
/// tools. Goes in a positioned box centred on the icon.
pub fn work_ring(tool: Tool) -> Option<impl IntoView> {
    (tool == Tool::Plugins).then(|| {
        let on = Memo::new(|_| crate::state::plugin_sessions::any_working());
        view! { <span class="work-ring" class:on=move || on.get() aria-hidden="true"></span> }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(g: &[ToolMeta]) -> Vec<&'static str> {
        g.iter().map(|t| t.id.id()).collect()
    }

    #[test]
    fn default_order_matches_tools() {
        let g = arrange(&[], &[]);
        assert_eq!(g[0].len() + g[1].len() + g[2].len(), TOOLS.len());
        assert_eq!(ids(&g[2]), ["inbox", "companion", "settings"]);
    }

    #[test]
    fn hides_but_never_settings() {
        let hidden = vec!["files".to_owned(), "settings".to_owned(), "nope".to_owned()];
        let g = arrange(&[], &hidden);
        assert!(!ids(&g[0]).contains(&"files"));
        assert!(ids(&g[2]).contains(&"settings"));
    }

    #[test]
    fn order_applies_within_groups() {
        let order = vec!["usage".to_owned(), "tasks".to_owned(), "bogus".to_owned()];
        let g = arrange(&order, &[]);
        assert_eq!(g[0][0].id, Tool::Tasks);
        assert_eq!(g[0][1].id, Tool::Projects);
        assert_eq!(g[1][0].id, Tool::Usage);
        assert_eq!(g[1][1].id, Tool::Archive);
    }

    #[test]
    fn moves_stay_in_group_and_clamp() {
        let o = move_in_order(&[], Tool::Search, -1);
        assert_eq!(&o[..3], ["projects", "search", "sessions"]);
        let top = move_in_order(&o, Tool::Search, -1);
        assert_eq!(&top[..3], ["search", "projects", "sessions"]);
        assert_eq!(move_in_order(&top, Tool::Search, -1), top);
        let g = arrange(&move_in_order(&[], Tool::Tasks, 1), &[]);
        assert_eq!(g[0].last().unwrap().id, Tool::Tasks);
        assert_eq!(g[1][0].id, Tool::Archive);
        let o4 = move_in_order(&[], Tool::Archive, 1);
        assert_eq!(arrange(&o4, &[])[1][1].id, Tool::Archive);
    }
}

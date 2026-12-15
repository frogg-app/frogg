//! Settings → Permission modes applied to the pickers: maps each provider's mode ids onto the
//! shared vocabulary (plan / ask / edits / auto / unattended), picks the default for new
//! sessions, hides Unattended when it isn't allowed, and drives ⇧Tab cycling.

use super::Prefs;

/// The shared mode a provider mode id (or its label) stands for.
pub fn classify(id: &str, label: &str) -> Option<&'static str> {
    let k = format!("{} {}", id, label).to_ascii_lowercase();
    let has = |s: &str| k.contains(s);
    if has("plan") {
        Some("plan")
    } else if has("bypass")
        || has("full-access")
        || has("full access")
        || has("yolo")
        || has("allow all")
        || has("allow-all")
        || has("dangerous")
        || has("unattended")
    {
        Some("unattended")
    } else if has("acceptedits")
        || has("accept edits")
        || has("accept file")
        || has("auto-edit")
        || has("auto edit")
        || has("auto-review")
        || has("build")
    {
        Some("edits")
    } else if has("auto") {
        Some("auto")
    } else if has("default")
        || has("ask")
        || has("read-only")
        || has("read only")
        || has("untrusted")
        || has("agent")
    {
        Some("ask")
    } else {
        None
    }
}

/// Whether a provider mode may be offered, given Allow Unattended and worktrees-only.
pub fn allowed(prefs: Prefs, id: &str, label: &str, worktree: bool) -> bool {
    if classify(id, label) != Some("unattended") {
        return true;
    }
    prefs.flag("allowUnattended") && (worktree || !prefs.flag("unattendedWorktreesOnly"))
}

/// The provider mode a new session starts in: the one matching Settings' default, if offered.
pub fn default_id<'a>(
    prefs: Prefs,
    modes: impl IntoIterator<Item = (&'a str, &'a str)>,
    worktree: bool,
) -> Option<String> {
    let want = prefs.text("defaultMode");
    modes
        .into_iter()
        .filter(|(id, l)| allowed(prefs, id, l, worktree))
        .find(|(id, l)| classify(id, l) == Some(want.as_str()))
        .map(|(id, _)| id.to_owned())
}

/// The mode ⇧Tab moves to from `current`. "safe" cycles Plan → Ask → Auto-edit only.
pub fn cycle<'a>(
    prefs: Prefs,
    modes: impl IntoIterator<Item = (&'a str, &'a str)>,
    current: &str,
    worktree: bool,
) -> Option<String> {
    let safe = prefs.text("shiftTab") != "all";
    let ring: Vec<&str> = modes
        .into_iter()
        .filter(|(id, l)| allowed(prefs, id, l, worktree))
        .filter(|(id, l)| !safe || matches!(classify(id, l), Some("plan" | "ask" | "edits")))
        .map(|(id, _)| id)
        .collect();
    if ring.is_empty() {
        return None;
    }
    let next = match ring.iter().position(|id| *id == current) {
        Some(i) => ring[(i + 1) % ring.len()],
        None => ring[0],
    };
    (next != current).then(|| next.to_owned())
}

/// A live session counts as a worktree when its cwd is under a `worktrees` directory.
pub fn in_worktree(cwd: &str) -> bool {
    cwd.replace('\\', "/").contains("/worktrees/")
}

/// `availableModes` of a live agent as `(id, label)` pairs.
pub fn pairs(list: &[serde_json::Value]) -> Vec<(String, String)> {
    list.iter()
        .filter_map(|m| {
            let id = m.get("id")?.as_str()?.to_owned();
            let label = m
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or(&id)
                .to_owned();
            Some((id, label))
        })
        .collect()
}

/// ⇧Tab in a session's composer: moves the agent to the next mode in the cycle.
pub fn cycle_agent(agent_id: &str) {
    use leptos::prelude::*;
    let app = super::get();
    let Some(host) = app.hosts.active_id.get_untracked() else {
        return;
    };
    let Some(agent) = app.agents.by_host.with_untracked(|m| {
        m.get(&host)
            .and_then(|s| s.get(agent_id))
            .map(|s| s.agent.clone())
    }) else {
        return;
    };
    let Some(list) = agent.raw.get("availableModes").and_then(|v| v.as_array()) else {
        return;
    };
    let p = pairs(list);
    let current = agent
        .raw
        .get("currentModeId")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let Some(next) = cycle(
        app.prefs,
        p.iter().map(|(a, b)| (a.as_str(), b.as_str())),
        current,
        in_worktree(&agent.cwd),
    ) else {
        return;
    };
    let Some(c) = app.conn.client() else {
        return;
    };
    let id = agent_id.to_owned();
    leptos::task::spawn_local(async move {
        if let Err(e) = c.set_agent_mode(&id, &next).await {
            super::get().toasts.push(crate::shell::toast::Toast::new(
                crate::shell::toast::ToastKind::Error,
                format!("Could not change mode: {e}"),
            ));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::classify;

    #[test]
    fn classifies_provider_modes() {
        assert_eq!(classify("plan", "Plan Mode"), Some("plan"));
        assert_eq!(classify("default", "Always Ask"), Some("ask"));
        assert_eq!(classify("acceptEdits", "Accept File Edits"), Some("edits"));
        assert_eq!(classify("bypassPermissions", "Bypass"), Some("unattended"));
        assert_eq!(classify("full-access", "Full Access"), Some("unattended"));
        assert_eq!(classify("auto", "Auto mode"), Some("auto"));
        assert_eq!(classify("read-only", "Read Only"), Some("ask"));
    }
}

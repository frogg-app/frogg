//! The settings search index: one entry per settings row, so search and the command palette can
//! jump straight to a control (#138).
//!
//! Extending: add an `e(..)` (or `t(..)` for a boolean device pref) line under the page's block in
//! [`ENTRIES`]. `label` must equal the `<Row label=..>` text on that page: the jump finds the row
//! by its `data-set-row` attribute, which `kit::Row` sets from its label. A new page needs a
//! `Page` in `super::PAGES` first; its title is searchable without any entries. Pages hidden on a
//! device (`available`) drop their rows from search and the palette automatically.

use leptos::prelude::*;

use super::{available, Page, PAGES};

pub struct Entry {
    pub page: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    /// Extra search words, space separated (synonyms, the old name, the underlying key).
    pub keywords: &'static str,
    /// The boolean device pref this row toggles; such rows get a "Toggle …" palette command.
    pub pref: Option<&'static str>,
}

pub const fn e(
    page: &'static str,
    label: &'static str,
    hint: &'static str,
    keywords: &'static str,
) -> Entry {
    Entry {
        page,
        label,
        hint,
        keywords,
        pref: None,
    }
}

pub const fn t(
    page: &'static str,
    label: &'static str,
    hint: &'static str,
    pref: &'static str,
) -> Entry {
    Entry {
        page,
        label,
        hint,
        keywords: "toggle",
        pref: Some(pref),
    }
}

#[rustfmt::skip]
pub const ENTRIES: &[Entry] = &[
    // You · Profile & Devices
    e("profile", "Display name", "Shown on your messages and in @mentions", "user name identity"),
    e("profile", "Email", "Optional. Verified with a one-time code when the host can send mail", "identity verify code"),
    e("profile", "Discord", "Lets the Frogg bot attribute your Discord messages to you", "link linked identities verify"),
    e("email", "Host", "The SMTP server this host sends one-time codes through", "smtp mail email server password"),
    e("people-usage", "Usage by user", "Last sender owns the usage; shared sessions drawn apart", "usage cost tokens quota user people shared"),
    e("people-usage", "Monthly quota", "Caps a person's monthly spend", "quota limit budget user"),
    e("people-usage", "Restrict accounts", "Limit a provider account to chosen people", "white label account restrict access user"),
    e("mentions", "Quiet hours", "Mentions only land in your inbox during these hours", "notifications mention quiet hours dnd discord tag push"),
    e("mentions", "Tag me on Discord", "Ping your verified Discord account when someone @mentions you", "notifications mention discord"),
    e("my-devices", "Sign & raise", "Approve another of your devices' request for a higher level", "raise level grant request developer owner"),
    e("my-devices", "Revoke all other devices", "Signs out every other device you may manage and rotates their keys", "sign out revoke keys level developer viewer owner"),
    // You · Appearance
    e("appearance", "Density", "Row height and padding in lists and panels", "compact comfortable spacing"),
    e("appearance", "Motion", "Rail indicator, bracket and panel transitions", "animation reduced motion"),
    e("appearance", "Interface font", "", "typeface ui font"),
    e("appearance", "Code font", "Transcripts, diffs, terminals and paths", "monospace typeface"),
    e("appearance", "Text size", "Interface text", "font size zoom scale"),
    e("appearance", "Code size", "Code blocks, diffs and terminals", "font size monospace"),
    e("appearance", "Syntax colours", "Highlighting in code and diffs", "colors highlight"),
    e("appearance", "Language", "", "locale translation i18n"),
    // You · Chat & composer
    e("chat", "While the agent is working, ⏎", "", "enter send queue busy"),
    e("chat", "Tool calls", "", "transcript collapse"),
    e("chat", "Largest attachment", "Files over this are refused on this device", "upload file size limit cap mb"),
    t("chat", "Expand reasoning", "", "expandReasoning"),
    t("chat", "Sender in solo chats", "Show the device each message came from", "senderInSolo"),
    e("chat", "Times", "When each message was sent, and each step of a turn", "timestamps time hover date clock"),
    e("chat", "Time format", "", "timestamps 12 24 hour clock am pm"),
    e("chat", "Service URLs", "", "links open"),
    e("chat", "Pull requests open in", "", "pr links browser"),
    t("lists", "Show hidden folders in pickers", "", "hiddenFolders"),
    t("lists", "Offer to remove merged workspaces", "A toast offers Remove or Keep when a workspace's PR merges", "offerRemoveAfterMerge"),
    t("lists", "All hosts", "Projects and sessions from every connected host in one list", "allHosts"),
    // You · Files, editor & terminal
    t("files", "Branch graph column", "This branch's commits on their own lane", "scmGraph"),
    t("files", "Commit hash column", "", "scmSha"),
    t("files", "Author column", "", "scmAuthor"),
    t("files", "Age column", "", "scmDate"),
    t("files", "Compact rows", "", "scmCompact"),
    t("files", "Show the base branch under the branch", "Its newest commits, to show where the branch forked", "scmBaseCommits"),
    t("files", "Stashes", "", "scmStashes"),
    e("files", "Scrollback", "Terminal lines kept", "terminal history buffer"),
    t("files", "Copy on select", "", "copyOnSelect"),
    t("lists", "List terminals from every host", "Off: the Terminals panel lists only the active host's terminals", "terminalsAllHosts"),
    t("lists", "Show terminals in the Sessions list", "Lists each host's terminals under its sessions", "sessionsWithTerminals"),
    // You · Notifications & inbox
    e("notify", "Keep notifications for", "Everything lands in the Inbox first", "inbox retention"),
    e("notify", "Badge the rail with", "", "unread count badge"),
    e("notify", "Show toasts for", "Hovering a toast holds it", "popup toast"),
    e("notify", "OS notifications", "Desktop and push alerts while Frogg isn't focused", "push desktop alerts"),
    t("notify", "Play sound", "", "playSound"),
    t("notify", "Plugin sessions", "OS alerts when a session a plugin started needs you, fails or finishes", "notifyPluginSessions"),
    e("notify", "Quiet hours", "Hold desktop and push; Inbox still records", "do not disturb dnd"),
    // You · Voice & Companion
    t("voice", "Dictation", "A mic in the composer; the host transcribes what you say", "dictation"),
    t("voice", "Send after dictation", "Sends the message as soon as it is transcribed", "dictationAutoSend"),
    e("voice", "Enable Companion", "A host companion that tracks your sessions' topics and tasks", "voice assistant"),
    e("voice", "Conversation model", "", "voice model"),
    // Agents · Providers & models
    e("providers", "Update provider CLIs automatically", "The host installs new releases of the providers it can update", "auto update claude codex"),
    e("providers", "Check for new versions", "", "provider update"),
    // Agents · Accounts
    e("accounts", "Export bundle", "Contains credentials in plain text", "move accounts hosts backup"),
    e("accounts", "Import bundle", "", "move accounts hosts restore"),
    // Agents · Permission modes
    e("modes", "New sessions start in", "", "default permission mode"),
    t("modes", "Allow Unattended", "Off hides it from the picker on every client", "allowUnattended"),
    t("modes", "Unattended only in worktrees", "Never on Local isolation", "unattendedWorktreesOnly"),
    e("modes", "⇧Tab cycles", "", "shift tab cycle modes"),
    // Agents · Usage & limits
    t("usage", "Refresh on a timer", "The usage endpoint rate-limits", "meterTimer"),
    t("usage", "Refresh on hover", "Pointer over the usage panel", "meterHover"),
    t("usage", "Refresh after a reply", "When a session finishes a turn", "meterAfterReply"),
    e("usage", "Warning at", "", "meter threshold"),
    e("usage", "Critical at", "", "meter threshold"),
    t("usage", "Animate changes", "", "meterAnimate"),
    e("usage", "Auto-resume countdown", "Shown in the composer; cancel any time", "limit resume"),
    // Agents · Context & clean cut
    e("context", "Before resuming after a usage limit", "", "clean cut"),
    e("context", "Before resuming after a restart", "", "clean cut"),
    e("context", "Idle threshold", "Empty uses the provider’s cache lifetime", "cache clean cut"),
    e("context", "Summary model", "", "clean cut summarise"),
    e("context", "Warn when sending re-bills cached context", "Cache expired warning with a Clean cut button", "stale cache tokens"),
    e("context", "Context limit", "A turn that finishes past it is followed by a clean cut", "autocompact compaction tokens full"),
    e("context", "Who compacts a full context", "Frogg’s clean cut or the provider’s own autocompact", "auto compact claude"),
    // Agents · Tools, skills & prompts
    e("tools", "Enable Frogg tools", "Lets agents create worktrees, start agents and schedule work (MCP)", "mcp"),
    e("tools", "Browser tools", "Agents can drive browser tabs", "mcp browser"),
    e("tools", "Terminal agent hooks", "Installs hooks so terminal agents report status", "hooks"),
    // Host · Overview & connections
    e("overview", "Name", "Shown on this device only", "host name rename"),
    e("connections", "Relay", "Reach this host from anywhere, end-to-end encrypted", "remote e2ee"),
    e("overview", "Remove host", "", "delete forget host"),
    e("connections", "Open Frogg in a browser", "Use Frogg from a browser, with nothing to install", "web client server start with the daemon"),
    e("connections", "Who can open it", "", "web client interface listen network"),
    e("connections", "Password", "Browsers sign in with it", "web client login sign in"),
    // Host · Devices & access
    e("devices", "Owner", "Everything, including pairing and security", "roles access"),
    e("devices", "Operator", "Drive sessions, approve, run terminals", "roles access"),
    e("devices", "Viewer", "Read-only", "roles access"),
    // Host · Security
    e("security", "Listen address", "Set in config.json; takes effect after a restart", "network bind"),
    e("security", "Daemon password", "", "password auth"),
    // Host · Claude connector
    e("connector", "Allow Claude to connect", "Turning it off disconnects every client", "mcp remote duet claude.ai"),
    e("connector", "Connector URL", "Paste into Claude: Settings → Connectors → Add custom connector", "mcp oauth"),
    // Host · Automation
    e("automation", "Archive sessions when their PR merges", "The worktree is kept; the session leaves the list", "auto archive merged"),
    e("automation", "Point out forgotten sessions", "Lists idle workspaces and stuck sessions in the Inbox", "idle stale reminder digest worktree"),
    e("automation", "Resume after a usage limit resets", "Sends the interrupted turn again", "auto resume"),
    e("automation", "Model", "Writes titles, branch names and commit messages", "generated names metadata"),
    // Host · Resources & storage
    e("resources", "Running processes", "Live agent processes; unload idle ones", "agents processes memory unload idle"),
    e("resources", "Alerts", "Notify when Frogg-owned storage grows past a threshold", "storage disk"),
    e("resources", "Notify only at critical", "", "storage alerts"),
    // Host · Daemon & updates
    e("daemon", "Update automatically", "When idle", "auto update daemon"),
    e("daemon", "Channel", "Release channel for this daemon", "beta stable next"),
    e("daemon", "Quiet hours", "Never applied inside this window", "update window"),
    e("daemon", "Check every", "", "update interval"),
    e("daemon", "Restart daemon", "", "service restart"),
    // Project
    e("worktrees", "Default base branch", "Blank uses the repository’s default branch", "worktree base"),
    e("worktrees", "Setup commands", "Run in the new worktree", "install bootstrap"),
    e("worktrees", "Teardown commands", "", "cleanup"),
    e("worktrees", "Port range", "Inclusive TCP ports for services", "ports"),
    e("branches", "Branches", "Merged, stale and upstream-gone branches and worktrees to clean up", "branch prune cleanup merged stale"),
    e("scripts", "Port allocation", "Service scripts receive $FROGG_PORT", "ports services"),
    e("ci", "GitHub Actions", "Read through gh for GitHub repositories", "ci gh"),
    e("ci", "Jenkins URL", "Blank disables Jenkins", "ci"),
    e("ci", "Development branch", "Cuts beta releases", "release streams"),
    e("ci", "Stable branch", "", "release streams"),
    e("metadata", "Branch names", "", "generated text instructions"),
    e("metadata", "Commit messages", "", "generated text instructions"),
    e("metadata", "Pull requests", "", "generated text instructions pr"),
    // App
    e("plugins", "Live dev servers", "Adds a Dev server button to each session", "plugin dev server"),
    e("onboarding", "Start over", "Back to the first question; your answers are kept", "walkthrough restart"),
    e("onboarding", "How much to explain", "", "walkthrough"),
    e("onboarding", "Forget answers", "", "walkthrough reset"),
    e("privacy", "Send usage statistics", "", "telemetry analytics"),
    e("privacy", "Attach a chat", "Messages and tool names from one session", "bug report"),
    e("about", "Licenses", "", "notices"),
    e("about", "Host diagnostic", "Daemon, providers and runtime details", "debug"),
    e("about", "Report a bug", "Built on this device, editable before you share it", "feedback issue"),
    e("developer", "This app", "", "channel dev build"),
    e("updates", "App updates", "", "check for updates client new version"),
    e("updates", "Check all hosts", "Looks for a newer version on every connected host", "scan host daemon update new version"),
    e("updates", "Release notes", "Every release on GitHub", "changelog"),
];

/// One search result: a whole page, or a row on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub page: &'static str,
    pub page_label: &'static str,
    /// The row label; `None` for a page-title match.
    pub row: Option<&'static str>,
    pub hint: &'static str,
    score: u32,
}

/// How well `needle` (lowercased, trimmed) matches: every word must appear in the label or
/// `rest`; label hits rank above hint and keyword hits. `None` means no match.
pub fn score(label: &str, rest: &str, needle: &str) -> Option<u32> {
    let label = label.to_lowercase();
    let hay = format!("{label} {}", rest.to_lowercase());
    let words: Vec<&str> = needle.split_whitespace().collect();
    if words.is_empty() || !words.iter().all(|w| hay.contains(w)) {
        return None;
    }
    let mut s = 0;
    if label.starts_with(needle) {
        s += 100;
    } else if label.contains(needle) {
        s += 60;
    }
    s += 10 * words.iter().filter(|w| label.contains(**w)).count() as u32;
    Some(s)
}

/// Search pages and rows. `pages` is the visible page list, so hidden pages' rows stay out.
pub fn search_in(pages: &[&'static Page], entries: &'static [Entry], q: &str) -> Vec<Hit> {
    let needle = q.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let label_of = |id: &str| pages.iter().find(|p| p.id == id).map(|p| p.label);
    let mut hits: Vec<Hit> = pages
        .iter()
        .filter_map(|p| {
            score(p.label, p.id, &needle).map(|s| Hit {
                page: p.id,
                page_label: p.label,
                row: None,
                hint: "",
                score: s + 5,
            })
        })
        .collect();
    for en in entries {
        let Some(page_label) = label_of(en.page) else {
            continue;
        };
        let rest = format!("{} {} {page_label}", en.hint, en.keywords);
        if let Some(s) = score(en.label, &rest, &needle) {
            hits.push(Hit {
                page: en.page,
                page_label,
                row: Some(en.label),
                hint: en.hint,
                score: s,
            });
        }
    }
    hits.sort_by(|a, b| b.score.cmp(&a.score));
    hits
}

/// Pages available on this device.
pub fn visible_pages() -> Vec<&'static Page> {
    PAGES.iter().filter(|p| available(p)).collect()
}

pub fn search(q: &str) -> Vec<Hit> {
    search_in(&visible_pages(), ENTRIES, q)
}

/// Entries whose page shows on this device.
pub fn visible_entries() -> impl Iterator<Item = &'static Entry> {
    let pages = visible_pages();
    ENTRIES
        .iter()
        .filter(move |en| pages.iter().any(|p| p.id == en.page))
}

thread_local! {
    // Reference-counted, so no reactive owner can dispose it.
    static FOCUS: ArcRwSignal<Option<String>> = ArcRwSignal::new(None);
}

/// The CSS selector a jump is waiting to reveal on the open section.
pub fn focus() -> ArcRwSignal<Option<String>> {
    FOCUS.with(|f| f.clone())
}

/// Open Settings on `page` and, when given, scroll to and highlight `row`.
pub fn jump(page: &str, row: Option<&str>) {
    let ui = crate::state::get().ui;
    ui.set_tool(crate::state::Tool::Settings);
    focus().set(Some(match row {
        Some(r) => row_target(page, r),
        None => page_target(page),
    }));
    ui.open_settings(Some(page.to_owned()));
}

fn esc(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Selector for a settings row (set by `kit::Row`), scoped to its page within the section.
pub fn row_target(page: &str, label: &str) -> String {
    format!("{} [data-set-row=\"{}\"]", page_target(page), esc(label))
}

/// Selector for a page heading inside a section.
pub fn page_target(page: &str) -> String {
    format!("[data-set-page=\"{}\"]", esc(page))
}

/// Scroll the focused row into view and flash it; retries while a host page is still loading.
pub fn reveal_focus() {
    fn attempt(sel: String, tries: u32) {
        match document().query_selector(&sel).ok().flatten() {
            Some(el) => {
                // A page heading aligns to the top; a row just comes into view.
                let row = sel.contains("data-set-row");
                el.scroll_into_view_with_bool(!row);
                if !row {
                    focus().set(None);
                    return;
                }
                let cl = el.class_list();
                let _ = cl.remove_1("set-row-hit");
                let _ = cl.add_1("set-row-hit");
                set_timeout(
                    move || {
                        let _ = el.class_list().remove_1("set-row-hit");
                    },
                    std::time::Duration::from_millis(1800),
                );
                focus().set(None);
            }
            None if tries > 0 => set_timeout(
                move || attempt(sel, tries - 1),
                std::time::Duration::from_millis(120),
            ),
            None => focus().set(None),
        }
    }
    if let Some(sel) = focus().get_untracked() {
        request_animation_frame(move || attempt(sel, 25));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all() -> Vec<&'static Page> {
        PAGES.iter().filter(|p| p.built).collect()
    }

    #[test]
    fn every_entry_names_a_real_page() {
        for en in ENTRIES {
            assert!(
                PAGES.iter().any(|p| p.id == en.page),
                "{} has no page",
                en.page
            );
        }
    }

    #[test]
    fn labels_are_unique_per_page() {
        for (i, a) in ENTRIES.iter().enumerate() {
            for b in &ENTRIES[i + 1..] {
                assert!(
                    !(a.page == b.page && a.label == b.label),
                    "duplicate {}",
                    a.label
                );
            }
        }
    }

    #[test]
    fn toggle_labels_are_unique() {
        let toggles: Vec<_> = ENTRIES.iter().filter(|e| e.pref.is_some()).collect();
        for (i, a) in toggles.iter().enumerate() {
            assert!(toggles[i + 1..].iter().all(|b| b.label != a.label));
        }
    }

    #[test]
    fn matches_row_label() {
        let h = search_in(&all(), ENTRIES, "copy on select");
        assert_eq!(h[0].row, Some("Copy on select"));
        assert_eq!(h[0].page, "files");
    }

    #[test]
    fn matches_description_and_keywords() {
        let h = search_in(&all(), ENTRIES, "telemetry");
        assert!(h.iter().any(|h| h.row == Some("Send usage statistics")));
        let h = search_in(&all(), ENTRIES, "end-to-end");
        assert!(h.iter().any(|h| h.row == Some("Relay")));
    }

    #[test]
    fn matches_by_page_title_words() {
        let h = search_in(&all(), ENTRIES, "inbox sound");
        assert!(h.iter().any(|h| h.row == Some("Play sound")));
    }

    #[test]
    fn all_words_must_match_any_order() {
        let h = search_in(&all(), ENTRIES, "select copy");
        assert!(h.iter().any(|h| h.row == Some("Copy on select")));
        assert!(search_in(&all(), ENTRIES, "copy zzzz").is_empty());
    }

    #[test]
    fn label_hits_rank_above_hint_hits() {
        let h = search_in(&all(), ENTRIES, "font");
        assert!(h[0].row.is_some_and(|r| r.to_lowercase().contains("font")));
        let s_label = score("Code font", "", "font").unwrap();
        let s_hint = score("Text size", "font size", "font").unwrap();
        assert!(s_label > s_hint);
    }

    #[test]
    fn page_titles_still_match() {
        let h = search_in(&all(), ENTRIES, "appearance");
        assert!(h.iter().any(|h| h.page == "appearance" && h.row.is_none()));
    }

    #[test]
    fn hidden_pages_drop_their_rows() {
        let pages: Vec<&'static Page> = all().into_iter().filter(|p| p.id != "files").collect();
        assert!(search_in(&pages, ENTRIES, "copy on select").is_empty());
    }

    #[test]
    fn empty_query_is_empty() {
        assert!(search_in(&all(), ENTRIES, "   ").is_empty());
    }

    #[test]
    fn case_insensitive() {
        assert!(!search_in(&all(), ENTRIES, "PLAY SOUND").is_empty());
    }
}

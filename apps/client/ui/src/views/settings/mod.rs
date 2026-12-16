//! Settings, Chrome-style: a flat section nav, a wide search bar on top, and each section's
//! pages stacked on one scrolling page. Old page ids still resolve to a section plus anchor.

pub mod index;
pub mod kit;
pub mod pages;

use leptos::prelude::*;

use crate::components::{Brackets, Button, Ico, Icon};
use crate::state::config;
use crate::state::Conn;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    You,
    Agents,
    Host,
    Project,
    App,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::You => "You",
            Scope::Agents => "Agents",
            Scope::Host => "Host",
            Scope::Project => "Project",
            Scope::App => "App",
        }
    }

    /// Pages that read or change the connected host's config.
    pub fn is_host(self) -> bool {
        matches!(self, Scope::Host | Scope::Agents)
    }
}

pub struct Page {
    pub id: &'static str,
    pub label: &'static str,
    pub icon: Ico,
    pub scope: Scope,
    /// Pages without a body yet; they stay out of the list and search until built.
    pub built: bool,
}

const fn page(id: &'static str, label: &'static str, icon: Ico, scope: Scope, built: bool) -> Page {
    Page {
        id,
        label,
        icon,
        scope,
        built,
    }
}

pub const PAGES: &[Page] = &[
    page("appearance", "Appearance", Ico::Eye, Scope::You, true),
    page(
        "chat",
        "Chat & composer",
        Ico::MessageSquare,
        Scope::You,
        true,
    ),
    page(
        "files",
        "Files, editor & terminal",
        Ico::FileCode,
        Scope::You,
        true,
    ),
    page(
        "keys",
        "Keyboard shortcuts",
        Ico::Keyboard,
        Scope::You,
        true,
    ),
    page(
        "notify",
        "Notifications & inbox",
        Ico::Bell,
        Scope::You,
        true,
    ),
    page("voice", "Voice & Companion", Ico::Bot, Scope::You, true),
    page(
        "providers",
        "Providers & models",
        Ico::Zap,
        Scope::Agents,
        true,
    ),
    page("accounts", "Accounts", Ico::KeyRound, Scope::Agents, true),
    page(
        "modes",
        "Permission modes",
        Ico::Shield,
        Scope::Agents,
        true,
    ),
    page("usage", "Usage & limits", Ico::Gauge, Scope::Agents, true),
    page(
        "context",
        "Context & clean cut",
        Ico::Scissors,
        Scope::Agents,
        true,
    ),
    page(
        "tools",
        "Tools, skills & prompts",
        Ico::Wrench,
        Scope::Agents,
        true,
    ),
    page(
        "overview",
        "Overview & connections",
        Ico::Server,
        Scope::Host,
        true,
    ),
    page(
        "devices",
        "Devices & access",
        Ico::Smartphone,
        Scope::Host,
        true,
    ),
    page("security", "Security", Ico::Lock, Scope::Host, true),
    page(
        "connector",
        "Claude connector",
        Ico::Link2,
        Scope::Host,
        true,
    ),
    page(
        "automation",
        "Automation",
        Ico::RefreshCw,
        Scope::Host,
        true,
    ),
    page("labels", "Session labels", Ico::Tag, Scope::Host, true),
    page(
        "terminals",
        "Terminal profiles",
        Ico::SquareTerminal,
        Scope::Host,
        true,
    ),
    page(
        "resources",
        "Resources & storage",
        Ico::HardDrive,
        Scope::Host,
        true,
    ),
    page(
        "daemon",
        "Daemon & updates",
        Ico::Activity,
        Scope::Host,
        true,
    ),
    page("worktrees", "Worktrees", Ico::Wrench, Scope::Project, true),
    page("branches", "Branches", Ico::GitBranch, Scope::Project, true),
    page(
        "scripts",
        "Scripts & services",
        Ico::SquareTerminal,
        Scope::Project,
        true,
    ),
    page(
        "ci",
        "CI & release streams",
        Ico::RefreshCw,
        Scope::Project,
        true,
    ),
    page(
        "metadata",
        "Generated text",
        Ico::FileCode,
        Scope::Project,
        true,
    ),
    page("plugins", "Plugins", Ico::Wrench, Scope::App, true),
    page(
        "onboarding",
        "Getting started",
        Ico::Sparkles,
        Scope::App,
        true,
    ),
    page(
        "privacy",
        "Privacy & feedback",
        Ico::Shield,
        Scope::App,
        true,
    ),
    page(
        "about",
        "About & diagnostics",
        Ico::Activity,
        Scope::App,
        true,
    ),
    page("desktop", "Desktop app", Ico::Activity, Scope::App, true),
    page(
        "developer",
        "Developer",
        Ico::SquareTerminal,
        Scope::App,
        true,
    ),
    page("design", "Design options", Ico::Palette, Scope::App, true),
    page("updates", "App updates", Ico::RefreshCw, Scope::App, true),
];

/// Pages that exist only in the desktop shell (hidden on the web and Android).
pub const DESKTOP_ONLY: &[&str] = &["desktop"];

/// Whether a page is listed here: built, and on a target it applies to.
pub fn visible(p: &Page) -> bool {
    visible_on(p, crate::native::desktop::is_desktop())
}

pub fn visible_on(p: &Page, desktop: bool) -> bool {
    p.built && (desktop || !DESKTOP_ONLY.contains(&p.id))
}

/// Whether a page shows on this device: visible on this target, and the shortcuts page only with a keyboard.
pub fn available(p: &Page) -> bool {
    visible(p) && !(p.id == "keys" && crate::state::keymap::touch_only())
}

/// A left-nav section: several old pages stacked on one scrolling page (Chrome-style).
pub struct Section {
    pub id: &'static str,
    pub label: &'static str,
    pub pages: &'static [&'static str],
}

const fn sec(id: &'static str, label: &'static str, pages: &'static [&'static str]) -> Section {
    Section { id, label, pages }
}

pub const SECTIONS: &[Section] = &[
    sec("appearance", "Appearance", &["appearance"]),
    sec("chat", "Chat", &["chat"]),
    sec("files", "Files & terminal", &["files", "terminals"]),
    sec("keyboard", "Keyboard", &["keys"]),
    sec("notifications", "Notifications", &["notify"]),
    sec("voice", "Voice & Companion", &["voice"]),
    sec("models", "Providers & accounts", &["providers", "accounts"]),
    sec("usage", "Usage & context", &["usage", "context"]),
    sec("rules", "Permissions & tools", &["modes", "tools"]),
    sec(
        "sessions",
        "Sessions & automation",
        &["automation", "labels"],
    ),
    sec("host", "Host", &["overview", "resources"]),
    sec(
        "access",
        "Devices & security",
        &["devices", "security", "connector"],
    ),
    sec(
        "workspaces",
        "Worktrees & scripts",
        &["worktrees", "branches", "scripts"],
    ),
    sec("project", "CI & generated text", &["ci", "metadata"]),
    sec("plugins", "Plugins", &["plugins"]),
    sec(
        "updates",
        "Software updates",
        &["updates", "daemon", "developer"],
    ),
    sec("desktop", "Desktop app", &["desktop"]),
    sec("privacy", "Privacy", &["privacy"]),
];

/// Nav group labels, shown above the section with that id (Apple-style clusters).
pub const NAV_GROUPS: &[(&str, &str)] = &[
    ("appearance", "This device"),
    ("models", "Agents"),
    ("host", "Host"),
    ("workspaces", "Project"),
    ("plugins", "App"),
];

/// Below the divider. Getting started stays stacked here so its prefs remain searchable.
pub const ABOUT: Section = sec(
    "about-frogg",
    "About Frogg",
    &["about", "onboarding", "design"],
);

fn all_sections() -> impl Iterator<Item = &'static Section> {
    SECTIONS.iter().chain(std::iter::once(&ABOUT))
}

/// Resolve a section id or an old page id to its section and, for a page, the anchor to scroll to.
pub fn resolve(id: &str) -> (&'static Section, Option<&'static str>) {
    if let Some(s) = all_sections().find(|s| s.id == id) {
        return (s, None);
    }
    for s in all_sections() {
        if let Some(p) = s.pages.iter().find(|p| **p == id) {
            return (s, Some(*p));
        }
    }
    (&SECTIONS[0], None)
}

/// The section's pages that show on this device.
pub fn section_pages(s: &Section) -> Vec<&'static Page> {
    s.pages
        .iter()
        .filter_map(|id| PAGES.iter().find(|p| p.id == *id && available(p)))
        .collect()
}

/// The host label: the name the host is saved under, else the daemon's own.
fn host_label() -> Option<String> {
    let app = crate::state::get();
    app.hosts
        .active()
        .map(|h| h.name)
        .or_else(|| app.conn.active_link().server_name)
}

/// The wide search bar: every row and page title, with a results dropdown that jumps and scrolls.
#[component]
pub fn SettingsSearch() -> impl IntoView {
    let q = RwSignal::new(String::new());
    let hits = Memo::new(move |_| index::search(&q.get()));
    let open = move || !q.with(|q| q.trim().is_empty());
    view! {
        <div class="set-searchbar">
            <div class="set-search-box">
                <Icon ico=Ico::Search size=14.0 class="faint" />
                <input
                    class="set-search"
                    placeholder="Search settings"
                    aria-label="Search settings"
                    spellcheck="false"
                    prop:value=move || q.get()
                    on:input=move |ev| q.set(event_target_value(&ev))
                    on:keydown=move |ev| {
                        if ev.key() == "Escape" {
                            q.set(String::new());
                        } else if ev.key() == "Enter" {
                            if let Some(h) = hits.with(|h| h.first().cloned()) {
                                index::jump(h.page, h.row);
                                q.set(String::new());
                            }
                        }
                    }
                />
            </div>
            {move || open().then(|| view! {
                <div class="set-search-pop" role="listbox">
                    {move || {
                        let list: Vec<index::Hit> = hits.get().into_iter().take(14).collect();
                        if list.is_empty() {
                            return view! { <span class="t-label set-nav-empty">"no matches"</span> }.into_any();
                        }
                        list.into_iter().map(|h| {
                            let (page, row) = (h.page, h.row);
                            view! {
                                <button
                                    class="set-nav-item set-jump"
                                    title=h.hint
                                    on:click=move |_| { index::jump(page, row); q.set(String::new()); }
                                >
                                    <Icon ico=PAGES.iter().find(|p| p.id == page).map_or(Ico::Settings, |p| p.icon) size=14.0 />
                                    <span class="set-jump-t">
                                        <span class="set-nav-t">{row.unwrap_or(h.page_label)}</span>
                                        <span class="t-mono set-jump-page">
                                            {format!("{} · {}", resolve(page).0.label, h.page_label)}
                                        </span>
                                    </span>
                                </button>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
            })}
        </div>
    }
}

#[component]
pub fn SettingsNav() -> impl IntoView {
    let app = crate::state::get();
    let current = move || {
        app.ui
            .settings_page
            .get()
            .map(|id| resolve(&id).0.id)
            .or((!app.viewport.phone()).then_some(SECTIONS[0].id))
    };
    let item = move |s: &'static Section, extra: &'static str| {
        let id = s.id;
        let on = Signal::derive(move || current() == Some(id));
        view! {
            <button
                class=format!("set-nav-item {extra}")
                class:on=move || on.get()
                on:click=move |_| app.ui.open_settings(Some(id.to_owned()))
            >
                <Brackets on=on />
                <span class="set-nav-t">{s.label}</span>
            </button>
        }
    };
    view! {
        <div class="panel set-nav">
            <div class="set-nav-head">
                <Icon ico=Ico::Settings size=15.0 class="cyan2" />
                <span class="t-display set-nav-title">"Settings"</span>
            </div>
            {move || app.viewport.phone().then(|| view! { <SettingsSearch /> })}
            <div class="panel-scroll set-nav-list">
                {SECTIONS
                    .iter()
                    .filter(|s| !section_pages(s).is_empty())
                    .map(|s| {
                        let head = NAV_GROUPS.iter().find(|g| g.0 == s.id).map(|g| {
                            view! { <div class="set-nav-group t-label">{g.1}</div> }
                        });
                        view! { {head} {item(s, "")} }
                    })
                    .collect_view()}
                <div class="set-nav-div" role="separator"></div>
                {item(&ABOUT, "set-nav-about")}
            </div>
        </div>
    }
}

#[component]
pub fn SettingsPage(
    id: String,
    #[prop(optional_no_strip)] on_back: Option<Callback<()>>,
) -> impl IntoView {
    let app = crate::state::get();
    let (section, anchor) = resolve(&id);
    let pages = section_pages(section);
    let cfg = config::get();
    // Every host stays connected, so a switch keeps "online": reload on the host too.
    let online = Memo::new(move |_| app.conn.active_link().conn == Conn::Online);
    let host = Memo::new(move |_| app.hosts.active_id.get());
    Effect::new(move |_| {
        let _ = host.get();
        if online.get() {
            cfg.load();
        }
    });
    let offline = move || !online.get();
    // An old page id lands on its heading inside the section, unless a row jump is pending.
    if let Some(a) = anchor.filter(|a| pages.first().map(|p| p.id) != Some(*a)) {
        let f = index::focus();
        if f.get_untracked().is_none() {
            f.set(Some(index::page_target(a)));
        }
    }
    // A search or palette jump: scroll to and flash the target once the body renders.
    Effect::new(move |_| {
        if index::focus().get().is_some() {
            index::reveal_focus();
        }
    });
    let any_host = pages.iter().any(|p| p.scope.is_host());
    let phone = on_back.is_some();
    view! {
        <div class="detail set-page">
            <div class="set-head">
                {on_back.map(|b| view! {
                    <button class="icon-btn" aria-label="Back" on:click=move |_| b.run(())>
                        <Icon ico=Ico::ArrowLeft size=18.0 />
                    </button>
                })}
                {if phone {
                    view! { <span class="t-display set-title grow">{section.label}</span> }.into_any()
                } else {
                    view! { <SettingsSearch /> }.into_any()
                }}
                {move || cfg.saving.get().then(|| view! { <span class="t-mono set-saving">"saving…"</span> })}
                {(any_host && !phone).then(|| view! {
                    <span class="set-badge t-mono">
                        {move || host_label().map(|h| format!("{h} · config.json")).unwrap_or_else(|| "no host connected".to_owned())}
                    </span>
                })}
            </div>
            <div class="set-scroll">
                <div class="set-body m-enter">
                    {move || cfg.error.get().map(|e| view! {
                        <div class="set-errbox" role="alert">
                            <Icon ico=Ico::AlertTriangle size=15.0 class="coral" />
                            <div class="grow">
                                <span class="set-errbox-t">
                                    {if offline() { "Host is offline — showing the last loaded settings" } else { "Settings didn't load or save" }}
                                </span>
                                <span class="set-errbox-m t-mono">{e}</span>
                            </div>
                            {(!offline()).then(|| view! { <Button label="Retry" on_press=Callback::new(move |_| cfg.load()) /> })}
                        </div>
                    })}
                    {pages.into_iter().map(|p| view! {
                        <div class="set-pg" data-set-page=p.id>
                            <h2 class="set-pg-t">{p.label}</h2>
                            {pages::body(p)}
                        </div>
                    }).collect_view()}
                </div>
            </div>
        </div>
    }
}

#[cfg(test)]
mod section_tests {
    use super::*;

    #[test]
    fn every_built_page_has_one_section() {
        for p in PAGES.iter().filter(|p| p.built) {
            let n = all_sections().filter(|s| s.pages.contains(&p.id)).count();
            assert_eq!(n, 1, "{} is in {n} sections", p.id);
        }
    }

    #[test]
    fn old_ids_resolve_to_section_and_anchor() {
        assert_eq!(resolve("files").0.id, "files");
        assert_eq!(resolve("files").1, None);
        assert_eq!(resolve("security").0.id, "access");
        assert_eq!(resolve("about").0.id, "about-frogg");
        assert_eq!(resolve("models").0.id, "models");
        assert_eq!(resolve("models").1, None);
        assert_eq!(resolve("nope").0.id, "appearance");
    }
}

#[cfg(test)]
mod desktop_page_tests {
    use super::*;

    #[test]
    fn desktop_page_only_on_desktop() {
        let p = PAGES.iter().find(|p| p.id == "desktop").unwrap();
        assert!(visible_on(p, true));
        assert!(!visible_on(p, false));
        let about = PAGES.iter().find(|p| p.id == "about").unwrap();
        assert!(visible_on(about, false));
    }
}

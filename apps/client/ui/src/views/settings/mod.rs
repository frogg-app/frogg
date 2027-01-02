//! Settings, Chrome-style: a flat section nav, a wide search bar on top, and each section's
//! pages stacked on one scrolling page. Old page ids still resolve to a section plus anchor.

pub mod index;
pub mod kit;
pub mod pages;
pub mod studio;

use leptos::prelude::*;

use crate::components::{Brackets, Button, Floating, Ico, Icon};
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
    page("profile", "Profile", Ico::Pencil, Scope::You, true),
    page("my-devices", "Devices", Ico::Laptop, Scope::You, true),
    page("mentions", "Mentions", Ico::Bell, Scope::You, true),
    page(
        "people-usage",
        "Usage by user",
        Ico::Gauge,
        Scope::Host,
        true,
    ),
    page("email", "Email", Ico::Mail, Scope::Host, true),
    page("appearance", "Appearance", Ico::Eye, Scope::You, true),
    page(
        "lists",
        "Lists & navigation",
        Ico::ListChecks,
        Scope::You,
        true,
    ),
    page("plan", "Plan usage", Ico::Gauge, Scope::Agents, true),
    page("connections", "Connections", Ico::Globe, Scope::Host, true),
    page(
        "service",
        "Background service",
        Ico::Server,
        Scope::Host,
        true,
    ),
    page(
        "chat",
        "Chat & composer",
        Ico::MessageSquare,
        Scope::You,
        true,
    ),
    page(
        "files",
        "Source control, editor & terminal",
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
    page("mcp", "Connectors", Ico::Link2, Scope::Agents, true),
    page(
        "modes",
        "Permission modes",
        Ico::Shield,
        Scope::Agents,
        true,
    ),
    page("usage", "Usage meter", Ico::Gauge, Scope::Agents, true),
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
    page("overview", "Overview", Ico::Server, Scope::Host, true),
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
    page(
        "marketplace",
        "Marketplace",
        Ico::Sparkles,
        Scope::Project,
        true,
    ),
    page("plugins", "Plugins", Ico::Wrench, Scope::App, true),
    page(
        "backup",
        "Backup & move to phone",
        Ico::Archive,
        Scope::App,
        true,
    ),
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
    page("updates", "Updates", Ico::RefreshCw, Scope::App, true),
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
    visible(p)
        && !(p.id == "keys" && crate::state::keymap::touch_only())
        && (p.id != "email" || pages::email::available())
}

/// Where a section's settings live: never mixed in one nav group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    /// Stored on this client; affects only this screen.
    Device,
    /// Stored on the selected host; affects every device paired with it.
    Host,
    /// The selected project's frogg.json on the selected host.
    Project,
    /// This client's and every host's version, and updating them.
    Updates,
    /// About & help, below the divider.
    About,
}

impl Zone {
    /// The scope chip on search results.
    pub fn chip(self) -> &'static str {
        match self {
            Zone::Device => "Device",
            Zone::Host => "Host",
            Zone::Project => "Project",
            Zone::Updates => "Updates",
            Zone::About => "Help",
        }
    }
}

/// A left-nav section: several pages stacked on one scrolling page (Chrome-style).
pub struct Section {
    pub id: &'static str,
    pub label: &'static str,
    pub zone: Zone,
    pub pages: &'static [&'static str],
}

const fn sec(
    id: &'static str,
    label: &'static str,
    zone: Zone,
    pages: &'static [&'static str],
) -> Section {
    Section {
        id,
        label,
        zone,
        pages,
    }
}

use Zone::{Device as D, Host as H, Project as P};

pub const SECTIONS: &[Section] = &[
    // This device
    sec("appearance", "Appearance", D, &["appearance"]),
    sec("chat", "Chat", D, &["chat"]),
    sec("lists", "Lists & navigation", D, &["lists"]),
    sec("files", "Source control & terminal", D, &["files"]),
    sec("notifications", "Notifications", D, &["notify"]),
    sec("keyboard", "Keyboard", D, &["keys"]),
    sec("voice", "Voice", D, &["voice"]),
    sec("usage", "Usage meter", D, &["usage"]),
    sec("desktop", "Desktop app", D, &["desktop"]),
    sec("backup", "Backup & move to phone", D, &["backup"]),
    // Host
    sec("host", "Overview", H, &["overview", "resources", "daemon"]),
    sec(
        "people",
        "Profile & devices",
        H,
        &["profile", "my-devices", "mentions", "people-usage"],
    ),
    sec(
        "models",
        "Providers & Agents",
        H,
        &["providers", "accounts", "mcp", "plan"],
    ),
    sec(
        "sessions",
        "Sessions",
        H,
        &["modes", "automation", "context", "labels"],
    ),
    sec("rules", "Tools", H, &["tools", "plugins", "terminals"]),
    sec(
        "access",
        "Access & network",
        H,
        &["devices", "connections", "security", "connector", "email"],
    ),
    sec("service", "Service", H, &["service"]),
    // Project
    sec("workspaces", "Worktrees", P, &["worktrees"]),
    sec("branches", "Branches", P, &["branches"]),
    sec("scripts", "Scripts & services", P, &["scripts"]),
    sec("project", "CI & branches", P, &["ci"]),
    sec("metadata", "Generated text", P, &["metadata"]),
    sec("marketplace", "Marketplace", P, &["marketplace"]),
    // Updates
    sec("updates", "Updates", Zone::Updates, &["updates"]),
];

/// Below the divider: diagnostics, walkthrough and the hidden dev pages.
pub const ABOUT: Section = sec(
    "about-frogg",
    "About & help",
    Zone::About,
    &["about", "privacy", "onboarding", "developer", "design"],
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

fn host_dot(id: Option<String>) -> String {
    id.map(|id| format!("background:{}", crate::views::sessions::host_color(&id)))
        .unwrap_or_default()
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
                            let sec = resolve(page).0;
                            let zone = sec.zone;
                            let scope = match zone {
                                Zone::Host => host_label().unwrap_or_else(|| "Host".to_owned()),
                                Zone::Project => pages::project::current_project().map_or_else(|| "Project".to_owned(), |p| p.1),
                                _ => String::new(),
                            };
                            view! {
                                <button
                                    class="set-nav-item set-jump"
                                    title=h.hint
                                    on:click=move |_| { index::jump(page, row); q.set(String::new()); }
                                >
                                    <Icon ico=PAGES.iter().find(|p| p.id == page).map_or(Ico::Settings, |p| p.icon) size=14.0 />
                                    <span class="set-jump-t grow">
                                        <span class="set-nav-t">{row.unwrap_or(h.page_label)}</span>
                                        <span class="t-mono set-jump-page">
                                            {format!("{} · {}", sec.label, h.page_label)}
                                        </span>
                                    </span>
                                    <span class=format!("set-scope-chip t-mono z-{}", zone.chip().to_lowercase())>
                                        {(zone == Zone::Host).then(|| view! {
                                            <span class="set-dot" style=host_dot(crate::state::get().hosts.active_id.get_untracked())></span>
                                        })}
                                        {match zone {
                                            Zone::Host | Zone::Project => format!("{} · {scope}", zone.chip()),
                                            z => z.chip().to_owned(),
                                        }}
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

/// The Host group header: the selected host, with a menu of every host and "Pair a host…".
/// Switching keeps the current settings page.
#[component]
fn HostPicker() -> impl IntoView {
    let app = crate::state::get();
    let open = RwSignal::new(false);
    let active = Memo::new(move |_| app.hosts.active_id.get());
    let status = move |id: &str| app.conn.link(id).conn;
    view! {
        <div class="set-zone-pick">
            <button
                class="select chip set-zone-btn"
                aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|o| *o = !*o)
            >
                <span class="t-label set-zone-k">"Host"</span>
                <span class="set-dot" style=move || host_dot(active.get())></span>
                <span class="set-zone-v">{move || host_label().unwrap_or_else(|| "none".to_owned())}</span>
                <Icon ico=Ico::ChevronDown size=13.0 class="faint" />
            </button>
            <Floating open=open on_close=Callback::new(move |_| open.set(false)) min_width=230.0 class="menu">
                <div class="mlist set-host-menu" role="menu">
                    {move || app.hosts.hosts.get().into_iter().map(|h| {
                        let id = h.id.clone();
                        let on = active.get().as_deref() == Some(&h.id);
                        let st = status(&h.id);
                        view! {
                            <button
                                class="menu-item mrow set-host-row"
                                class:on=on
                                role="menuitemradio"
                                on:click=move |_| { open.set(false); app.conn.activate(&id); }
                            >
                                <span class="set-dot" style=host_dot(Some(h.id.clone()))></span>
                                <span class="grow set-host-name">{h.name.clone()}</span>
                                <span class=format!("t-mono set-host-st st-{}", st.id())>{st.id()}</span>
                                {on.then(|| view! { <Icon ico=Ico::Check size=13.0 class="cyan2" /> })}
                            </button>
                        }
                    }).collect_view()}
                    <div class="menu-sep" role="separator"></div>
                    <button class="menu-item mrow set-host-row" role="menuitem" on:click=move |_| {
                        open.set(false);
                        crate::state::hostview::open_add_host(true);
                    }>
                        <Icon ico=Ico::Plus size=13.0 />
                        <span class="grow set-host-name">"Pair a host…"</span>
                    </button>
                </div>
            </Floating>
        </div>
    }
}

/// The Project group header: the selected host's Git projects.
#[component]
fn ProjectPicker() -> impl IntoView {
    let open = RwSignal::new(false);
    let picked = pages::project::picked();
    let pick = Callback::new(move |id: String| picked.set(Some(id)));
    let cur = Memo::new(move |_| pages::project::current_project());
    view! {
        <div class="set-zone-pick">
            <button
                class="select chip set-zone-btn"
                aria-haspopup="menu"
                aria-expanded=move || open.get().to_string()
                on:click=move |_| open.update(|o| *o = !*o)
            >
                <span class="t-label set-zone-k">"Project"</span>
                <Icon ico=Ico::FolderGit2 size=13.0 class="faint" />
                <span class="set-zone-v">{move || cur.get().map_or_else(|| "none".to_owned(), |p| p.1)}</span>
                <Icon ico=Ico::ChevronDown size=13.0 class="faint" />
            </button>
            <Floating open=open on_close=Callback::new(move |_| open.set(false)) min_width=230.0 class="menu">
                <div class="mlist set-host-menu" role="menu">
                    {move || {
                        let l = pages::project::git_projects();
                        if l.is_empty() {
                            return view! { <span class="t-label set-nav-empty">"No Git projects on this host"</span> }.into_any();
                        }
                        let cur_id = cur.get().map(|c| c.0);
                        l.into_iter().map(|(id, name, root)| {
                            let on = cur_id.as_deref() == Some(&id);
                            view! {
                                <button
                                    class="menu-item mrow set-host-row"
                                    class:on=on
                                    role="menuitemradio"
                                    title=root
                                    on:click=move |_| { open.set(false); pick.run(id.clone()); }
                                >
                                    <Icon ico=Ico::FolderGit2 size=13.0 />
                                    <span class="grow set-host-name">{name}</span>
                                    {on.then(|| view! { <Icon ico=Ico::Check size=13.0 class="cyan2" /> })}
                                </button>
                            }
                        }).collect_view().into_any()
                    }}
                </div>
            </Floating>
        </div>
    }
}

/// The section the settings view shows now (the first device section on desktop when none is picked).
fn current_section() -> Option<&'static Section> {
    let app = crate::state::get();
    app.ui
        .settings_page
        .get()
        .map(|id| resolve(&id).0)
        .or((!app.viewport.phone()).then_some(&SECTIONS[0]))
}

thread_local! {
    /// The phone's tab while no section is open (the list screen).
    /// Owned by its own root, so no unmounting view disposes it.
    static PHONE_TAB: RwSignal<Zone> = {
        let root = Owner::new_root(None);
        let sig = root.with(|| RwSignal::new(Zone::Device));
        std::mem::forget(root);
        sig
    };
}

fn phone_tab() -> RwSignal<Zone> {
    PHONE_TAB.with(|t| *t)
}

/// The active top tab: the zone of the open section, else the phone's picked tab.
fn current_zone() -> Zone {
    current_section().map_or_else(|| phone_tab().get(), |s| s.zone)
}

fn zone_key(z: Zone) -> &'static str {
    match z {
        Zone::Device => "device",
        Zone::Host => "host",
        Zone::Project => "project",
        Zone::Updates => "updates",
        Zone::About => "about",
    }
}

/// The first listed section of a tab.
fn first_section(z: Zone) -> &'static Section {
    if z == Zone::About {
        return &ABOUT;
    }
    SECTIONS
        .iter()
        .find(|s| s.zone == z && !section_pages(s).is_empty())
        .unwrap_or(&SECTIONS[0])
}

/// Switch tab: on the phone list screen just the list; otherwise open the tab's first section.
fn open_tab(z: Zone) {
    let app = crate::state::get();
    if app.viewport.phone() && app.ui.settings_page.get_untracked().is_none() {
        phone_tab().set(z);
    } else if current_zone() != z {
        app.ui.open_settings(Some(first_section(z).id.to_owned()));
    }
}

/// The top tabs: This device · Host · Project · Updates as a segmented row, the active scope's picker beside
/// it, and About at the right end. On a phone the same row is a full-width segmented control.
#[component]
pub fn SettingsTabs() -> impl IntoView {
    let app = crate::state::get();
    let value = Signal::derive(move || zone_key(current_zone()).to_owned());
    let options = vec![
        ("device".to_owned(), "This device".to_owned()),
        ("host".to_owned(), "Host".to_owned()),
        ("project".to_owned(), "Project".to_owned()),
        ("updates".to_owned(), "Updates".to_owned()),
        ("about".to_owned(), "About".to_owned()),
    ];
    let on_change = Callback::new(move |v: String| {
        open_tab(match v.as_str() {
            "host" => Zone::Host,
            "project" => Zone::Project,
            "updates" => Zone::Updates,
            "about" => Zone::About,
            _ => Zone::Device,
        })
    });
    view! {
        <div class="set-tabs" class:phone=move || app.viewport.phone()>
            <crate::components::Seg options=options value=value on_change=on_change class="set-tabs-seg" />
            {move || match current_zone() {
                Zone::Host => view! { <div class="set-tabs-pick"><HostPicker /></div> }.into_any(),
                Zone::Project => view! { <div class="set-tabs-pick"><ProjectPicker /></div> }.into_any(),
                _ => ().into_any(),
            }}
        </div>
    }
}

/// The nav's bottom bar: this build's version and, when there is an app update to download or
/// install, a line saying so. The bar then opens Updates.
#[component]
fn NavFoot() -> impl IntoView {
    let app = crate::state::get();
    let state = crate::native::updates();
    let update = Memo::new(move |_| state.with(|s| s.as_ref().and_then(pages::app::update_footer)));
    let version = format!(
        "Frogg Next {} · {}",
        env!("CARGO_PKG_VERSION"),
        pages::app::platform_name()
    );
    move || {
        let version = version.clone();
        match update.get() {
            None => view! { <div class="set-nav-foot t-mono">{version}</div> }.into_any(),
            Some(text) => view! {
                <button
                    class="set-nav-foot has-update t-mono"
                    on:click=move |_| app.ui.open_settings(Some("updates".to_owned()))
                >
                    <span class="set-nav-foot-text">
                        <span class="set-nav-foot-v">{version}</span>
                        <span class="set-nav-foot-up">{text}</span>
                    </span>
                    <Icon ico=Ico::ChevronRight size=15.0 class="cyan2" />
                </button>
            }
            .into_any(),
        }
    }
}

#[component]
pub fn SettingsNav() -> impl IntoView {
    let app = crate::state::get();
    let current = move || current_section().map(|s| s.id);
    let item = move |s: &'static Section| {
        let id = s.id;
        let on = Signal::derive(move || current() == Some(id));
        view! {
            <button
                class="set-nav-item"
                class:on=move || on.get()
                on:click=move |_| app.ui.open_settings(Some(id.to_owned()))
            >
                <Brackets on=on />
                <span class="set-nav-t">{s.label}</span>
            </button>
        }
    };
    let list = move || {
        let z = current_zone();
        if z == Zone::About {
            return item(&ABOUT).into_any();
        }
        SECTIONS
            .iter()
            .filter(move |s| s.zone == z && !section_pages(s).is_empty())
            .map(item)
            .collect_view()
            .into_any()
    };
    // Coming back from a section on the phone lands on that section's tab.
    Effect::new(move |_| {
        if let Some(s) = app.ui.settings_page.get().map(|id| resolve(&id).0) {
            phone_tab().set(s.zone);
        }
    });
    let head = move || match current_zone() {
        Zone::Device => "This device",
        Zone::Host => "On this host",
        Zone::Project => "In this project",
        Zone::Updates => "App & hosts",
        Zone::About => "About & help",
    };
    view! {
        <div class="panel set-nav">
            <div class="set-nav-head">
                <Icon ico=Ico::Settings size=15.0 class="cyan2" />
                <span class="t-display set-nav-title">"Settings"</span>
            </div>
            {move || app.viewport.phone().then(|| view! { <SettingsTabs /> <SettingsSearch /> })}
            <div class="panel-scroll set-nav-list">
                <div class="set-nav-group t-label">{head}</div>
                {list}
            </div>
            <NavFoot />
        </div>
    }
}

/// The scope strip on Host and Project pages: whose settings these are, in the host's colour.
#[component]
fn ScopeStrip(zone: Zone) -> impl IntoView {
    let app = crate::state::get();
    let color = move || {
        app.hosts
            .active_id
            .get()
            .map(|id| crate::views::sessions::host_color(&id))
            .unwrap_or_else(|| "var(--violet)".to_owned())
    };
    let host = move || host_label().unwrap_or_else(|| "no host".to_owned());
    view! {
        <div class="set-strip" style=move || format!("--strip:{}", color())>
            {match zone {
                Zone::Host => view! {
                    <Icon ico=Ico::Server size=14.0 />
                    <span class="grow">
                        "Settings on " <b>{host}</b>
                        " — applies to every device paired with this host"
                    </span>
                }.into_any(),
                _ => view! {
                    <Icon ico=Ico::FolderGit2 size=14.0 />
                    <span class="grow">
                        "Settings for " <b>{move || pages::project::current_project().map_or_else(|| "no project".to_owned(), |p| p.1)}</b>
                        " on " <b>{host}</b>
                        " — saved in its frogg.json, shared by everyone who works on it"
                    </span>
                }.into_any(),
            }}
        </div>
    }
}

/// Set by the shell when it draws the settings tabs across the whole window (above the side
/// column and the page), so the page doesn't draw its own copy.
#[derive(Clone, Copy)]
pub struct TabsHoisted(pub Memo<bool>);

fn tabs_hoisted() -> bool {
    use_context::<TabsHoisted>().is_some_and(|h| h.0.get())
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
    let zone = section.zone;
    let phone = on_back.is_some();
    view! {
        <div class="detail set-page">
            {move || (!phone && !tabs_hoisted()).then(|| view! { <SettingsTabs /> })}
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
            </div>
            <div class="set-scroll">
                <div class="set-body m-enter">
                    {matches!(zone, Zone::Host | Zone::Project).then(|| view! { <ScopeStrip zone=zone /> })}
                    {move || (zone == Zone::Host).then(|| cfg.error.get()).flatten().map(|e| view! {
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
        assert_eq!(resolve("models").0.zone, Zone::Host);
        assert_eq!(resolve("worktrees").0.zone, Zone::Project);
        assert_eq!(resolve("updates").0.zone, Zone::Updates);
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

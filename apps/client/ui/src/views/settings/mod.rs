//! Settings (ui-next `components/settings/Settings.tsx`): the page list grouped by scope with a
//! search box, and the page frame (scope eyebrow, title, host badge, config error, body).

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

const SCOPES: [Scope; 5] = [
    Scope::You,
    Scope::Agents,
    Scope::Host,
    Scope::Project,
    Scope::App,
];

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
        "feedback-loop",
        "Feedback Loop",
        Ico::MessageSquare,
        Scope::Host,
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

pub fn find(id: &str) -> &'static Page {
    PAGES
        .iter()
        .find(|p| p.id == id && available(p))
        .unwrap_or(&PAGES[0])
}

/// The host label: the name the host is saved under, else the daemon's own.
fn host_label() -> Option<String> {
    let app = crate::state::get();
    app.hosts
        .active()
        .map(|h| h.name)
        .or_else(|| app.conn.active_link().server_name)
}

#[component]
pub fn SettingsNav() -> impl IntoView {
    let app = crate::state::get();
    let q = RwSignal::new(String::new());
    let hits = Memo::new(move |_| index::search(&q.get()));
    let groups = move || {
        let needle = q.get().trim().to_lowercase();
        SCOPES
            .iter()
            .filter_map(|scope| {
                let pages: Vec<&'static Page> = PAGES
                    .iter()
                    .filter(|p| {
                        available(p)
                            && p.scope == *scope
                            && (needle.is_empty()
                                || hits.with(|h| h.iter().any(|h| h.page == p.id)))
                    })
                    .collect();
                (!pages.is_empty()).then_some((*scope, pages))
            })
            .collect::<Vec<_>>()
    };
    view! {
        <div class="panel set-nav">
            <div class="set-nav-head">
                <Icon ico=Ico::Settings size=15.0 class="cyan2" />
                <span class="t-display set-nav-title">"Settings"</span>
            </div>
            <input
                class="set-search"
                placeholder="Search settings"
                spellcheck="false"
                prop:value=move || q.get()
                on:input=move |ev| q.set(event_target_value(&ev))
            />
            <div class="panel-scroll">
                {move || {
                    let rows: Vec<index::Hit> = hits.get().into_iter().filter(|h| h.row.is_some()).take(12).collect();
                    (!rows.is_empty()).then(|| view! {
                        <div class="set-scope"><span class="t-label">"Jump to"</span></div>
                        {rows.into_iter().map(|h| {
                            let row = h.row.unwrap_or_default();
                            view! {
                                <button
                                    class="set-nav-item set-jump"
                                    title=h.hint
                                    on:click=move |_| index::jump(h.page, Some(row))
                                >
                                    <span class="set-jump-t">
                                        <span class="set-nav-t">{row}</span>
                                        <span class="t-mono set-jump-page">{h.page_label}</span>
                                    </span>
                                </button>
                            }
                        }).collect_view()}
                    })
                }}
                {move || q.with(|q| !q.trim().is_empty() && hits.with(Vec::is_empty)).then(|| view! {
                    <span class="t-label set-nav-empty">"no matches"</span>
                })}
                {move || {
                    groups()
                        .into_iter()
                        .map(|(scope, pages)| {
                            view! {
                                <div class="set-scope">
                                    <span class="t-label">{scope.label()}</span>
                                    {scope.is_host().then(|| view! {
                                        <span class="t-mono set-scope-host">{move || host_label().unwrap_or_default()}</span>
                                    })}
                                </div>
                                {pages
                                    .into_iter()
                                    .map(|p| {
                                        let id = p.id;
                                        let on = Signal::derive(move || {
                                            app.ui.settings_page.get().as_deref().unwrap_or(
                                                if app.viewport.phone() { "" } else { "appearance" },
                                            ) == id
                                        });
                                        view! {
                                            <button
                                                class="set-nav-item"
                                                class:on=move || on.get()
                                                on:click=move |_| app.ui.open_settings(Some(id.to_owned()))
                                            >
                                                <Brackets on=on />
                                                <Icon ico=p.icon size=14.0 />
                                                <span class="set-nav-t">{p.label}</span>
                                            </button>
                                        }
                                    })
                                    .collect_view()}
                            }
                        })
                        .collect_view()
                }}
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
    let page = find(&id);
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
    // A search or palette jump: scroll to and flash the row once the body renders.
    Effect::new(move |_| {
        if index::focus().get().is_some() {
            index::reveal_focus();
        }
    });
    let eyebrow = if page.scope == Scope::You {
        "you · this device".to_owned()
    } else {
        page.scope.label().to_owned()
    };
    let phone = on_back.is_some();
    view! {
        <div class="detail set-page">
            <div class="set-head">
                <div class="set-head-main">
                    <span class="t-label">{eyebrow}</span>
                    <div class="set-title-row">
                        {on_back.map(|b| view! {
                            <button class="icon-btn" aria-label="Back" on:click=move |_| b.run(())>
                                <Icon ico=Ico::ArrowLeft size=18.0 />
                            </button>
                        })}
                        <span class="t-display set-title">{page.label}</span>
                    </div>
                </div>
                {move || cfg.saving.get().then(|| view! { <span class="t-mono set-saving">"saving…"</span> })}
                {(page.scope.is_host() && !phone).then(|| view! {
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
                    {pages::body(page)}
                </div>
            </div>
        </div>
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

//! Settings page bodies, one module per scope.

pub mod account_prefs;
pub mod agents;
pub mod app;
pub mod backup;
pub mod changelog;
pub mod ci;
pub mod connector;
pub mod context;
pub mod design_previews;
pub mod desktop;
pub mod developer;
pub mod devices;
pub mod email;
pub mod host;
pub mod labels;
pub mod marketplace;
pub mod mcp;
pub mod mentions;
pub mod metadata;
pub mod people_usage;
pub mod plugins;
pub mod profile;
pub mod project;
pub mod providers;
pub mod resources;
pub mod scripts;
pub mod security;
pub mod service;
pub mod terminals;
pub mod tools;
pub mod updates;
pub mod voice;
pub mod worktrees;
pub mod you;

use leptos::prelude::*;

use super::kit::Note;
use super::Page;
use crate::state::Conn;

pub fn body(page: &Page) -> AnyView {
    match page.id {
        "profile" => host_page(|| view! { <profile::Profile /> }.into_any()),
        "my-devices" => host_page(|| view! { <devices::Devices /> }.into_any()),
        "mentions" => host_page(|| view! { <mentions::Mentions /> }.into_any()),
        "people-usage" => host_page(|| view! { <people_usage::PeopleUsage /> }.into_any()),
        "email" => host_page(|| view! { <email::Email /> }.into_any()),
        "appearance" => view! { <you::Appearance /> }.into_any(),
        "chat" => view! { <you::ChatComposer /> }.into_any(),
        "files" => view! { <you::FilesEditor /> }.into_any(),
        "keys" => view! { <you::Shortcuts /> }.into_any(),
        "notify" => view! { <you::Notifications /> }.into_any(),
        "design" => view! { <you::DesignOptions /> }.into_any(),
        "providers" => view! { <providers::Providers /> }.into_any(),
        "accounts" => view! { <agents::Accounts /> }.into_any(),
        "modes" => view! { <agents::PermissionModes /> }.into_any(),
        "usage" => view! { <agents::UsageMeter /> }.into_any(),
        "plan" => host_page(|| view! { <agents::PlanUsage /> }.into_any()),
        "lists" => view! { <you::ListsNav /> }.into_any(),
        "connections" => host_page(|| view! { <host::HostConnections /> }.into_any()),
        "service" => host_page(|| view! { <service::BackgroundService /> }.into_any()),
        "overview" => host_page(|| view! { <host::HostOverview /> }.into_any()),
        "devices" => host_page(|| view! { <host::DevicesAccess /> }.into_any()),
        "automation" => host_page(|| view! { <host::Automation /> }.into_any()),
        "daemon" => host_page(|| view! { <host::DaemonUpdates /> }.into_any()),
        "voice" => view! { <voice::VoiceCompanion /> }.into_any(),
        "context" => view! { <context::ContextCleanCut /> }.into_any(),
        "tools" => host_page(|| view! { <tools::ToolsPrompts /> }.into_any()),
        "security" => host_page(|| view! { <security::Security /> }.into_any()),
        "connector" => host_page(|| view! { <connector::ClaudeConnector /> }.into_any()),
        "labels" => host_page(|| view! { <labels::SessionLabels /> }.into_any()),
        "backup" => view! { <backup::Backup /> }.into_any(),
        "onboarding" => view! { <app::GettingStarted /> }.into_any(),
        "privacy" => view! { <app::Privacy /> }.into_any(),
        "about" => view! { <app::About /> }.into_any(),
        "desktop" => view! { <desktop::DesktopApp /> }.into_any(),
        "updates" => view! { <updates::Updates /> }.into_any(),
        "terminals" => host_page(|| view! { <terminals::TerminalProfiles /> }.into_any()),
        "resources" => host_page(|| view! { <resources::ResourcesStorage /> }.into_any()),
        "worktrees" => view! { <worktrees::Worktrees /> }.into_any(),
        "branches" => view! { <crate::views::panels::branches::BranchesSettings /> }.into_any(),
        "scripts" => view! { <scripts::Scripts /> }.into_any(),
        "ci" => view! { <ci::Ci /> }.into_any(),
        "metadata" => view! { <metadata::Metadata /> }.into_any(),
        "marketplace" => view! { <marketplace::Marketplace /> }.into_any(),
        "mcp" => host_page(|| view! { <mcp::Connectors /> }.into_any()),
        "plugins" => host_page(|| view! { <plugins::Plugins /> }.into_any()),
        "developer" => host_page(|| view! { <developer::Developer /> }.into_any()),
        _ => view! { <span class="t-label">"not built yet"</span> }.into_any(),
    }
}

/// A host settings page belongs to one connection: offline shows a note, and a host switch
/// remounts the body so no draft carries over (ui-next `HostPage`).
fn host_page(body: fn() -> AnyView) -> AnyView {
    let app = crate::state::get();
    let host = Memo::new(move |_| app.hosts.active_id.get());
    // A host restarting into an update keeps its page: the progress and its watchdog status
    // stay on screen instead of flipping to the offline note.
    let restarting = updates::restarting_host();
    let online = Memo::new(move |_| {
        app.conn.active_link().conn == Conn::Online
            || (restarting.get().is_some() && restarting.get() == host.get())
    });
    (move || {
        let _host = host.get();
        if online.get() {
            body()
        } else {
            view! { <Note>"Host offline. Connect to load and change its settings."</Note> }
                .into_any()
        }
    })
    .into_any()
}

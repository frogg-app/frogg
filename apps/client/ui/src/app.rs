//! Root component: builds the stores, applies the theme, dials the active host, and mounts the
//! shell with the overlays every layout shares.

use leptos::prelude::*;

use crate::native;
use crate::shell::host_sheet::HostSheet;
use crate::shell::palette::Palette;
use crate::shell::title_bar::TitleBar;
use crate::shell::toast::ToastHost;
use crate::shell::{keys, Shell};
use crate::state;
use crate::views::flows;

#[component]
pub fn App() -> impl IntoView {
    let app = state::init();
    // A popped-out session window (shell/popout.rs): its host first, then only its chat.
    let popout = crate::shell::popout::route();
    if let Some(h) = popout.as_ref().and_then(|r| r.host.clone()) {
        if app.hosts.find_untracked(&h).is_some() {
            app.hosts.active_id.set(Some(h));
        }
    }
    // A dev stack names its tab after the session that launched it: "Frogg [storage, context menus]".
    Effect::new(move |_| {
        if let Some(t) = state::devserver::get().dev_title.get() {
            if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
                doc.set_title(&format!("Frogg [{t}]"));
            }
        }
    });
    keys::install();
    crate::shell::back::install();
    crate::shell::nav_history::install();
    crate::shell::keyboard::install();
    app.conn.start();
    state::background::install(app.conn, app.prefs);
    crate::shell::toast::host_toasts(app);
    if let Some(route) = popout {
        return view! {
            <TitleBar />
            <crate::shell::popout::SessionWindow route=route />
            <ToastHost />
        }
        .into_any();
    }
    pair_links(app);
    native::alerts::install();
    crate::shell::toast::update_toasts(app);
    state::merge_offer::install(app);
    state::branches::install(app);
    state::forgotten::install(app);
    state::processes::install(app);
    crate::views::panels::hosts::usage::install(app);
    native::desktop::calm_software_rendering(app.prefs);
    state::profile::install(app);
    crate::views::chat::people::install(app);
    view! {
        <TitleBar />
        <Shell />
        <crate::shell::side_chats::SideChats />
        <Palette />
        <flows::new_session::NewSession />
        <HostSheet />
        <crate::views::panels::hosts::deploy::DeployWizard />
        <crate::views::sessions::sheets::SessionSheets />
        <flows::signin::SignInDialog />
        <flows::onboarding::Onboarding />
        <crate::views::settings::pages::changelog::UpdateNotesSheet />
        <ToastHost />
        // One image viewer per window (chat panes share it).
        <crate::views::chat::Lightbox />
        <crate::views::panels::hosts::service_url::ServiceUrlDialog />
    }
    .into_any()
}

/// Removes `?pair=` from the address bar, so a reload doesn't offer the same link again.
fn drop_pair_query() {
    let Some(w) = web_sys::window() else { return };
    let Ok(href) = w.location().href() else {
        return;
    };
    let Ok(url) = web_sys::Url::new(&href) else {
        return;
    };
    url.search_params().delete("pair");
    if let Ok(h) = w.history() {
        let _ = h.replace_state_with_url(&wasm_bindgen::JsValue::NULL, "", Some(&url.href()));
    }
}

/// Pairing links from the launch URL (`?pair=`) and from the OS while running open the host
/// sheet's pairing form for confirmation (ui-next `offerPairLink`).
fn pair_links(app: state::AppState) {
    // A pairing link offers the host; a share link (Android share sheet) starts a session.
    let route = move |url: String| {
        if let Some((agent, server)) = state::notify::parse_link(&url) {
            state::notify::open_link(app, agent, server);
        } else if let Some(text) = native::share_text(&url) {
            app.ui.set_new_session(true, Some(text));
        } else if let Some(target) = crate::shell::agent_link::parse(&url) {
            crate::shell::agent_link::open(app, target);
        } else if let Some(server) = crate::shell::agent_link::parse_performance(&url) {
            crate::shell::agent_link::open_performance(app, &server);
        } else if frogg_client_core::backup::is_backup_url(&url) {
            app.ui.backup_link.set(Some(url));
            app.ui.set_tool(state::Tool::Settings);
            app.ui.open_settings(Some("backup".to_owned()));
        } else if frogg_client_core::pairing::is_pair_url(&url) {
            app.ui.pair_link.set(Some(url));
            app.ui.host_sheet_open.set(true);
        }
    };
    // The launch link rides in the `?pair=` query, whatever kind it is.
    if let Some(url) = native::launch().pair {
        drop_pair_query();
        // Already paired with that daemon (e.g. a dev launcher's link reopened on reload): the
        // saved host is used as is, no confirmation sheet.
        let known = frogg_client_core::pairing::parse_connection_offer(&url)
            .ok()
            .flatten()
            .is_some_and(|o| {
                let sid = o.server_id().to_string();
                app.hosts.hosts.with_untracked(|hs| {
                    hs.iter()
                        .any(|h| h.server_id.as_deref() == Some(sid.as_str()))
                })
            });
        if known {
        } else if native::share_text(&url).is_some()
            || state::notify::parse_link(&url).is_some()
            || crate::shell::agent_link::parse(&url).is_some()
            || crate::shell::agent_link::parse_performance(&url).is_some()
            || frogg_client_core::backup::is_backup_url(&url)
        {
            route(url);
        } else {
            app.ui.pair_link.set(Some(url));
            app.ui.host_sheet_open.set(true);
        }
    }
    native::on_open_url(route);
}

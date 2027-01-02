//! The shell (ui-next `app/index.tsx` `Shell`). On desktop and tablet the active layout
//! (`theme::layouts`, chosen per theme) decides which parts mount around the shared panels: an
//! icon rail, the tool's panel as a column (with the sidebar's tool switcher, a palette search
//! and the status foot when the layout asks) or as a drawer over the main pane, tools along the
//! top or in a dock, session tabs, and the status bar. Every layout composes the same panels; none reimplements one. Phones show one tab's
//! panel at a time with a detail view pushed over it and bottom tabs.

use leptos::prelude::*;

use super::home::Home;
use super::navs::{Dock, SessionTabs, ToolSwitch, TopNav};
use super::phone_tabs::PhoneTabs;
use super::rail::Rail;
use super::side_nav::{Aside, AsideReturn, ColumnFoot, ColumnSearch, DrawerToggle, SideNav};
use super::sizer::Sizer;
use super::status_bar::StatusBar;
use super::tools::meta;
use crate::state::{AppState, Tool};
use crate::theme::layout::FormFactor;
use crate::theme::layouts::Frame;
use crate::theme::pane_sizes::Pane;
use crate::views::{self, panels as p};

fn side_panel(tool: Tool) -> AnyView {
    match tool {
        Tool::Projects => view! { <views::sessions::projects_view::ProjectsTool /> }.into_any(),
        Tool::Sessions => view! { <views::sessions::SessionList /> }.into_any(),
        Tool::Scm => view! { <p::scm::ScmPanel /> }.into_any(),
        Tool::Terminals => view! { <p::terminals::TerminalsPanel /> }.into_any(),
        Tool::Inbox => view! { <p::inbox::InboxPanel /> }.into_any(),
        Tool::Settings => view! { <views::settings::SettingsNav /> }.into_any(),
        Tool::Files => view! { <p::files::FilesPanel /> }.into_any(),
        Tool::Search => view! { <p::search::SearchPanel /> }.into_any(),
        Tool::Usage => view! { <p::usage::UsagePanel /> }.into_any(),
        Tool::Storage => view! { <p::storage::StoragePanel /> }.into_any(),
        Tool::Archive => view! { <p::archive::ArchivePanel /> }.into_any(),
        Tool::Hosts => view! { <p::hosts::HostsPanel /> }.into_any(),
        Tool::Prs => view! { <p::prs::PrsPanel /> }.into_any(),
        Tool::Tasks => view! { <p::tasks::TasksPanel /> }.into_any(),
        Tool::Plugins => view! { <p::plugins_hub::PluginsPanel /> }.into_any(),
        Tool::Companion => view! { <p::companion::CompanionPanel /> }.into_any(),
    }
}

/// What the main pane shows. Compared by value, so only a real change remounts the view.
#[derive(Clone, PartialEq)]
enum Detail {
    Diff(String),
    /// A diff the split layout's right pane opened over the conversation.
    AsideDiff(String),
    Terminal(String),
    SessionTerminal(String),
    CiRun(String),
    File(String),
    Settings(String),
    Inbox(String),
    Host,
    Tasks,
    /// The session's chat. The host is part of it: `Chat` reads its host once, when it mounts.
    Chat {
        host: Option<String>,
        id: String,
    },
    /// A session is selected that the active host's live list lacks: archived, deleted, or not
    /// loaded yet. Fetched by id rather than falling back to Home (#220).
    Missing {
        host: String,
        id: String,
    },
    ToolEmpty(Tool),
    /// A project's home: the list is scoped to a project and no session is open.
    Project(String),
    Home,
    Nothing,
}

/// Picks the main pane's view: a tool's own detail view when it has one open, else the session.
fn pick_detail(app: AppState, phone: bool) -> Detail {
    let ui = app.ui;
    let tool = ui.tool.get();
    if let (Tool::Scm, Some(path)) = (tool, ui.diff_path.get()) {
        return Detail::Diff(path);
    }
    if let Some(path) = ui.aside_diff.get() {
        if tool.is_chat_tool() && !phone {
            return Detail::AsideDiff(path);
        }
    }
    if let (Tool::Terminals, Some(id)) = (tool, ui.terminal_id.get()) {
        return Detail::Terminal(id);
    }
    if let Some(id) = ui.sessions_terminal() {
        return Detail::SessionTerminal(id);
    }
    if let (Tool::Prs, Some(id)) = (tool, ui.open_run.get()) {
        return Detail::CiRun(id);
    }
    if let (Tool::Files, Some(path)) = (tool, ui.file_path.get()) {
        return Detail::File(path);
    }
    let page = ui.settings_page.get();
    if tool == Tool::Settings && (page.is_some() || !phone) {
        return Detail::Settings(page.unwrap_or_else(|| "appearance".into()));
    }
    if let (Tool::Inbox, Some(id)) = (tool, ui.inbox_id.get()) {
        return Detail::Inbox(id);
    }
    if tool == Tool::Hosts && !phone {
        return Detail::Host;
    }
    if tool == Tool::Tasks && !phone {
        return Detail::Tasks;
    }
    // Nothing of the tool's own is open: the session's chat (chat tools only), else empty.
    let in_plugin = ui.in_plugin().is_some();
    if tool != Tool::Sessions && !in_plugin && phone {
        return Detail::Nothing;
    }
    if !tool.is_chat_tool() && !(in_plugin && ui.selected.get().is_some()) {
        return Detail::ToolEmpty(tool);
    }
    // Only the open session's id: an agent_update must not remount the chat.
    match app.selected_session() {
        Some(s) => Detail::Chat {
            host: app.active_host(),
            id: s.agent.id,
        },
        None => match (app.active_host(), ui.selected.get()) {
            (Some(host), Some(id)) => Detail::Missing { host, id },
            _ if phone => Detail::Nothing,
            _ => match crate::state::projects::focused() {
                Some(p) if tool == Tool::Sessions => Detail::Project(p.project_id),
                _ => Detail::Home,
            },
        },
    }
}

fn main_detail(app: AppState, detail: Detail, phone: bool, docked: bool) -> AnyView {
    let ui = app.ui;
    let back = |f: Box<dyn Fn() + Send + Sync>| phone.then(|| Callback::new(move |_| f()));
    match detail {
        Detail::Diff(path) => {
            let on_back = back(Box::new(move || ui.open_diff(None)));
            view! { <p::scm::DiffView path=path on_back=on_back /> }.into_any()
        }
        Detail::AsideDiff(path) => view! {
            <div class="aside-diff fill">
                <AsideReturn />
                <p::scm::DiffView path=path />
            </div>
        }
        .into_any(),
        Detail::Terminal(id) => {
            let on_back = back(Box::new(move || ui.open_terminal(None)));
            view! { <p::terminals::TerminalDetail id=id docked=docked on_back=on_back /> }
                .into_any()
        }
        Detail::SessionTerminal(id) => {
            let on_back = back(Box::new(move || ui.open_session_terminal(None)));
            view! { <p::terminals::TerminalDetail id=id docked=docked on_back=on_back /> }
                .into_any()
        }
        Detail::CiRun(id) => {
            let on_back = back(Box::new(move || ui.open_run.set(None)));
            view! { <p::prs::CiRunDetail id=id on_back=on_back /> }.into_any()
        }
        Detail::File(path) => {
            let on_back = back(Box::new(|| crate::state::nav_history::close_file(None)));
            view! { <p::files::FileViewer path=path on_back=on_back /> }.into_any()
        }
        Detail::Settings(id) => {
            let on_back = back(Box::new(move || ui.open_settings(None)));
            view! { <views::settings::SettingsPage id=id on_back=on_back /> }.into_any()
        }
        Detail::Inbox(id) => {
            let on_back = back(Box::new(move || ui.open_inbox(None)));
            view! { <p::inbox::InboxDetail id=id on_back=on_back /> }.into_any()
        }
        Detail::Host => view! { <p::hosts::HostDetail /> }.into_any(),
        Detail::Tasks => view! { <p::tasks::TodoBoard /> }.into_any(),
        Detail::Chat { id, .. } => {
            let on_back = back(Box::new(move || ui.close_chat()));
            view! { <views::chat::Chat agent_id=id on_back=on_back /> }.into_any()
        }
        Detail::Missing { host, id } => {
            let on_back = back(Box::new(move || ui.close_chat()));
            view! { <MissingSession host=host id=id on_back=on_back /> }.into_any()
        }
        Detail::ToolEmpty(tool) => view! { <ToolEmpty tool=tool /> }.into_any(),
        Detail::Project(id) => {
            view! { <views::sessions::project_home::ProjectHome id=id /> }.into_any()
        }
        Detail::Home => view! { <Home /> }.into_any(),
        Detail::Nothing => ().into_any(),
    }
}

fn has_detail(app: AppState) -> bool {
    let ui = app.ui;
    let tool = ui.tool.get();
    if ui.sessions_terminal().is_some() {
        return true;
    }
    let chat = tool.is_chat_tool() || ui.in_plugin().is_some();
    if chat && ui.selected.get().is_some() && app.active_host().is_some() {
        return true;
    }
    match tool {
        Tool::Scm => ui.diff_path.get().is_some(),
        Tool::Terminals => ui.terminal_id.get().is_some(),
        Tool::Inbox => ui.inbox_id.get().is_some(),
        Tool::Settings => ui.settings_page.get().is_some(),
        Tool::Files => ui.file_path.get().is_some(),
        Tool::Prs => ui.open_run.get().is_some(),
        Tool::Tasks => true,
        _ => false,
    }
}

/// Phone only: whether the main pane shows a view (otherwise the tab's panel does).
pub(crate) fn has_phone_detail(app: AppState) -> bool {
    if app.ui.tool.get() == Tool::Tasks {
        return false;
    }
    if app.ui.tool.get() != Tool::Sessions && app.ui.tool.get().is_chat_tool() {
        // Search keeps its panel on phones; a session opens from Sessions.
        return has_detail(app) && app.selected_session().is_none();
    }
    has_detail(app)
}

/// What became of a selected session the live list lacks, once `fetch_agent` answered.
#[derive(Debug, Clone, PartialEq)]
enum Lookup {
    Pending,
    /// Known to the daemon (archived ones included): it joins the host's sessions and opens.
    Found(Box<crate::state::Session>),
    Gone,
    Failed(String),
}

fn lookup_of(
    r: Result<frogg_client_core::protocol::outbound::FetchAgentResponsePayload, String>,
) -> Lookup {
    match r {
        Err(e) => Lookup::Failed(e),
        Ok(p) => match (p.error, p.agent.is_object()) {
            (_, true) => crate::state::Session::from_entry(&p.agent, p.project.as_ref())
                .map_or(Lookup::Gone, |s| Lookup::Found(Box::new(s))),
            (Some(e), false) if !e.to_lowercase().contains("not found") => Lookup::Failed(e),
            _ => Lookup::Gone,
        },
    }
}

/// Main pane for a selected session the active host's live list lacks (archived or deleted
/// rows, links to old sessions, or the list still loading). Before #220 this fell back to Home,
/// so clicking such a row looked like it opened "Start something".
#[component]
fn MissingSession(host: String, id: String, on_back: Option<Callback<()>>) -> impl IntoView {
    let app = crate::state::get();
    let state = RwSignal::new(Lookup::Pending);
    let h = host.clone();
    let loaded = Memo::new(move |_| app.agents.by_host.with(|m| m.contains_key(&h)));
    // Ask once the host's list is in (it may hold the session after all) and its client is up.
    Effect::new(move |asked: Option<bool>| {
        if asked == Some(true) || !loaded.get() {
            return asked.unwrap_or(false);
        }
        let Some(c) = app.conn.client_of(&host) else {
            return false;
        };
        let (host, id) = (host.clone(), id.clone());
        leptos::task::spawn_local(async move {
            let r = c.fetch_agent(&id).await.map_err(|e| e.to_string());
            let found = lookup_of(r);
            if let Lookup::Found(s) = &found {
                let s = (**s).clone();
                app.agents.by_host.update(|m| {
                    m.entry(host).or_default().entry(id).or_insert(s);
                });
            }
            state.set(found);
        });
        true
    });
    move || {
        match state.get() {
        Lookup::Pending | Lookup::Found(_) => view! {
            <views::DetailStub ico=crate::components::Ico::MessageSquare title="Opening session…"
                note="Loading it from the host." on_back=on_back />
        }
        .into_any(),
        Lookup::Gone => view! {
            <views::DetailStub ico=crate::components::Ico::MessageSquare title="Session not found"
                note="It was deleted on this host." on_back=on_back />
        }
        .into_any(),
        Lookup::Failed(e) => view! {
            <views::DetailStub ico=crate::components::Ico::MessageSquare title="Couldn't open this session"
                note=e on_back=on_back />
        }
        .into_any(),
    }
    }
}

/// Main pane for a tool with no detail open.
#[component]
fn ToolEmpty(tool: Tool) -> impl IntoView {
    let m = meta(tool);
    view! {
        <views::DetailStub ico=m.icon title=m.label note="Pick something from the list." />
    }
}

#[component]
pub fn Shell() -> impl IntoView {
    let app = crate::state::get();
    let ui = app.ui;
    let ff = app.viewport.form_factor;
    // The panes mount from memos, never straight from signals: setting a signal to the value it
    // already has still notifies (opening a chat sets the tool to Sessions again), and a host
    // switch sets several at once. Remounting for those disposed a just-built chat whose effects
    // were still queued; they then read disposed signals and panicked.
    let docked = app.viewport.docked;
    let tool = Memo::new(move |_| ui.tool.get());
    let in_plugin = Memo::new(move |_| ui.in_plugin());
    let full = Memo::new(move |_| tool.get().is_full() && in_plugin.with(Option::is_none));
    // A phone pushes the conversation over the plugin's page, which stays mounted.
    let beside = Memo::new(move |_| in_plugin.get().filter(|_| ff.get() != FormFactor::Phone));
    // Keyed on the tool so switching replays a short enter.
    let side = move || {
        view! { <div class="fill m-enter">{match beside.get() {
            Some(plugin) => view! { <views::sessions::PluginSessionsPane plugin=plugin /> }.into_any(),
            None => side_panel(tool.get()),
        }}</div> }
    };
    let shown = Memo::new(move |_| pick_detail(app, ff.get() == FormFactor::Phone));
    let detail = move || {
        main_detail(
            app,
            shown.get(),
            ff.get() == FormFactor::Phone,
            docked.get(),
        )
    };
    let side_hidden = move || {
        let t = ui.tool.get();
        ((t == Tool::Terminals && ui.terminal_id.get().is_some())
            || ui.sessions_terminal().is_some())
            && app.prefs.flag("terminalListHidden")
    };

    // Prefetch the session checkout's PR and CI runs as soon as it is known, so PRs & CI opens
    // on the right tab with data already there.
    Effect::new(move |prev: Option<Option<String>>| {
        let cwd = crate::state::checkout::session_cwd();
        let online = app.conn.active_link().conn == crate::state::Conn::Online;
        if online && cwd.is_some() && prev.as_ref() != Some(&cwd) {
            crate::state::ci::store().load(cwd.clone().unwrap_or_default());
            return cwd;
        }
        if online {
            cwd
        } else {
            None
        }
    });
    let phone = Memo::new(move |_| ff.get() == FormFactor::Phone);
    let fold = ui.column_folded;
    let frame = Memo::new(move |_| Frame::of(app.theme.layout.get(), docked.get() && !fold.get()));
    // The dock's floating list: whether it shows, and whether it stays. It stays where it is the way
    // around the page (Settings, Files, changes); over a conversation it comes and goes.
    let floating = Memo::new(move |_| {
        let stays = docked.get() && !tool.get().is_chat_tool() && in_plugin.with(Option::is_none);
        (stays || ui.list_open.get()).then_some(stays)
    });
    let empty = Memo::new(move |_| !has_detail(app));
    // A tool this host or device stops offering (Companion gated off, terminals merged into
    // Sessions) falls back to Sessions rather than leaving a dead pane.
    Effect::new(move |_| {
        let t = ui.tool.get();
        // Only once online: the Companion gate reads server_info, unknown while connecting.
        let online = app.conn.active_link().conn == crate::state::Conn::Online;
        if online && !super::tools::shown(&app, t) {
            ui.set_tool(Tool::Sessions);
        }
    });
    move || {
        if phone.get() {
            // The tab's list stays mounted (hidden) under a pushed detail, so opening and
            // closing a session keeps its scroll and doesn't rebuild every row.
            let pushed = Memo::new(move |_| has_phone_detail(app));
            // A back swipe uncovers the list underneath, like iOS.
            let peek = RwSignal::new(false);
            view! {
                <div class="root phone">
                    <div
                        class="fill"
                        class:phone-hidden=move || pushed.get() && !peek.get()
                        class:phone-peek=move || pushed.get() && peek.get()
                    >
                        {side}
                    </div>
                    <Show when=move || pushed.get()>
                        <super::back::SwipeBack peek>{detail}</super::back::SwipeBack>
                    </Show>
                    // Tabs step aside while the keyboard is up (ui-next useKeyboardVisible).
                    <Show when=move || !pushed.get() && !super::keyboard::keyboard_up()>
                        <PhoneTabs />
                    </Show>
                </div>
            }
            .into_any()
        } else {
            let tablet = ff.get() == FormFactor::Tablet;
            let hoisted = Memo::new(move |_| {
                let f = frame.get();
                ui.tool.get() == Tool::Settings && f.column && !full.get()
            });
            provide_context(views::settings::TabsHoisted(hoisted));
            // The layout decides which parts mount around the shared panels (theme::layouts).
            let parts = move |f: Frame, inner: AnyView| {
                let bare = !f.column_nav && !f.rail && !f.top_nav && !f.dock;
                view! {
                    {f.column_nav.then(|| view! { <SideNav /> })}
                    {bare.then(|| view! { <ToolSwitch /> })}
                    {f.column_search.then(|| view! { <ColumnSearch /> })}
                    {inner}
                    {f.status_in_column.then(|| view! { <ColumnFoot /> })}
                }
            };
            // The changes / terminals pane goes with a conversation, not with Settings or Hosts.
            let chatting =
                Memo::new(move |_| tool.get().is_chat_tool() || in_plugin.get().is_some());
            let main = move |f: Frame, inner: AnyView| {
                view! {
                    <div class="fill main-split" class:stacked=f.aside_bottom>
                        <div class="fill main rel">
                            {f.tabs.then(|| view! { <SessionTabs /> })}
                            {inner}
                        </div>
                        {move || (f.aside && chatting.get()).then(|| view! { <Sizer pane=Pane::Aside /> <Aside /> })}
                    </div>
                }
            };
            view! {
                <div class="root">
                    {move || frame.get().top_nav.then(|| view! { <TopNav /> })}
                    <div class="row fill shell-row">
                        {move || frame.get().rail.then(|| view! { <Rail /> })}
                        {move || {
                            let f = frame.get();
                            // The tools are on screen whatever the column does.
                            let outside = f.rail || f.top_nav || f.dock;
                            if full.get() {
                                // A full-window tool keeps the layout's way out: the rail, else
                                // the column's nav (with no panel), else the drawer toggle.
                                let nav_only = move || view! { <div class="fill"></div> }.into_any();
                                view! {
                                    {(!outside && f.column).then(|| view! {
                                        <div class="side" class:tablet=tablet>{parts(f, nav_only())}</div>
                                    })}
                                    <div class="fill full rel">
                                        {(!outside && !f.column).then(|| view! { <DrawerToggle /> })}
                                        {side}
                                        {move || (!outside && !f.column && ui.list_open.get()).then(|| view! {
                                            <div class="scrim m-fade-in" on:click=move |_| ui.list_open.set(false)></div>
                                            <div class="side drawer">{parts(f, nav_only())}</div>
                                        })}
                                    </div>
                                }
                                .into_any()
                            } else if f.column {
                                // Settings: its scope tabs span the side column and the page.
                                view! {
                                    <div class="fill set-frame" class:tabbed=move || hoisted.get()>
                                        {move || hoisted.get().then(|| view! { <views::settings::SettingsTabs /> })}
                                        <div class="row fill set-frame-row">
                                            <div class="side" class:tablet=tablet class:hidden=side_hidden aria-hidden=move || side_hidden().to_string()>
                                                {parts(f, view! { <div class="side-in">{side}</div> }.into_any())}
                                            </div>
                                            {move || (!side_hidden()).then(|| view! { <Sizer pane=Pane::List /> })}
                                            {main(f, detail.into_any())}
                                        </div>
                                    </div>
                                }
                                .into_any()
                            } else {
                                // Not docked (portrait tablet, a focus layout, a folded sidebar):
                                // the column slides over the main pane as a drawer.
                                let inner = view! {
                                    {(!f.rail && !f.tabs && !f.dock).then(|| view! { <DrawerToggle /> })}
                                    {detail}
                                };
                                view! {
                                    <div class="fill row rel drawer-host" class:beside=move || f.dock && floating.get() == Some(true)>
                                        {main(f, inner.into_any())}
                                        {move || {
                                            if f.dock {
                                                // Floats over the page, which stays clear behind it.
                                                return floating.get().map(|stays| view! {
                                                    <super::float_list::FloatList stays=stays empty=empty>
                                                        {parts(f, side.into_any())}
                                                    </super::float_list::FloatList>
                                                }.into_any());
                                            }
                                            let has = has_detail(app);
                                            (ui.list_open.get() || !has).then(|| view! {
                                                {has.then(|| view! { <div class="scrim m-fade-in" on:click=move |_| ui.list_open.set(false)></div> })}
                                                <div class="side drawer">{parts(f, side().into_any())}</div>
                                            }.into_any())
                                        }}
                                    </div>
                                }
                                .into_any()
                            }
                        }}
                    </div>
                    {move || frame.get().dock.then(|| view! { <Dock /> })}
                    {move || frame.get().status_bar.then(|| view! { <StatusBar /> })}
                </div>
            }
            .into_any()
        }
    }
}

#[cfg(test)]
mod missing_tests {
    use super::{lookup_of, Lookup};
    use frogg_client_core::protocol::outbound::FetchAgentResponsePayload;
    use serde_json::{json, Value};

    fn payload(agent: Value, error: Option<&str>) -> FetchAgentResponsePayload {
        FetchAgentResponsePayload {
            request_id: "r".into(),
            agent,
            project: None,
            error: error.map(str::to_owned),
        }
    }

    #[test]
    fn an_archived_session_is_found_not_home() {
        let a = json!({"id":"a1","provider":"claude","cwd":"/x","status":"idle","title":"t",
            "createdAt":"t","updatedAt":"t","archivedAt":"2026-12-01T00:00:00Z",
            "pendingPermissions":[],"capabilities":{}});
        match lookup_of(Ok(payload(a, None))) {
            Lookup::Found(s) => {
                assert_eq!(s.agent.id, "a1");
                assert!(s.agent.archived_at.is_some());
            }
            other => panic!("expected Found, got {other:?}"),
        }
    }

    #[test]
    fn a_deleted_session_is_gone() {
        assert_eq!(lookup_of(Ok(payload(Value::Null, None))), Lookup::Gone);
        assert_eq!(
            lookup_of(Ok(payload(Value::Null, Some("Agent not found: a1")))),
            Lookup::Gone
        );
    }

    #[test]
    fn a_failed_request_says_why() {
        assert_eq!(
            lookup_of(Err("timed out".into())),
            Lookup::Failed("timed out".into())
        );
    }
}

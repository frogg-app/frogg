//! Project dialogs: add (an existing folder, a new folder or a clone, on any online host), rename
//! and remove; plus the project menu every project surface shares (card, session-list header,
//! project home). None of it needs a session or a provider.

use leptos::prelude::*;
use leptos::task::spawn_local;

use super::folder::FolderBrowser;
use super::menus::{Entry, Toggle};
use super::project_home::{run, Act};
use crate::components::{Button, ButtonKind, Ico, Icon, Seg, Sheet as Dialog, TextInput};
use crate::i18n::{t, t_with};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::projects::{self, local, Project};
use crate::state::sessions::{self as list, paths, Sheet};
use crate::state::Conn;

fn tr(key: &'static str) -> Signal<String> {
    Signal::derive(move || t(key).to_owned())
}

fn err_line(e: RwSignal<Option<String>>) -> impl IntoView {
    move || {
        e.get()
            .map(|t| view! { <span class="t-mono sheet-err">{t}</span> })
    }
}

/// `server_info.features.<name>` on a given host (reactive on its link).
fn host_feature(host: &str, name: &str) -> bool {
    let app = crate::state::get();
    app.conn.link(host).conn == Conn::Online
        && app
            .conn
            .client_of(host)
            .is_some_and(|c| c.has_feature(name))
}

/// The project's actions, shared by its card, its session-list header and its home.
pub fn project_menu(p: &Project, with_home: bool) -> Vec<Entry> {
    let l = list::get();
    let act = |a: Act| {
        let p = p.clone();
        move || run(a, &p)
    };
    let mut out = vec![
        Entry::Head(p.name()),
        Entry::item(t("proj.new_session"), act(Act::NewSession)).icon(Ico::Plus),
        Entry::item(t("proj.new_terminal"), act(Act::NewTerminal)).icon(Ico::SquareTerminal),
        Entry::item(t("proj.files"), act(Act::Files)).icon(Ico::Files),
        Entry::item(t("proj.scm"), act(Act::Scm)).icon(Ico::GitBranch),
        Entry::item(t("proj.scripts"), act(Act::Scripts)).icon(Ico::Play),
    ];
    let folder = p.project_root_path.clone();
    out.push(
        Entry::item(t("proj.import"), move || {
            l.open(Sheet::ImportFrom(folder.clone()))
        })
        .icon(Ico::Upload),
    );
    out.push(Entry::Sep);
    if with_home {
        let id = p.project_id.clone();
        out.push(
            Entry::item(t("proj.home"), move || {
                crate::state::get().ui.open_project(id.clone())
            })
            .icon(Ico::House),
        );
    }
    let ws = projects::get()
        .workspaces
        .with_untracked(|w| projects::root_workspace(p, w.values()));
    if let Some(w) = ws {
        let short = crate::views::chat::mentions::workspace_short_id(&w.id);
        let hint = short.clone();
        out.push(
            Entry::item(t("proj.copy_workspace_id"), move || {
                super::menus::copy(short.clone())
            })
            .hint(hint)
            .icon(Ico::Copy),
        );
        out.push(Entry::Sep);
    }
    let (r, x) = (p.clone(), p.clone());
    out.push(
        Entry::item(t("proj.rename"), move || {
            l.open(Sheet::RenameProject(r.clone()))
        })
        .icon(Ico::Pencil),
    );
    out.push(
        Entry::item(t("proj.remove"), move || {
            l.open(Sheet::RemoveProject(x.clone()))
        })
        .icon(Ico::Trash2)
        .danger(),
    );
    out
}

/// Mount once (with the other session sheets).
#[component]
pub fn ProjectSheets() -> impl IntoView {
    view! {
        <AddProjectDialog />
        <RenameProjectDialog />
        <RemoveProjectDialog />
    }
}

/// After a folder became a project: says so when Claude, Codex or another provider already has
/// conversations there, and offers to bring them in.
fn offer_import(client: frogg_client_core::DaemonClient, folder: String) {
    spawn_local(async move {
        let Ok((found, _)) = projects::fetch_importable_on(&client, Some(&folder)).await else {
            return;
        };
        if found.is_empty() {
            return;
        }
        let app = crate::state::get();
        let toast = Toast::new(ToastKind::Info, t("proj.import.found"))
            .detail(t_with(
                "proj.import.found_detail",
                &[
                    ("n", &found.len().to_string()),
                    ("name", &paths::base_name(&folder)),
                ],
            ))
            .action(t("proj.import.choose"), move || {
                list::get().open(Sheet::ImportFrom(folder.clone()))
            });
        app.toasts.push(toast);
    });
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Existing,
    New,
    Clone,
}

impl Mode {
    fn key(self) -> &'static str {
        match self {
            Mode::Existing => "existing",
            Mode::New => "new",
            Mode::Clone => "clone",
        }
    }
    fn from_key(k: &str) -> Self {
        match k {
            "new" => Mode::New,
            "clone" => Mode::Clone,
            _ => Mode::Existing,
        }
    }
    /// The host feature this mode needs.
    fn feature(self) -> &'static str {
        match self {
            Mode::Existing => "projectAdd",
            Mode::New => "projectCreateDirectory",
            Mode::Clone => "projectGithubClone",
        }
    }
}

#[component]
fn AddProjectDialog() -> impl IntoView {
    let app = crate::state::get();
    let l = list::get();
    let open = Signal::derive(move || l.sheet.with(|s| s == &Some(Sheet::AddProject)));
    let host = RwSignal::new(None::<String>);
    let mode = RwSignal::new(Mode::Existing);
    let picked = RwSignal::new(None::<String>);
    let cwd = RwSignal::new(None::<String>);
    let err = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let path = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let folder = RwSignal::new(String::new());
    let repo = RwSignal::new(String::new());
    // The name follows the folder until you type your own.
    let name_edited = RwSignal::new(false);
    let start_session = RwSignal::new(false);
    let browsed = move || picked.get().or_else(|| cwd.get());
    Effect::new(move |_| {
        if let Some(b) = browsed() {
            path.set(b);
        }
    });
    let base = move || match mode.get() {
        Mode::Existing => paths::base_name(&paths::typed(&path.get())),
        Mode::New => folder.get().trim().to_owned(),
        Mode::Clone => projects::clone_folder_name(&repo.get()).unwrap_or_default(),
    };
    Effect::new(move |_| {
        let b = base();
        if !name_edited.get_untracked() {
            name.set(b);
        }
    });
    Effect::new(move |_| {
        if open.get() {
            host.set(app.hosts.active_id.get_untracked());
            mode.set(Mode::Existing);
            err.set(None);
            busy.set(false);
            name_edited.set(false);
            start_session.set(false);
            folder.set(String::new());
            repo.set(String::new());
        }
    });
    // A new host lists its own folders.
    Effect::new(move |prev: Option<Option<String>>| {
        let h = host.get();
        if prev.is_some_and(|p| p != h) {
            picked.set(None);
            cwd.set(None);
            path.set(String::new());
        }
        h
    });
    let online_hosts = Memo::new(move |_| {
        app.hosts
            .hosts
            .get()
            .into_iter()
            .filter(|h| app.conn.link(&h.id).conn == Conn::Online)
            .collect::<Vec<_>>()
    });
    let supports = move |m: Mode| host.get().is_some_and(|h| host_feature(&h, m.feature()));
    let target = move || Some(paths::typed(&path.get())).filter(|t| !t.is_empty());
    // What the primary button would create, or why it cannot yet.
    let problem = move || -> Option<String> {
        if !supports(mode.get()) {
            return Some(t("proj.add.unsupported").to_owned());
        }
        target()?;
        match mode.get() {
            Mode::Existing => None,
            Mode::New => projects::folder_name_problem(&folder.get()).map(|k| t(k).to_owned()),
            Mode::Clone => projects::clone_folder_name(&repo.get())
                .is_none()
                .then(|| t("proj.add.err_repo").to_owned()),
        }
    };
    let ready = move || target().is_some() && problem().is_none();
    let preview = move || {
        let parent = target()?;
        let sep = if parent.contains('\\') && !parent.contains('/') {
            "\\"
        } else {
            "/"
        };
        let leaf = match mode.get() {
            Mode::Existing => return None,
            Mode::New => folder.get().trim().to_owned(),
            Mode::Clone => projects::clone_folder_name(&repo.get())?,
        };
        (!leaf.is_empty()).then(|| {
            t_with(
                "proj.add.will_create",
                &[(
                    "path",
                    &format!("{}{sep}{leaf}", parent.trim_end_matches(['/', '\\'])),
                )],
            )
        })
    };
    let add = move || {
        if busy.get_untracked() || !ready() {
            return;
        }
        let Some(t_) = target() else { return };
        let Some(h) = host.get_untracked() else {
            return;
        };
        let Some(c) = app.conn.client_of(&h).filter(|c| c.is_connected()) else {
            err.set(Some(t("proj.add.offline").to_owned()));
            return;
        };
        let m = mode.get_untracked();
        let label = name.get_untracked().trim().to_owned();
        let fresh = base();
        let new_folder = folder.get_untracked();
        let remote = repo.get_untracked();
        let start = start_session.get_untracked();
        busy.set(true);
        err.set(None);
        spawn_local(async move {
            let r = match m {
                Mode::Existing => projects::add_project(&c, &t_).await,
                Mode::New => projects::create_project(&c, &t_, &new_folder).await,
                Mode::Clone => projects::clone_project(&c, &remote, &t_).await,
            };
            match r {
                Ok(id) => {
                    if let Some(id) = &id {
                        if !label.is_empty() && label != fresh {
                            if let Err(e) = projects::rename_project(&c, id, &label).await {
                                leptos::logging::warn!("could not name the project: {e}");
                            }
                        }
                    }
                    busy.set(false);
                    l.close();
                    if app.hosts.active_id.get_untracked().as_deref() != Some(h.as_str()) {
                        app.conn.activate(&h);
                    }
                    if m == Mode::Existing && !start {
                        offer_import(c, t_);
                    }
                    if let Some(id) = id {
                        app.ui.open_project(id.clone());
                        if start {
                            app.ui.new_session_in(id);
                        }
                    }
                }
                Err(e) => {
                    busy.set(false);
                    err.set(Some(e));
                }
            }
        });
    };
    let modes = move || {
        vec![
            (
                Mode::Existing.key().to_owned(),
                t("proj.add.mode_existing").to_owned(),
            ),
            (
                Mode::New.key().to_owned(),
                t("proj.add.mode_new").to_owned(),
            ),
            (
                Mode::Clone.key().to_owned(),
                t("proj.add.mode_clone").to_owned(),
            ),
        ]
    };
    let busy_label = move || match mode.get() {
        Mode::Existing => t("proj.add.adding"),
        Mode::New => t("proj.add.creating"),
        Mode::Clone => t("proj.add.cloning"),
    };
    let idle_label = move || match mode.get() {
        Mode::Existing => t("proj.add.submit"),
        Mode::New => t("proj.add.submit_new"),
        Mode::Clone => t("proj.add.submit_clone"),
    };
    view! {
        <Dialog open=open on_close=Callback::new(move |_| l.close()) title=t("proj.add.title").to_string() width=740.0>
            <div class="addproj">
                <div class="addproj-row">
                    <span class="t-label">{move || t("proj.add.host")}</span>
                    <div class="pj-hosts addproj-hosts" role="tablist" aria-label=move || t("proj.add.host")>
                        {move || {
                            let list = online_hosts.get();
                            if list.is_empty() {
                                return view! { <span class="faint">{t("proj.add.no_hosts")}</span> }.into_any();
                            }
                            list.into_iter().map(|h| {
                                let id = h.id.clone();
                                let on = move || host.get().as_deref() == Some(id.as_str());
                                let id2 = h.id.clone();
                                view! {
                                    <button
                                        class="pj-host cut"
                                        class:on=on.clone()
                                        style="--c:5px"
                                        role="tab"
                                        aria-selected=move || on().to_string()
                                        on:click=move |_| host.set(Some(id2.clone()))
                                    >
                                        <Icon ico=Ico::Server size=12.0 />
                                        {h.name}
                                    </button>
                                }
                            }).collect_view().into_any()
                        }}
                    </div>
                </div>
                {move || open.get().then(|| view! {
                    <Seg
                        options=modes()
                        value=Signal::derive(move || mode.get().key().to_owned())
                        on_change=Callback::new(move |k: String| {
                            mode.set(Mode::from_key(&k));
                            name_edited.set(false);
                            err.set(None);
                        })
                        class="addproj-modes"
                    />
                })}
                {move || (mode.get() == Mode::Clone).then(|| view! {
                    <label class="addproj-row">
                        <span class="t-label">{t("proj.add.repo")}</span>
                        <TextInput value=repo mono=true autofocus=true placeholder=t("proj.add.repo_ph").to_string() on_enter=Callback::new(move |_| add()) />
                    </label>
                })}
                <label class="addproj-row">
                    <span class="t-label">{move || if mode.get() == Mode::Existing { t("proj.add.path") } else { t("proj.add.parent") }}</span>
                    <TextInput value=path mono=true placeholder="/path/to/folder" on_enter=Callback::new(move |_| add()) />
                </label>
                <div class="addproj-browse">
                    {move || {
                        let h = host.get();
                        (open.get() && h.is_some()).then(|| view! {
                            <FolderBrowser picked=picked cwd=cwd host_id=h on_select=Callback::new(move |_| if mode.get_untracked() == Mode::Existing { add() }) />
                        })
                    }}
                </div>
                {move || (mode.get() == Mode::New).then(|| view! {
                    <label class="addproj-row">
                        <span class="t-label">{t("proj.add.folder")}</span>
                        <TextInput value=folder mono=true autofocus=true placeholder=t("proj.add.folder_ph").to_string() on_enter=Callback::new(move |_| add()) />
                    </label>
                })}
                {move || preview().map(|p| view! { <span class="t-mono addproj-preview">{p}</span> })}
                <label class="addproj-row">
                    <span class="t-label">{move || t("proj.add.name")}</span>
                    <input
                        class="input"
                        spellcheck="false"
                        autocomplete="off"
                        prop:value=move || name.get()
                        on:input=move |ev| {
                            name_edited.set(true);
                            name.set(event_target_value(&ev));
                        }
                    />
                </label>
                <div class="addproj-check">
                    <Toggle value=start_session on_change=Callback::new(move |v| start_session.set(v)) />
                    <span class="addproj-check-t" on:click=move |_| start_session.update(|v| *v = !*v)>
                        {move || t("proj.add.start_session")}
                    </span>
                    <span class="addproj-check-h">{move || t("proj.add.start_session_hint")}</span>
                </div>
            </div>
            {move || {
                // Only explain a block once the user has given a target.
                target().and(problem()).map(|p| view! { <span class="t-mono sheet-err">{p}</span> })
            }}
            {err_line(err)}
            <div class="sheet-actions">
                <span class="sheet-foot">{move || t("proj.add.foot")}</span>
                <Button label=tr("common.cancel") on_press=Callback::new(move |_| l.close()) />
                <Button
                    label=Signal::derive(move || if busy.get() { busy_label().to_owned() } else { idle_label().to_owned() })
                    kind=ButtonKind::Primary
                    disabled=Signal::derive(move || busy.get() || !ready())
                    on_press=Callback::new(move |_| add())
                />
            </div>
        </Dialog>
    }
}

fn sheet_project(f: fn(&Sheet) -> Option<&Project>) -> Memo<Option<Project>> {
    let l = list::get();
    Memo::new(move |_| l.sheet.with(|s| s.as_ref().and_then(f).cloned()))
}

#[component]
fn RenameProjectDialog() -> impl IntoView {
    let l = list::get();
    let target = sheet_project(|s| match s {
        Sheet::RenameProject(p) => Some(p),
        _ => None,
    });
    let open = Signal::derive(move || target.with(Option::is_some));
    let name = RwSignal::new(String::new());
    let err = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        if let Some(p) = target.get() {
            name.set(p.name());
            err.set(None);
            busy.set(false);
        }
    });
    let save = move || {
        let Some(p) = target.get_untracked() else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        let n = name.get_untracked();
        if local::is_local(&p) {
            err.set(Some(t("proj.rename.local").to_owned()));
            return;
        }
        busy.set(true);
        spawn_local(async move {
            let r = match projects::need() {
                Ok(c) => projects::rename_project(&c, &p.project_id, &n).await,
                Err(e) => Err(e),
            };
            busy.set(false);
            match r {
                Ok(()) => l.close(),
                Err(e) => err.set(Some(e)),
            }
        });
    };
    view! {
        <Dialog open=open on_close=Callback::new(move |_| l.close()) title=t("proj.rename.title").to_string()>
            <span class="faint t-mono">{move || target.get().map(|p| paths::tilde(&p.project_root_path))}</span>
            <TextInput value=name placeholder=t("proj.rename.ph").to_string() autofocus=true on_enter=Callback::new(move |_| save()) />
            {err_line(err)}
            <div class="sheet-actions">
                <Button label=tr("common.cancel") on_press=Callback::new(move |_| l.close()) />
                <Button
                    label=tr("proj.rename.submit")
                    kind=ButtonKind::Primary
                    disabled=Signal::derive(move || busy.get())
                    on_press=Callback::new(move |_| save())
                />
            </div>
        </Dialog>
    }
}

#[component]
fn RemoveProjectDialog() -> impl IntoView {
    let app = crate::state::get();
    let l = list::get();
    let d = projects::get();
    let target = sheet_project(|s| match s {
        Sheet::RemoveProject(p) => Some(p),
        _ => None,
    });
    let open = Signal::derive(move || target.with(Option::is_some));
    let err = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        if open.get() {
            err.set(None);
            busy.set(false);
        }
    });
    let sessions = Memo::new(move |_| {
        let Some(p) = target.get() else { return 0 };
        app.sessions()
            .iter()
            .filter(|s| {
                super::menus::project_id_of(s, &d).as_deref() == Some(p.project_id.as_str())
            })
            .count()
    });
    // The host can drop it (archiving its sessions); without that, or for a folder only this
    // device lists, it leaves this device's list instead.
    let on_host = move || {
        target.get().is_some_and(|p| !local::is_local(&p))
            && crate::state::config::feature("projectRemove") == Some(true)
    };
    let remove = move || {
        let Some(p) = target.get_untracked() else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        let Some(h) = app.hosts.active_id.get_untracked() else {
            return;
        };
        let leave_scope = move |id: &str| {
            if l.scope.get_untracked() == id {
                l.scope.set("all".into());
            }
        };
        if local::is_local(&p) {
            local::remove(&h, &p.project_root_path);
            leave_scope(&p.project_id);
            l.close();
            return;
        }
        if crate::state::config::feature_untracked("projectRemove") != Some(true) {
            local::hide(&h, &p.project_root_path, true);
            leave_scope(&p.project_id);
            l.close();
            return;
        }
        busy.set(true);
        err.set(None);
        spawn_local(async move {
            let r = match projects::need() {
                Ok(c) => projects::remove_project(&c, &p.project_id).await,
                Err(e) => Err(e),
            };
            busy.set(false);
            match r {
                Ok(()) => {
                    // Forget any device-local pin or listing of the same folder.
                    local::remove(&h, &p.project_root_path);
                    leave_scope(&p.project_id);
                    l.close();
                }
                Err(e) => err.set(Some(e)),
            }
        });
    };
    view! {
        <Dialog open=open on_close=Callback::new(move |_| l.close()) title=t("proj.remove.title").to_string()>
            {move || target.get().map(|p| {
                let n = sessions.get();
                let body = if !on_host() {
                    t("proj.remove.body_device").to_owned()
                } else if n > 0 {
                    t_with("proj.remove.body_sessions", &[("n", &n.to_string())])
                } else {
                    t("proj.remove.body").to_owned()
                };
                view! {
                    <div class="rmproj">
                        <span class="t-display rmproj-name">{p.name()}</span>
                        <span class="faint t-mono">{paths::tilde(&p.project_root_path)}</span>
                        <span class="rmproj-body">{body}</span>
                        <span class="faint rmproj-files">{t("proj.remove.files_stay")}</span>
                    </div>
                }
            })}
            {err_line(err)}
            <div class="sheet-actions">
                <Button label=tr("common.cancel") on_press=Callback::new(move |_| l.close()) />
                <Button
                    label=Signal::derive(move || if busy.get() { t("proj.remove.removing").to_owned() } else { t("proj.remove.submit").to_owned() })
                    kind=ButtonKind::Danger
                    disabled=Signal::derive(move || busy.get())
                    on_press=Callback::new(move |_| remove())
                />
            </div>
        </Dialog>
    }
}

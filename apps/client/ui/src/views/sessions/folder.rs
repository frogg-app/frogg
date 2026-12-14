//! Host folder browser, design B1 (new-session file-browser mockup): a sidebar of Places,
//! Favourites and Recent beside a breadcrumb, a filter that doubles as path entry, and a list of
//! folders (git repos in mint with branch and changed count, child counts) with files dimmed.
//! `picked` is the highlighted folder; `cwd` the listed one, so a picker can use it when nothing
//! inside is picked. [`FolderSheet`] stacks it as a sheet with the shortcut footer.
//!
//! Keys: ↑↓ move, → open, ← up, Enter select, `/` filter, Ctrl+L path, Ctrl+H hidden,
//! Ctrl+Shift+N new folder.

use std::collections::HashMap;

use leptos::html;
use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen::{JsCast, JsValue};

use crate::components::{Button, ButtonKind, Ico, Icon, Sheet, SkeletonRows, TextInput};
use crate::state::projects::{self, FolderEntry};
use crate::state::sessions::paths;

/// The listing above a Windows host's drive roots.
const DRIVES: &str = "";
/// Client pref: favourite folders, per host id.
const FAV_KEY: &str = "folderFavourites";
const RECENT_MAX: usize = 5;

type Favs = Option<HashMap<String, Vec<String>>>;

/// Whether filter text reads as a path to go to rather than a name filter.
pub fn looks_like_path(t: &str) -> bool {
    let t = t.trim();
    t.starts_with(['/', '~', '\\']) || paths::is_windows(t) || t.contains(['/', '\\'])
}

/// `/home/me/x` → `/home/me`; `C:\Users\me\x` → `C:\Users\me`.
pub fn home_of(p: &str) -> Option<String> {
    if paths::is_windows(p) {
        let parts: Vec<&str> = p.split('\\').collect();
        return (parts.len() >= 3 && parts[1].eq_ignore_ascii_case("users"))
            .then(|| parts[..3].join("\\"));
    }
    let parts: Vec<&str> = p.split('/').collect();
    (parts.len() >= 3 && parts[0].is_empty() && (parts[1] == "home" || parts[1] == "Users"))
        .then(|| parts[..3].join("/"))
}

/// Breadcrumb segments after the host: (label, path).
pub fn crumbs(p: &str) -> Vec<(String, String)> {
    let win = paths::is_windows(p);
    let mut out = Vec::new();
    let mut acc = String::new();
    for (i, seg) in p.split(if win { '\\' } else { '/' }).enumerate() {
        if seg.is_empty() {
            continue;
        }
        acc = if win && i == 0 {
            format!("{seg}\\")
        } else if win && acc.ends_with('\\') {
            format!("{acc}{seg}")
        } else if win {
            format!("{acc}\\{seg}")
        } else {
            format!("{acc}/{seg}")
        };
        out.push((seg.to_owned(), acc.clone()));
    }
    out
}

fn human_size(n: u64) -> String {
    match n {
        n if n < 1024 => format!("{n} B"),
        n if n < 1024 * 1024 => format!("{} KB", n / 1024),
        n => format!("{:.1} MB", n as f64 / 1_048_576.0),
    }
}

/// A side entry's caption: its parent folder, `~`-shortened.
fn side_sub(p: &str) -> String {
    paths::tilde(&paths::parent(p))
}

fn drive_entries(l: Vec<projects::DirEntry>) -> Vec<FolderEntry> {
    l.into_iter()
        .map(|e| FolderEntry {
            name: e.name,
            path: e.path,
            dir: true,
            ..Default::default()
        })
        .collect()
}

#[component]
pub fn FolderBrowser(
    picked: RwSignal<Option<String>>,
    cwd: RwSignal<Option<String>>,
    /// The host to browse; the active host when None.
    host_id: Option<String>,
    /// A folder to start beside (its parent is listed); defaults to the first project's.
    #[prop(optional)]
    from: Option<String>,
    /// That host's project roots, marked "already added"; the active host's when omitted.
    #[prop(optional, into)]
    project_paths: Option<Signal<Vec<String>>>,
    /// Enter (or a double click) selects.
    #[prop(optional, into)]
    on_select: Option<Callback<()>>,
    /// Show the Places / Favourites / Recent sidebar.
    #[prop(optional)]
    sidebar: bool,
    /// Filled with a callback that dismisses the new-folder row or the filter; true when it did.
    #[prop(optional)]
    escape: Option<StoredValue<Option<Callback<(), bool>>>>,
) -> impl IntoView {
    let app = crate::state::get();
    let prefs = app.prefs;
    let d = projects::get();
    let host_key = StoredValue::new(
        host_id
            .clone()
            .or_else(|| app.active_host())
            .unwrap_or_default(),
    );
    let host_id = StoredValue::new(host_id);
    let client = move || match host_id.get_value() {
        Some(h) => app
            .conn
            .client_of(&h)
            .ok_or_else(|| "Host offline".to_owned()),
        None => projects::need(),
    };
    let host_name = move || {
        match host_id.get_value() {
            Some(h) => app.hosts.find(&h).map(|x| x.name),
            None => app.conn.active_link().server_name,
        }
        .unwrap_or_else(|| "host".into())
    };
    let roots = Signal::derive(move || match project_paths {
        Some(p) => p.get(),
        None => d
            .projects
            .with(|ps| ps.iter().map(|p| p.project_root_path.clone()).collect()),
    });
    let start = from
        .or_else(|| roots.get_untracked().first().cloned())
        .map(|s| paths::parent(&s))
        .unwrap_or_else(|| "/".into());
    let home = StoredValue::new(
        std::iter::once(start.clone())
            .chain(roots.get_untracked())
            .find_map(|p| home_of(&p)),
    );
    let dir = RwSignal::new(start.clone());
    let abs = RwSignal::new(start);
    let entries = RwSignal::new(None::<Vec<FolderEntry>>);
    let err = RwSignal::new(None::<String>);
    let filter = RwSignal::new(String::new());
    let new_open = RwSignal::new(false);
    let new_text = RwSignal::new(String::new());
    let show_hidden = RwSignal::new(prefs.get_untracked::<bool>("hiddenFolders"));
    let drive_list = RwSignal::new(Vec::<FolderEntry>::new());
    let filter_ref = NodeRef::<html::Input>::new();
    let scroll_ref = NodeRef::<html::Div>::new();
    let root_ref = NodeRef::<html::Div>::new();
    let seq = StoredValue::new(0u32);

    let favs = Signal::derive(move || {
        prefs
            .get::<Favs>(FAV_KEY)
            .and_then(|m| m.get(&host_key.get_value()).cloned())
            .unwrap_or_default()
    });
    let toggle_fav = move |p: String| {
        let mut m = prefs.get_untracked::<Favs>(FAV_KEY).unwrap_or_default();
        let l = m.entry(host_key.get_value()).or_default();
        if let Some(i) = l.iter().position(|x| *x == p) {
            l.remove(i);
        } else {
            l.push(p);
        }
        prefs.set(FAV_KEY, m);
    };
    let recent = Signal::derive(move || {
        let mut out: Vec<String> = Vec::new();
        let k = host_key.get_value();
        let cwds = app.agents.list(Some(&k)).into_iter().map(|s| s.agent.cwd);
        for p in cwds.chain(roots.get()) {
            if !p.is_empty() && !out.contains(&p) {
                out.push(p);
            }
            if out.len() >= RECENT_MAX {
                break;
            }
        }
        out
    });

    let load = move |target: String, select: Option<String>| {
        entries.set(None);
        err.set(None);
        picked.set(select);
        cwd.set(None);
        seq.update_value(|s| *s += 1);
        let mine = seq.get_value();
        let c = match client() {
            Ok(c) => c,
            Err(e) => {
                entries.set(Some(Vec::new()));
                err.set(Some(e));
                return;
            }
        };
        spawn_local(async move {
            if target == DRIVES {
                let list = projects::list_drives(&c).await;
                if seq.try_get_value() == Some(mine) {
                    abs.set(DRIVES.into());
                    entries.set(Some(drive_entries(list)));
                }
                return;
            }
            let res = projects::list_folder(&c, &target).await;
            if seq.try_get_value() != Some(mine) {
                return;
            }
            match res {
                Ok((path, list)) => {
                    abs.set(path.clone());
                    entries.set(Some(list));
                    cwd.set(Some(path));
                }
                Err(e) => {
                    abs.set(target);
                    entries.set(Some(Vec::new()));
                    err.set(Some(e));
                }
            }
        });
    };
    Effect::new(move |_| load(dir.get(), None));
    // A Windows host lists its drives under Places.
    Effect::new(move |_| {
        if !sidebar || !paths::is_windows(&abs.get()) || !drive_list.with_untracked(Vec::is_empty) {
            return;
        }
        let Ok(c) = client() else { return };
        spawn_local(async move {
            let l = projects::list_drives(&c).await;
            drive_list.try_set(drive_entries(l));
        });
    });
    // Arrow keys work as soon as the browser opens.
    Effect::new(move |_| {
        if let Some(r) = root_ref.get() {
            let _ = r.focus();
        }
    });

    let drives = move || abs.get() == DRIVES;
    let windows = move || paths::is_windows(&abs.get());
    let path_mode = move || looks_like_path(&filter.get());
    let unhidden = Memo::new(move |_| {
        let win = windows();
        let all = show_hidden.get();
        entries
            .get()
            .unwrap_or_default()
            .into_iter()
            .filter(|e| all || !e.hidden(win))
            .collect::<Vec<_>>()
    });
    let query = move || {
        if path_mode() {
            String::new()
        } else {
            filter.get().trim().to_lowercase()
        }
    };
    let visible = Memo::new(move |_| {
        let q = query();
        unhidden
            .get()
            .into_iter()
            .filter(|e| q.is_empty() || e.name.to_lowercase().contains(&q))
            .collect::<Vec<_>>()
    });
    let can_up = move || {
        let a = abs.get();
        !drives() && (paths::is_windows(&a) || paths::parent(&a) != a)
    };
    let up = move || {
        let a = abs.get_untracked();
        if a == DRIVES {
            return;
        }
        filter.set(String::new());
        if paths::is_windows(&a) && paths::is_drive_root(&a) {
            dir.set(DRIVES.into());
        } else {
            dir.set(paths::parent(&a));
        }
    };
    let go = move |p: String| {
        filter.set(String::new());
        new_open.set(false);
        if dir.get_untracked() == p {
            load(p, None);
        } else {
            dir.set(p);
        }
    };
    let go_root = move || go(if windows() { DRIVES.into() } else { "/".into() });
    let move_cursor = move |delta: i32| {
        let folders: Vec<String> = visible
            .with_untracked(|v| v.iter().filter(|e| e.dir).map(|e| e.path.clone()).collect());
        if folders.is_empty() {
            return;
        }
        let cur = picked
            .get_untracked()
            .and_then(|p| folders.iter().position(|x| *x == p));
        let n = folders.len() as i32;
        let next = match cur {
            None if delta > 0 => 0,
            None => n - 1,
            Some(i) => (i as i32 + delta).clamp(0, n - 1),
        };
        picked.set(Some(folders[next as usize].clone()));
    };
    let select = move || {
        if let Some(cb) = on_select {
            cb.run(());
        }
    };
    let focus_filter = move || {
        if let Some(i) = filter_ref.get_untracked() {
            let _ = i.focus();
        }
    };
    let toggle_hidden = move || {
        show_hidden.update(|h| *h = !*h);
        prefs.set("hiddenFolders", show_hidden.get_untracked());
    };
    let create_dir = move || {
        let n = new_text.get_untracked().trim().to_owned();
        if n.is_empty() {
            return;
        }
        let Ok(c) = client() else { return };
        let parent = abs.get_untracked();
        spawn_local(async move {
            match projects::make_dir(&c, &parent, &n).await {
                Ok(()) => {
                    new_open.set(false);
                    // The new folder comes back selected, ready to use.
                    load(dir.get_untracked(), Some(paths::join(&parent, &n)));
                }
                Err(e) => err.set(Some(e)),
            }
        });
    };
    let open_new = move || {
        if drives() {
            return;
        }
        new_text.set(String::new());
        new_open.set(true);
        // The row sits at the top of the list: bring it into view however far down the list is scrolled.
        if let Some(el) = scroll_ref.get_untracked() {
            el.set_scroll_top(0);
        }
    };
    let submit_filter = move || {
        if path_mode() {
            let t = paths::typed(&filter.get_untracked());
            let t = match (t.strip_prefix('~'), home.get_value()) {
                (Some(rest), Some(h)) => format!("{h}{rest}"),
                _ => t,
            };
            go(t);
        } else {
            if picked.get_untracked().is_none() {
                move_cursor(1);
            }
            select();
        }
    };
    if let Some(e) = escape {
        e.set_value(Some(Callback::new(move |_| {
            if new_open.get_untracked() {
                new_open.set(false);
                true
            } else if !filter.get_untracked().is_empty() {
                filter.set(String::new());
                true
            } else {
                false
            }
        })));
    }

    let on_key = move |ev: web_sys::KeyboardEvent| {
        let k = ev.key();
        let ctrl = ev.ctrl_key() || ev.meta_key();
        let input = ev
            .target()
            .and_then(|t| t.dyn_into::<web_sys::HtmlInputElement>().ok());
        let in_filter = input.as_ref().is_some_and(|i| {
            filter_ref
                .get_untracked()
                .is_some_and(|f| JsValue::from(i.clone()) == JsValue::from(f))
        });
        if ctrl && ev.shift_key() && k.eq_ignore_ascii_case("n") {
            ev.prevent_default();
            open_new();
            return;
        }
        if ctrl && !ev.shift_key() && k.eq_ignore_ascii_case("h") {
            ev.prevent_default();
            toggle_hidden();
            return;
        }
        if ctrl && k.eq_ignore_ascii_case("l") {
            ev.prevent_default();
            if !drives() {
                filter.set(abs.get_untracked());
            }
            focus_filter();
            return;
        }
        // The new-folder name field keeps its own keys.
        if input.is_some() && !in_filter {
            return;
        }
        let typing = input.as_ref().is_some_and(|i| !i.value().is_empty());
        match k.as_str() {
            "/" if input.is_none() => {
                ev.prevent_default();
                focus_filter();
            }
            "ArrowDown" => {
                ev.prevent_default();
                move_cursor(1);
            }
            "ArrowUp" => {
                ev.prevent_default();
                move_cursor(-1);
            }
            "ArrowRight" if !typing => {
                if let Some(p) = picked.get_untracked() {
                    ev.prevent_default();
                    go(p);
                }
            }
            "ArrowLeft" if !typing => {
                ev.prevent_default();
                up();
            }
            "Enter" if input.is_none() => {
                ev.prevent_default();
                select();
            }
            _ => {}
        }
    };

    let side_item = move |label: String, sub: String, path: String, ico: Ico| {
        let p = path.clone();
        view! {
            <button class="fb-side-it" class:on=move || abs.get() == path on:click=move |_| go(p.clone())>
                <Icon ico=ico size=13.0 />
                <span class="fb-st">{label}</span>
                <span class="fb-sm t-mono">{sub}</span>
            </button>
        }
    };

    view! {
        <div class="fb" node_ref=root_ref tabindex="-1" on:keydown=on_key>
            <Show when=move || sidebar>
                <nav class="fb-side" aria-label="Places">
                    <span class="t-label">"Places"</span>
                    {move || home.get_value().map(|h| side_item("Home".into(), "~".into(), h, Ico::House))}
                    {move || {
                        if windows() || drives() {
                            drive_list
                                .get()
                                .into_iter()
                                .map(|e| side_item(e.name.clone(), String::new(), e.path, Ico::HardDrive))
                                .collect_view()
                                .into_any()
                        } else {
                            side_item("Root".into(), "/".into(), "/".into(), Ico::Server).into_any()
                        }
                    }}
                    <span class="t-label">"Favourites"</span>
                    {move || {
                        let f = favs.get();
                        if f.is_empty() {
                            return view! { <span class="fb-side-none">"Star a folder to pin it here."</span> }.into_any();
                        }
                        f.into_iter()
                            .map(|p| side_item(paths::base_name(&p), side_sub(&p), p, Ico::Star))
                            .collect_view()
                            .into_any()
                    }}
                    <Show when=move || recent.with(|r| !r.is_empty())>
                        <span class="t-label">"Recent"</span>
                    </Show>
                    {move || {
                        recent
                            .get()
                            .into_iter()
                            .map(|p| side_item(paths::base_name(&p), side_sub(&p), p, Ico::FolderGit2))
                            .collect_view()
                    }}
                </nav>
            </Show>
            <div class="fb-main">
                <div class="fb-pathbar">
                    <button class="icon-btn" disabled=move || !can_up() aria-label="Up one folder" on:click=move |_| up()>
                        <Icon ico=Ico::ArrowUp size=13.0 />
                    </button>
                    <div class="fb-crumbs t-mono">
                        <button class="fb-crumb fb-host" class:cur=drives on:click=move |_| go_root()>
                            <Icon ico=Ico::Server size=12.0 />
                            {host_name}
                        </button>
                        {move || {
                            let c = crumbs(&abs.get());
                            let last = c.len().saturating_sub(1);
                            c.into_iter()
                                .enumerate()
                                .map(|(i, (label, path))| {
                                    view! {
                                        <Icon ico=Ico::ChevronRight size=11.0 class="faint" />
                                        <button class="fb-crumb" class:cur=i == last on:click=move |_| go(path.clone())>{label}</button>
                                    }
                                })
                                .collect_view()
                        }}
                    </div>
                    <button class="icon-btn" aria-label="Refresh" on:click=move |_| load(dir.get_untracked(), None)>
                        <Icon ico=Ico::RefreshCw size=13.0 />
                    </button>
                </div>
                <div class="fb-tools">
                    <label class="fb-filter" class:f=move || !filter.get().is_empty()>
                        <Icon ico=Ico::Search size=13.0 class="faint" />
                        <input
                            class="input"
                            class:t-mono=path_mode
                            node_ref=filter_ref
                            placeholder="Filter, or type a path"
                            spellcheck="false"
                            autocomplete="off"
                            prop:value=move || filter.get()
                            on:input=move |ev| {
                                filter.set(event_target_value(&ev));
                                if !path_mode() {
                                    picked.set(None);
                                }
                            }
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    ev.prevent_default();
                                    submit_filter();
                                }
                            }
                        />
                        <span class="fb-kbd t-mono">
                            {move || if filter.get().is_empty() { "/" } else if path_mode() { "Enter" } else { "Esc" }}
                        </span>
                    </label>
                    <button class="fb-tog" class:on=move || show_hidden.get() aria-pressed=move || show_hidden.get().to_string() on:click=move |_| toggle_hidden()>
                        <Icon ico=Signal::derive(move || if show_hidden.get() { Ico::Eye } else { Ico::EyeOff }) size=13.0 />
                        "Hidden"
                        <span class="fb-kbd t-mono">"Ctrl+H"</span>
                    </button>
                    <button class="fb-tog" disabled=drives on:click=move |_| open_new()>
                        <Icon ico=Ico::FolderPlus size=13.0 />
                        "New folder"
                        <span class="fb-kbd t-mono">"Ctrl+Shift+N"</span>
                    </button>
                </div>
                <div class="fb-scroll" node_ref=scroll_ref role="listbox" aria-label="Folders">
                    <Show when=move || !query().is_empty() && entries.with(Option::is_some) && err.with(Option::is_none)>
                        <div class="fb-count t-mono">
                            {move || format!("{} of {} match \"{}\"", visible.with(Vec::len), unhidden.with(Vec::len), filter.get().trim())}
                        </div>
                    </Show>
                    <Show when=move || new_open.get()>
                        <div class="fb-newrow">
                            <Icon ico=Ico::FolderPlus size=13.0 class="faint" />
                            <div class="grow1">
                                <TextInput value=new_text autofocus=true placeholder="New folder name" on_enter=Callback::new(move |_| create_dir()) />
                            </div>
                            <Button label="Cancel" kind=ButtonKind::Ghost on_press=Callback::new(move |_| new_open.set(false)) />
                            <Button
                                label="Create"
                                kind=ButtonKind::Primary
                                disabled=Signal::derive(move || new_text.get().trim().is_empty())
                                on_press=Callback::new(move |_| create_dir())
                            />
                        </div>
                    </Show>
                    {move || {
                        if entries.with(Option::is_none) {
                            return view! { <div class="fb-loading"><SkeletonRows rows=6 /></div> }.into_any();
                        }
                        if let Some(e) = err.get() {
                            let denied = e.to_lowercase().contains("permission denied");
                            let detail = if denied {
                                format!("EACCES: the daemon on {} has no permission to read this folder.", host_name())
                            } else {
                                e
                            };
                            return view! {
                                <div class="fb-empty fb-err">
                                    <Icon ico=if denied { Ico::Lock } else { Ico::AlertTriangle } size=24.0 />
                                    <span class="fb-empty-title">{format!("Can't open {}", paths::tilde(&abs.get()))}</span>
                                    <span class="fb-err-detail t-mono">{detail}</span>
                                    <div class="fb-empty-acts">
                                        <Button label="Go up" icon=Ico::ArrowUp disabled=Signal::derive(move || !can_up()) on_press=Callback::new(move |_| up()) />
                                        <Button label="Retry" icon=Ico::RefreshCw on_press=Callback::new(move |_| load(dir.get_untracked(), None)) />
                                    </div>
                                </div>
                            }
                            .into_any();
                        }
                        let list = visible.get();
                        if list.is_empty() {
                            if !query().is_empty() {
                                return view! {
                                    <div class="fb-empty">
                                        <Icon ico=Ico::Search size=24.0 class="faint" />
                                        <span class="fb-empty-title">"No matches"</span>
                                        <span class="fb-empty-sub">"Nothing here matches the filter. Type a path to jump there."</span>
                                    </div>
                                }
                                .into_any();
                            }
                            let is_drives = drives();
                            let name = Some(paths::base_name(&abs.get())).filter(|n| !n.is_empty()).unwrap_or_else(|| "This folder".into());
                            return view! {
                                <div class="fb-empty">
                                    <Icon ico=if is_drives { Ico::HardDrive } else { Ico::Folder } size=24.0 class="faint" />
                                    <span class="fb-empty-title">{if is_drives { "No drives found" } else { "No folders here" }}</span>
                                    {(!is_drives).then(|| view! {
                                        <span class="fb-empty-sub">{format!("{name} is empty. Select it as the project, or make a folder inside.")}</span>
                                        <div class="fb-empty-acts">
                                            <Button label="New folder" icon=Ico::FolderPlus on_press=Callback::new(move |_| open_new()) />
                                        </div>
                                    })}
                                </div>
                            }
                            .into_any();
                        }
                        let ctx = RowCtx {
                            added: roots.get(),
                            favs: favs.get(),
                            q: query(),
                            is_drives: drives(),
                        };
                        list.into_iter()
                            .map(|e| row(e, &ctx, picked, go, select, toggle_fav))
                            .collect_view()
                            .into_any()
                    }}
                </div>
            </div>
        </div>
    }
}

struct RowCtx {
    added: Vec<String>,
    favs: Vec<String>,
    q: String,
    is_drives: bool,
}

/// The name, with the filter match underlined.
fn highlight(name: &str, q: &str) -> AnyView {
    let lower = name.to_lowercase();
    match lower
        .find(q)
        .filter(|_| !q.is_empty() && lower.len() == name.len())
    {
        Some(i) => {
            let (a, rest) = name.split_at(i);
            let (m, b) = rest.split_at(q.len());
            view! { {a.to_owned()}<span class="fb-hl">{m.to_owned()}</span>{b.to_owned()} }
                .into_any()
        }
        None => name.to_owned().into_any(),
    }
}

fn row(
    e: FolderEntry,
    ctx: &RowCtx,
    picked: RwSignal<Option<String>>,
    go: impl Fn(String) + Copy + 'static,
    select: impl Fn() + Copy + 'static,
    toggle_fav: impl Fn(String) + Copy + 'static,
) -> AnyView {
    let name = highlight(&e.name, &ctx.q);
    if !e.dir {
        return view! {
            <div class="dir-row fb-row fb-file" aria-disabled="true">
                <Icon ico=Ico::File size=13.0 />
                <span class="fb-name">{name}</span>
                <span class="fb-meta t-mono">{human_size(e.size)}</span>
            </div>
        }
        .into_any();
    }
    let is_drives = ctx.is_drives;
    let is_added = ctx.added.contains(&e.path);
    let is_fav = ctx.favs.contains(&e.path);
    let path = StoredValue::new(e.path.clone());
    let on = Memo::new(move |_| picked.with(|p| p.as_deref() == Some(path.get_value().as_str())));
    let ico = match (is_drives, e.git.is_some()) {
        (true, _) => Ico::HardDrive,
        (_, true) => Ico::FolderGit2,
        _ => Ico::Folder,
    };
    let meta = match (&e.git, e.child_count) {
        (Some(g), _) => {
            let changed = g
                .changed
                .filter(|n| *n > 0)
                .map(|n| format!(" · {n} changed"));
            view! {
                <span class="fb-branch t-mono">
                    <Icon ico=Ico::GitBranch size=10.0 />
                    {g.branch.clone().unwrap_or_else(|| "detached".into())}
                    {changed}
                </span>
            }
            .into_any()
        }
        (None, Some(0)) => view! { <span class="fb-meta">"empty"</span> }.into_any(),
        (None, Some(n)) => {
            view! { <span class="fb-meta">{format!("{n} item{}", if n == 1 { "" } else { "s" })}</span> }
                .into_any()
        }
        _ => ().into_any(),
    };
    view! {
        <div
            class="dir-row fb-row"
            class:fb-git=e.git.is_some()
            class:on=move || on.get()
            role="option"
            aria-selected=move || on.get().to_string()
            on:click=move |_| {
                if on.get_untracked() || is_drives {
                    go(path.get_value());
                } else {
                    picked.set(Some(path.get_value()));
                }
            }
            on:dblclick=move |_| {
                picked.set(Some(path.get_value()));
                select();
            }
        >
            <Icon ico=ico size=13.0 />
            <span class="fb-name">{name}</span>
            {meta}
            <span class="grow1"></span>
            {is_added.then(|| view! { <span class="fb-tag t-mono">"ALREADY ADDED"</span> })}
            {(!is_drives).then(|| view! {
                <button
                    class="icon-btn fb-go fb-star"
                    class:fav=is_fav
                    aria-label=if is_fav { "Remove from favourites" } else { "Add to favourites" }
                    on:click=move |ev| {
                        ev.stop_propagation();
                        toggle_fav(path.get_value());
                    }
                >
                    <Icon ico=Ico::Star size=12.0 />
                </button>
            })}
            <button class="icon-btn fb-go" aria-label="Open" on:click=move |ev| {
                ev.stop_propagation();
                go(path.get_value());
            }>
                <Icon ico=Ico::ChevronRight size=12.0 />
            </button>
        </div>
    }
    .into_any()
}

/// B1: the browser as a sheet stacked over the new-session dialog, with the shortcut footer and
/// Cancel / "Select ‹name›". `on_select` runs with `picked` (or `cwd`) set.
#[component]
pub fn FolderSheet(
    #[prop(into)] open: Signal<bool>,
    picked: RwSignal<Option<String>>,
    cwd: RwSignal<Option<String>>,
    host_id: Option<String>,
    #[prop(optional)] from: Option<String>,
    #[prop(optional, into)] project_paths: Option<Signal<Vec<String>>>,
    /// The caller is adding the chosen folder.
    #[prop(optional, into)]
    busy: Signal<bool>,
    #[prop(optional, into)] error: Signal<Option<String>>,
    on_cancel: Callback<()>,
    on_select: Callback<()>,
) -> impl IntoView {
    let app = crate::state::get();
    let escape = StoredValue::new(None::<Callback<(), bool>>);
    let host_id = StoredValue::new(host_id);
    let from = StoredValue::new(from);
    let host_name = move || {
        match host_id.get_value() {
            Some(h) => app.hosts.find(&h).map(|x| x.name),
            None => app.conn.active_link().server_name,
        }
        .unwrap_or_else(|| "host".into())
    };
    let ready = move || picked.get().is_some() || cwd.get().is_some();
    let choose = move || {
        if ready() && !busy.get_untracked() {
            on_select.run(());
        }
    };
    let label = Signal::derive(move || {
        if busy.get() {
            return "Adding…".to_owned();
        }
        match picked.get().or_else(|| cwd.get()) {
            Some(p) => {
                let b = paths::base_name(&p);
                format!("Select {}", if b.is_empty() { p } else { b })
            }
            None => "Select this folder".into(),
        }
    });
    // Escape clears the filter or the new-folder row before it closes the sheet.
    let close = Callback::new(move |_| {
        if escape.get_value().map(|c| c.run(())) != Some(true) {
            on_cancel.run(());
        }
    });
    let pick_cb = Callback::new(move |_| choose());
    view! {
        <Sheet open=open on_close=close width=820.0>
            <div class="fb-sheet">
                <div class="fb-head">
                    <div class="fb-head-text">
                        <span class="t-display sheet-title">"Choose project folder"</span>
                        <span class="fb-sub t-mono">{move || format!("on {} · browsing the host, not this device", host_name())}</span>
                    </div>
                    <button class="icon-btn" aria-label="Close" on:click=move |_| on_cancel.run(())>
                        <Icon ico=Ico::X size=16.0 />
                    </button>
                </div>
                <div class="fb-split">
                    {move || {
                        let paths = project_paths.unwrap_or_default();
                        match from.get_value() {
                            Some(f) => view! {
                                <FolderBrowser picked=picked cwd=cwd host_id=host_id.get_value() from=f project_paths=paths on_select=pick_cb sidebar=true escape=escape />
                            }
                            .into_any(),
                            None => view! {
                                <FolderBrowser picked=picked cwd=cwd host_id=host_id.get_value() project_paths=paths on_select=pick_cb sidebar=true escape=escape />
                            }
                            .into_any(),
                        }
                    }}
                </div>
                {move || error.get().map(|e| view! { <span class="t-mono sheet-err fb-foot-err">{e}</span> })}
                <div class="fb-foot">
                    <div class="fb-keys t-mono">
                        <span class="fb-kbd">"↑↓"</span>"move"
                        <span class="fb-kbd">"→"</span>"open"
                        <span class="fb-kbd">"←"</span>"up"
                        <span class="fb-kbd">"Enter"</span>"select"
                        <span class="fb-kbd">"Ctrl+L"</span>"path"
                    </div>
                    <span class="grow1"></span>
                    <Button label="Cancel" kind=ButtonKind::Ghost on_press=Callback::new(move |_| on_cancel.run(())) />
                    <Button
                        label=label
                        kind=ButtonKind::Primary
                        kbd="Enter"
                        disabled=Signal::derive(move || busy.get() || !ready())
                        on_press=pick_cb
                    />
                </div>
            </div>
        </Sheet>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn crumbs_unix_and_windows() {
        assert_eq!(
            crumbs("/home/me/x"),
            pairs(&[("home", "/home"), ("me", "/home/me"), ("x", "/home/me/x")])
        );
        assert!(crumbs("/").is_empty());
        assert_eq!(
            crumbs("C:\\Users\\me"),
            pairs(&[
                ("C:", "C:\\"),
                ("Users", "C:\\Users"),
                ("me", "C:\\Users\\me")
            ])
        );
    }

    #[test]
    fn path_detection_and_home() {
        assert!(looks_like_path("/etc"));
        assert!(looks_like_path("~/x"));
        assert!(looks_like_path("D:\\"));
        assert!(!looks_like_path("fr"));
        assert_eq!(home_of("/home/me/a/b").as_deref(), Some("/home/me"));
        assert_eq!(
            home_of("C:\\Users\\me\\x").as_deref(),
            Some("C:\\Users\\me")
        );
        assert_eq!(home_of("/srv/x"), None);
    }
}

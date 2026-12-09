//! "This client" in the Plugins panel (#184; ui-next `plugins/client-target.tsx`,
//! `hybrid-client.tsx`, `view-frame.tsx`): client plugins installed on this device, the
//! client-scope catalog with on-device verification and consent, a hybrid plugin's client half,
//! and sandboxed plugin views.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use wasm_bindgen::JsCast;

use super::plugins::{capability_line, describe_capability, PluginPanel};
use super::util::Ask;
use crate::components::{Button, ButtonKind, Ico, Icon, Seg};
use crate::plugins::runtime::{self, CatalogEntry, RunState};

fn status_pill(st: Option<RunState>) -> Option<(String, bool)> {
    match st? {
        RunState::Active => None,
        RunState::Starting => Some(("starting".into(), false)),
        RunState::Disabled => Some(("disabled".into(), false)),
        RunState::Error(_) => Some(("error".into(), true)),
    }
}

/// The client target: Installed and Browse.
#[component]
pub fn ClientTarget(ask: RwSignal<Option<Ask>>, query: RwSignal<String>) -> impl IntoView {
    let tab = RwSignal::new("installed".to_owned());
    let count = Memo::new(move |_| runtime::store().with(|s| s.records.len()));
    let tabs = move || {
        let n = count.get();
        vec![
            ("installed".to_owned(), format!("Installed {n}")),
            ("browse".to_owned(), "Browse".to_owned()),
        ]
    };
    view! {
        <div class="pn-views">
            {move || view! { <Seg options=tabs() value=tab on_change=Callback::new(move |v| tab.set(v)) /> }}
        </div>
        <span class="faint pn-small pn-client-hint">
            "Client plugins run on this device only, in a sandbox with no access to the app or your hosts beyond what you grant."
        </span>
        {move || match tab.get().as_str() {
            "browse" => view! { <ClientBrowse ask=ask query=query on_installed=Callback::new(move |_| tab.set("installed".into())) /> }.into_any(),
            _ => view! { <ClientInstalled ask=ask /> }.into_any(),
        }}
    }
}

#[component]
fn ClientInstalled(ask: RwSignal<Option<Ask>>) -> impl IntoView {
    // Only the list's shape: a settings write must not rebuild rows (and reload open views).
    let ids = Memo::new(move |_| {
        runtime::store().with(|s| {
            let mut v: Vec<(String, String)> = s
                .records
                .iter()
                .map(|r| (r.name().to_lowercase(), r.id.clone()))
                .collect();
            v.sort();
            (
                s.loaded,
                s.load_error.clone(),
                v.into_iter().map(|(_, id)| id).collect::<Vec<_>>(),
            )
        })
    });
    move || {
        let (loaded, load_error, ids) = ids.get();
        if !loaded {
            return view! { <span class="t-label">"Loading plugins…"</span> }.into_any();
        }
        view! {
            {load_error.map(|e| view! { <span class="pn-error-inline t-mono">{format!("Could not read this device's plugins: {e}")}</span> })}
            {ids.is_empty().then(|| view! {
                <span class="faint" data-testid="plugins-client-empty">"No plugins on this client. Browse to add one."</span>
            })}
            {ids.into_iter().map(|id| view! { <ClientRow ask=ask id=id /> }).collect_view()}
        }
        .into_any()
    }
}

/// What a row shows: the record minus its settings and entry source, plus its run state.
#[derive(Clone, PartialEq)]
struct RowInfo {
    name: String,
    description: Option<String>,
    version: String,
    source: String,
    hybrid: bool,
    enabled: bool,
    granted: Vec<String>,
    views: Vec<(String, String)>,
    panels: Vec<(String, String)>,
    state: Option<RunState>,
}

fn row_info(id: &str) -> Option<RowInfo> {
    runtime::store().with(|s| {
        let r = s.record(id)?;
        Some(RowInfo {
            name: r.name(),
            description: r.manifest["description"].as_str().map(str::to_owned),
            version: r.version.clone(),
            source: r.source.clone(),
            hybrid: r.scope() == "hybrid",
            enabled: r.enabled,
            granted: r.granted_capabilities.clone(),
            views: r.views(),
            panels: r.panels(),
            state: s.status.get(id).cloned(),
        })
    })
}

/// One installed client plugin: enable, grants, views, panels, reload, uninstall.
#[component]
fn ClientRow(ask: RwSignal<Option<Ask>>, id: String) -> impl IntoView {
    let id = StoredValue::new(id);
    let info = Memo::new(move |_| row_info(&id.get_value()));
    let active = Memo::new(move |_| {
        info.with(|i| {
            i.as_ref()
                .is_some_and(|i| i.state == Some(RunState::Active))
        })
    });
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let open_view = RwSignal::new(None::<(String, String)>);
    let panels = RwSignal::new(false);
    let card = move || {
        let Some(r) = info.get() else {
            return ().into_any();
        };
        let st = r.state.clone();
        let is_active = st == Some(RunState::Active);
        let run_error = match &st {
            Some(RunState::Error(e)) => Some(e.clone()),
            _ => None,
        };
        let enabled = r.enabled;
        let name = r.name.clone();
        let has_panels = !r.panels.is_empty();
        let toggle = move |_| {
            busy.set(true);
            spawn_local(async move {
                if let Err(e) = runtime::set_enabled(&id.get_value(), !enabled).await {
                    error.set(Some(e.message));
                }
                busy.set(false);
            });
        };
        let on_uninstall = {
            let name = name.clone();
            Callback::new(move |_| {
                ask.set(Some(
                    Ask::new(
                        format!("Uninstall {name}?"),
                        "Removes it and its settings from this device.",
                        "Uninstall",
                        move || {
                            if let Err(e) = runtime::uninstall(&id.get_value()) {
                                error.set(Some(e.message));
                            }
                        },
                    )
                    .danger(),
                ))
            })
        };
        let on_reload = Callback::new(move |_| {
            spawn_local(async move { runtime::reload(&id.get_value()).await });
        });
        view! {
            <div class="pn-ucard-head">
                <Icon ico=Ico::Puzzle size=15.0 class=if is_active { "violet" } else { "faint" } />
                <span class="pn-ucard-name pn-grow">{name.clone()}</span>
                <button
                    class="pn-toggle"
                    class:on=enabled
                    role="switch"
                    aria-checked=enabled.to_string()
                    aria-label=format!("{} {name}", if enabled { "Disable" } else { "Enable" })
                    disabled=move || busy.get()
                    on:click=toggle
                >
                    <span></span>
                </button>
            </div>
            {r.description.clone().map(|d| view! { <span class="pn-card-desc pn-flush">{d}</span> })}
            <div class="pn-plugin-pills">
                <span class="t-mono pn-small">{format!("v{}", r.version)}</span>
                <span class="pn-pill t-mono">{r.source.clone()}</span>
                {r.hybrid.then(|| view! { <span class="pn-pill t-mono cyan2">"client half"</span> })}
                {is_active.then(|| view! { <span class="pn-pill pn-pill-mint t-mono">"running"</span> })}
                {status_pill(st.clone()).map(|(t, bad)| view! { <span class="pn-pill t-mono" class:coral=bad>{t}</span> })}
            </div>
            {(!r.granted.is_empty()).then(|| view! {
                <div class="pn-caps">
                    {r.granted.iter().map(|c| view! {
                        <div class="pn-cap"><i class="pn-cap-dot"></i><span>{describe_capability(c)}</span></div>
                    }).collect_view()}
                </div>
            })}
            <div class="pn-sync">
                {r.views.iter().cloned().map(|(vid, title)| {
                    let label = title.clone();
                    view! {
                        <Button
                            label=label
                            icon=Ico::AppWindow
                            disabled=!is_active
                            on_press=Callback::new(move |_| open_view.set(Some((vid.clone(), title.clone()))))
                        />
                    }
                }).collect_view()}
                {has_panels.then(|| view! {
                    <Button
                        label=Signal::derive(move || if panels.get() { "Close panels".to_owned() } else { "Open panels".to_owned() })
                        disabled=!is_active
                        on_press=Callback::new(move |_| panels.update(|v| *v = !*v))
                    />
                })}
                <Button label="Reload" disabled=!enabled on_press=on_reload />
                <Button kind=ButtonKind::Danger label="Uninstall…" on_press=on_uninstall />
            </div>
            {run_error.map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
        }
        .into_any()
    };
    view! {
        <div class="pn-ucard pn-plugin cut flip" style="--c:10px" data-testid=format!("plugins-client-row-{}", id.get_value())>
            {card}
            // Views and panels live outside `card` so a re-render of the card never reloads them;
            // they close when the plugin stops.
            {move || {
                let v = open_view.get().filter(|_| active.get())?;
                Some(view! {
                    <PluginView plugin_id=id.get_value() view_id=v.0 title=v.1 on_close=Callback::new(move |_| open_view.set(None)) />
                })
            }}
            {move || (panels.get() && active.get()).then(|| {
                let list = info.with_untracked(|i| i.as_ref().map(|i| i.panels.clone()).unwrap_or_default());
                view! {
                    <div class="pn-plugin-panels">
                        {list.into_iter().map(|(pid, title)| view! { <PluginPanel plugin_id=id.get_value() id=pid title=title /> }).collect_view()}
                    </div>
                }
            })}
            {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
        </div>
    }
}

/// The consent text for installing on this device.
fn consent_body(repo: &str, version: &str, caps: &[String]) -> String {
    format!(
        "Source: {repo}\nVersion: {version}\n\nPermissions requested:\n{}\n\nClient plugins run sandboxed on this device. The download is checked against the source's signature before anything runs.",
        if caps.is_empty() {
            "No additional capabilities".to_owned()
        } else {
            caps.iter().map(|c| capability_line(c, false)).collect::<Vec<_>>().join("\n")
        }
    )
}

#[component]
fn ClientBrowse(
    ask: RwSignal<Option<Ask>>,
    query: RwSignal<String>,
    on_installed: Callback<()>,
) -> impl IntoView {
    let catalog = LocalResource::new(runtime::catalog);
    let busy = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    let install = move |e: CatalogEntry| {
        let body = consent_body(&e.repo.name, &e.latest.version, &e.latest.capabilities);
        ask.set(Some(Ask::new(
            format!("Install {} on this client?", e.name),
            body,
            "Grant and install",
            move || {
                let e = e.clone();
                busy.set(Some(e.id.clone()));
                error.set(None);
                spawn_local(async move {
                    match runtime::install(
                        &e.repo,
                        &e.id,
                        Some(&e.latest.version),
                        &e.latest.capabilities,
                    )
                    .await
                    {
                        Ok(_) => on_installed.run(()),
                        Err(err) => error.set(Some(format!("{}: {}", e.name, err.message))),
                    }
                    busy.set(None);
                });
            },
        )));
    };
    view! {
        <div class="pn-search pn-search-pad">
            <Icon ico=Ico::Search size=13.0 class="faint" />
            <crate::components::TextInput value=query placeholder="Search client plugins" />
        </div>
        {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
        {move || {
            let Some((entries, failures)) = catalog.get() else {
                return view! { <span class="t-label">"Checking signed catalogs…"</span> }.into_any();
            };
            let q = query.get().to_lowercase();
            let installed = runtime::store().with(|s| s.records.iter().map(|r| (r.id.clone(), r.version.clone())).collect::<Vec<_>>());
            let shown: Vec<CatalogEntry> = entries
                .into_iter()
                .filter(|e| format!("{} {} {}", e.name, e.description.clone().unwrap_or_default(), e.category.clone().unwrap_or_default()).to_lowercase().contains(&q))
                .collect();
            view! {
                {failures.into_iter().map(|f| view! { <span class="pn-error-inline t-mono">{f}</span> }).collect_view()}
                {shown.is_empty().then(|| view! { <span class="faint">"No client plugins in your sources."</span> })}
                {shown.into_iter().map(|e| {
                    let have = installed.iter().find(|(id, _)| *id == e.id).map(|(_, v)| v.clone());
                    let id = e.id.clone();
                    let is_busy = Signal::derive(move || busy.get().as_deref() == Some(id.as_str()));
                    let meta = [Some(e.repo.name.clone()), e.category.clone(), Some(e.repo.tier.clone()), Some(format!("v{}", e.latest.version))]
                        .into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                    let caps = e.latest.capabilities.clone();
                    let entry = e.clone();
                    view! {
                        <div class="pn-ucard" data-testid=format!("plugins-client-browse-{}", e.id)>
                            <div class="pn-ucard-head">
                                <span class="pn-ucard-name pn-grow">{e.name.clone()}</span>
                                {match have {
                                    Some(v) => view! { <span class="pn-pill pn-pill-mint t-mono">{format!("installed {v}")}</span> }.into_any(),
                                    None => view! {
                                        <Button
                                            kind=ButtonKind::Primary
                                            label=Signal::derive(move || if is_busy.get() { "Installing…".to_string() } else { "Install".to_string() })
                                            disabled=is_busy
                                            on_press=Callback::new(move |_| install(entry.clone()))
                                        />
                                    }.into_any(),
                                }}
                            </div>
                            {e.description.clone().map(|d| view! { <span class="pn-card-desc pn-flush">{d}</span> })}
                            <span class="t-mono pn-row-meta">{meta}</span>
                            {(!caps.is_empty()).then(|| view! { <span class="t-mono pn-small amber">{format!("needs: {}", caps.join(", "))}</span> })}
                        </div>
                    }
                }).collect_view()}
            }
            .into_any()
        }}
    }
}

/// The client half of a hybrid plugin installed on the host: running here, installable (fetched
/// from the same repo at the host's version and verified on device), or not possible.
#[component]
pub fn HybridClient(p: Value) -> impl IntoView {
    let id = p["id"].as_str().unwrap_or_default().to_owned();
    let version = p["version"].as_str().unwrap_or_default().to_owned();
    let repo_url = p["repoUrl"].as_str().map(str::to_owned);
    let granted: Vec<String> = p["grantedCapabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c.as_str().map(str::to_owned))
        .collect();
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let ids = StoredValue::new((id, version, repo_url, granted));
    let install = move |_| {
        let (id, version, repo_url, granted) = ids.get_value();
        let Some(url) = repo_url else { return };
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let repos = runtime::trusted_repos().await;
            let r = match repos.into_iter().find(|r| r.url == url) {
                Some(repo) => runtime::install(&repo, &id, Some(&version), &granted)
                    .await
                    .map(|_| ()),
                None => Err(crate::plugins::Error::new(
                    "not_found",
                    format!("{url} is not a source this app trusts"),
                )),
            };
            if let Err(e) = r {
                error.set(Some(e.message));
            }
            busy.set(false);
        });
    };
    move || {
        let (id, version, repo_url, _) = ids.get_value();
        let (record, st) =
            runtime::store().with(|s| (s.record(&id).cloned(), s.status.get(&id).cloned()));
        let body = match (&record, st) {
            (Some(r), Some(RunState::Error(e))) if r.version == version => {
                view! { <span class="pn-error-inline t-mono">{format!("Client half failed: {e}")}</span> }.into_any()
            }
            (Some(r), _) if r.version == version => {
                view! { <span class="mint pn-small" data-testid=format!("plugins-client-component-{id}")>"Client half installed on this client."</span> }.into_any()
            }
            (None, _) if repo_url.is_none() => {
                view! { <span class="faint pn-small">"Dev-linked plugin: its client half is not installed from a source."</span> }.into_any()
            }
            _ => view! {
                <span class="faint pn-small">"This plugin also has a part that runs in the app. Install it on this client to use its views and buttons."</span>
                <div class="pn-sync">
                    <Button
                        label=Signal::derive(move || if busy.get() { "Installing…".to_owned() } else { "Install on this client".to_owned() })
                        disabled=busy
                        on_press=Callback::new(install)
                    />
                </div>
            }
            .into_any(),
        };
        view! {
            <div class="pn-remote" data-testid=format!("plugins-needs-client-{id}")>
                {body}
                {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
            </div>
        }
    }
}

/// A plugin view (`contributes.views`): its client entry's `views[id]` rendered in a visible
/// sandbox. Needs this device's copy of the plugin running.
#[component]
pub fn PluginView(
    plugin_id: String,
    view_id: String,
    title: String,
    on_close: Callback<()>,
) -> impl IntoView {
    let host = NodeRef::<leptos::html::Div>::new();
    let error = RwSignal::new(None::<String>);
    let ready = RwSignal::new(false);
    let handle = StoredValue::new_local(None::<runtime::ViewHandle>);
    let alive = StoredValue::new(true);
    let ids = StoredValue::new((plugin_id, view_id));
    Effect::new(move |started: Option<bool>| {
        if started == Some(true) {
            return true;
        }
        let Some(el) = host.get() else { return false };
        let el: web_sys::Element = el.unchecked_into();
        let (p, v) = ids.get_value();
        spawn_local(async move {
            match runtime::open_view(&p, &v, el, on_close).await {
                Ok(h) => {
                    if alive.try_get_value() == Some(true) {
                        handle.set_value(Some(h));
                        let _ = ready.try_set(true);
                    } else {
                        h.close();
                    }
                }
                Err(e) => {
                    let _ = error.try_set(Some(e.message));
                }
            }
        });
        true
    });
    on_cleanup(move || {
        alive.set_value(false);
        if let Some(h) = handle.try_update_value(Option::take).flatten() {
            h.close();
        }
    });
    view! {
        <div class="pn-plugin-view" data-testid="plugin-view">
            <div class="pn-ucard-head">
                <Icon ico=Ico::AppWindow size=13.0 class="faint" />
                <span class="pn-ucard-name pn-grow">{title}</span>
                <button class="icon-btn" aria-label="Close view" on:click=move |_| on_close.run(())>
                    <Icon ico=Ico::X size=13.0 class="faint" />
                </button>
            </div>
            <div class="pn-plugin-view-frame" node_ref=host>
                {move || (!ready.get() && error.with(Option::is_none)).then(|| view! { <span class="faint pn-plugin-view-wait">"Starting view…"</span> })}
            </div>
            {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{format!("View failed: {e}")}</span> })}
        </div>
    }
}

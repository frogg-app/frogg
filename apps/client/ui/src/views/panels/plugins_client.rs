//! "This client" in the Plugins panel (#184; ui-next `plugins/client-target.tsx`,
//! `hybrid-client.tsx`, `view-frame.tsx`): client plugins installed on this device, the
//! client-scope catalog with on-device verification and consent, a hybrid plugin's client half,
//! and sandboxed plugin views.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use wasm_bindgen::JsCast;

use super::plugins::consent_perms;
use super::plugins_hub::PlIcon;
use super::util::Ask;
use crate::components::{Button, ButtonKind, Ico, Icon};
use crate::i18n::{t, t_with};
use crate::plugins::index::compare_versions;
use crate::plugins::runtime::{self, CatalogEntry, RunState};

pub(crate) fn status_pill(st: Option<RunState>) -> Option<(String, bool)> {
    match st? {
        RunState::Active => None,
        RunState::Starting => Some(("starting".into(), false)),
        RunState::Disabled => Some(("disabled".into(), false)),
        RunState::Error(_) => Some(("error".into(), true)),
    }
}

/// This device's view of the signed catalogs: what Browse lists and which installed client
/// plugins have a newer version.
#[derive(Clone, Copy)]
pub(crate) struct ClientCat {
    data: RwSignal<Option<(Vec<CatalogEntry>, Vec<String>)>>,
    pub loading: RwSignal<bool>,
    pub busy: RwSignal<Option<String>>,
    pub error: RwSignal<Option<String>>,
}

impl ClientCat {
    pub fn new() -> Self {
        Self {
            data: RwSignal::new(None),
            loading: RwSignal::new(false),
            busy: RwSignal::new(None),
            error: RwSignal::new(None),
        }
    }

    pub fn load(self) {
        if self.loading.get_untracked() {
            return;
        }
        self.loading.set(true);
        spawn_local(async move {
            let v = runtime::catalog().await;
            let _ = self.data.try_set(Some(v));
            let _ = self.loading.try_set(false);
        });
    }

    pub fn load_once(self) {
        if self.data.with_untracked(Option::is_none) {
            self.load();
        }
    }

    /// `done` runs once it is installed. The view that asked may be gone by then.
    fn install(self, e: CatalogEntry, done: impl FnOnce() + 'static) {
        self.busy.set(Some(e.id.clone()));
        self.error.set(None);
        spawn_local(async move {
            let v = &e.latest;
            match runtime::install(&e.repo, &e.id, Some(&v.version), &v.capabilities).await {
                Ok(_) => done(),
                Err(err) => {
                    let _ = self
                        .error
                        .try_set(Some(format!("{}: {}", e.name, err.message)));
                }
            }
            let _ = self.busy.try_set(None);
        });
    }
}

/// Catalog entries newer than the copy installed on this device.
pub(crate) fn client_updates(cat: ClientCat) -> Vec<CatalogEntry> {
    runtime::store().with(|s| {
        cat.data.with(|d| {
            d.iter()
                .flat_map(|(list, _)| list)
                .filter(|e| {
                    s.record(&e.id).is_some_and(|r| {
                        r.scope() == "client"
                            && r.repo_url.as_deref() == Some(e.repo.url.as_str())
                            && compare_versions(&e.latest.version, &r.version).is_gt()
                    })
                })
                .cloned()
                .collect()
        })
    })
}

/// Updates a client plugin, asking first when the new version wants more than was granted.
pub(crate) fn update_client(cat: ClientCat, ask: RwSignal<Option<Ask>>, e: &CatalogEntry) {
    let granted = runtime::store().with_untracked(|s| {
        s.record(&e.id)
            .map(|r| r.granted_capabilities.clone())
            .unwrap_or_default()
    });
    let added: Vec<String> = e
        .latest
        .capabilities
        .iter()
        .filter(|c| !granted.contains(c))
        .cloned()
        .collect();
    let entry = e.clone();
    let run = move || cat.install(entry.clone(), || ());
    if added.is_empty() {
        run();
        return;
    }
    ask.set(Some(
        Ask::new(
            t_with("plg.update.title", &[("name", &e.name)]),
            t_with("plg.update.more", &[("version", &e.latest.version)]),
            t("plg.update.grant"),
            run,
        )
        .detail(move || consent_perms(&added, 1.0, true)),
    ));
}

#[component]
pub(crate) fn ClientBrowse(
    cat: ClientCat,
    ask: RwSignal<Option<Ask>>,
    query: RwSignal<String>,
    tab: RwSignal<String>,
) -> impl IntoView {
    let install = move |e: CatalogEntry| {
        let body = t_with(
            "plg.consent.client_body",
            &[("source", &e.repo.name), ("version", &e.latest.version)],
        )
        .replace("\\n", "\n");
        let caps = e.latest.capabilities.clone();
        ask.set(Some(
            Ask::new(
                t_with("plg.consent.title", &[("name", &e.name)]),
                body,
                t("plg.consent.grant"),
                move || {
                    cat.install(e.clone(), move || {
                        // Show it, unless the user has already moved on.
                        if tab.try_get_untracked().as_deref() == Some("browse") {
                            tab.set("installed".into());
                        }
                    })
                },
            )
            .detail(move || consent_perms(&caps, 1.0, true)),
        ));
    };
    view! {
        {move || cat.error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
        {move || {
            let Some((entries, failures)) = cat.data.get() else {
                return view! { <span class="t-label">{t("plg.loading_catalog")}</span> }.into_any();
            };
            let q = query.get().to_lowercase();
            let installed = runtime::store().with(|s| s.records.iter().map(|r| (r.id.clone(), r.version.clone())).collect::<Vec<_>>());
            let shown: Vec<CatalogEntry> = entries
                .into_iter()
                .filter(|e| format!("{} {} {}", e.name, e.description.clone().unwrap_or_default(), e.category.clone().unwrap_or_default()).to_lowercase().contains(&q))
                .collect();
            view! {
                {failures.into_iter().map(|f| view! { <span class="pn-error-inline t-mono">{f}</span> }).collect_view()}
                {shown.is_empty().then(|| view! { <span class="faint">{t(if q.is_empty() { "plg.none_found" } else { "plg.no_match" })}</span> })}
                <div class="pl-grid">
                    {shown.into_iter().map(|e| {
                        let have = installed.iter().find(|(id, _)| *id == e.id).map(|(_, v)| v.clone());
                        let id = e.id.clone();
                        let is_busy = Signal::derive(move || cat.busy.get().as_deref() == Some(id.as_str()));
                        let meta = [Some(format!("v{}", e.latest.version)), Some(e.repo.name.clone()), e.category.clone()]
                            .into_iter().flatten().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                        let entry = e.clone();
                        view! {
                            <div class="pl-card cut flip pl-static" data-testid=format!("plugins-client-browse-{}", e.id)>
                                <div class="pl-card-head">
                                    <PlIcon id=e.id.clone() name=e.name.clone() />
                                    <div class="pl-card-titles">
                                        <span class="pl-card-name">{e.name.clone()}</span>
                                        <span class="t-mono pl-ver">{meta}</span>
                                    </div>
                                    {match have {
                                        Some(v) => view! { <span class="pl-chip t-mono ok">{t_with("plg.installed_v", &[("version", &v)])}</span> }.into_any(),
                                        None => view! {
                                            <Button
                                                kind=ButtonKind::Primary
                                                label=Signal::derive(move || t(if is_busy.get() { "plg.installing" } else { "plg.install" }).to_owned())
                                                disabled=is_busy
                                                on_press=Callback::new(move |_| install(entry.clone()))
                                            />
                                        }.into_any(),
                                    }}
                                </div>
                                {e.description.clone().map(|d| view! { <span class="pl-desc">{d}</span> })}
                            </div>
                        }
                    }).collect_view()}
                </div>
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

//! "This client" in the Plugins panel (#184; ui-next `plugins/client-target.tsx`,
//! `hybrid-client.tsx`, `view-frame.tsx`): client plugins installed on this device, the
//! client-scope catalog with on-device verification and consent, a hybrid plugin's client half,
//! and sandboxed plugin views.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use wasm_bindgen::JsCast;

use super::plugins::{consent_perms, s, strings};
use super::plugins_hub::PlIcon;
use super::util::Ask;
use crate::components::{Button, ButtonKind};
use crate::i18n::{t, t_with};
use crate::plugins::dev;
use crate::plugins::index::compare_versions;
use crate::plugins::runtime::{self, CatalogEntry, RunState, ViewHooks};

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
        self.error.set(None);
        spawn_local(async move {
            match self.install_now(&e).await {
                Ok(()) => done(),
                Err(e) => {
                    let _ = self.error.try_set(Some(e));
                }
            }
        });
    }

    pub(super) async fn install_now(self, e: &CatalogEntry) -> Result<(), String> {
        let _ = self.busy.try_set(Some(e.id.clone()));
        let v = &e.latest;
        let r = runtime::install(&e.repo, &e.id, Some(&v.version), &v.capabilities).await;
        let _ = self.busy.try_set(None);
        r.map(|_| ())
            .map_err(|err| format!("{}: {}", e.name, err.message))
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

/// What the newest version wants and was not granted yet.
fn added_capabilities(e: &CatalogEntry) -> Vec<String> {
    let granted = runtime::store().with_untracked(|s| {
        s.record(&e.id)
            .map(|r| r.granted_capabilities.clone())
            .unwrap_or_default()
    });
    e.latest
        .capabilities
        .iter()
        .filter(|c| !granted.contains(c))
        .cloned()
        .collect()
}

pub(super) fn needs_consent(e: &CatalogEntry) -> bool {
    !added_capabilities(e).is_empty()
}

/// Updates a client plugin, asking first when the new version wants more than was granted.
pub(crate) fn update_client(cat: ClientCat, ask: RwSignal<Option<Ask>>, e: &CatalogEntry) {
    let added = added_capabilities(e);
    let entry = e.clone();
    let run = move || {
        let (name, version) = (entry.name.clone(), entry.latest.version.clone());
        cat.install(entry.clone(), move || {
            super::plugins_updates::updated_toast(&name, &version)
        })
    };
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

/// The host's copy of a hybrid plugin, as far as this device's half cares.
#[derive(Clone, PartialEq)]
pub(crate) struct HostHalf {
    id: String,
    version: String,
    repo_url: Option<String>,
    granted: Vec<String>,
    /// Linked from a folder on the host.
    linked: bool,
}

impl HostHalf {
    pub fn of(p: &Value) -> Self {
        Self {
            id: s(p, "id"),
            version: s(p, "version"),
            repo_url: p["repoUrl"].as_str().map(str::to_owned),
            granted: strings(&p["grantedCapabilities"]),
            linked: super::plugins_hub::is_dev(p),
        }
    }
}

/// Where this device's copy of a plugin stands. `None` for the host's version means a plugin
/// that lives on this device only.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Half {
    Running,
    Starting,
    Failed(String),
    Off,
    /// Not on this device; it can be fetched from the source the host got it from.
    Absent,
    /// This device has another version than the host.
    Outdated(String),
    /// Not on this device, and the host has no source to fetch it from (a dev link on a host that
    /// doesn't send the code).
    NoSource,
    /// The host sends the code, and the user hasn't accepted it here; `more` when they accepted
    /// it with fewer permissions.
    Ask {
        more: bool,
    },
    /// The host linked it but can't send the code.
    Refused(String),
    /// This device has a signed plugin of its own with the same id.
    Taken,
}

/// Where the client half of a dev link stands; `None` when there is none and none is expected.
fn linked_half(
    half: Option<&dev::Half>,
    status: Option<&RunState>,
    expected: bool,
) -> Option<Half> {
    let Some(h) = half else {
        return expected.then_some(Half::Starting);
    };
    Some(match (&h.state, status) {
        (dev::State::Ask { more }, _) => Half::Ask { more: *more },
        (dev::State::Taken, _) => Half::Taken,
        (dev::State::Refused(e), _) => Half::Refused(e.clone()),
        (dev::State::Ready, Some(RunState::Active)) => Half::Running,
        (dev::State::Ready, Some(RunState::Error(e))) => Half::Failed(e.clone()),
        (dev::State::Ready, _) => Half::Starting,
    })
}

fn half(
    record: Option<&runtime::Record>,
    status: Option<&RunState>,
    host: Option<&HostHalf>,
) -> Half {
    let sourced = host.is_none_or(|h| h.repo_url.is_some());
    let r = match record {
        Some(r) if host.is_none_or(|h| h.version == r.version) => r,
        _ if !sourced => return Half::NoSource,
        Some(r) => return Half::Outdated(r.version.clone()),
        None => return Half::Absent,
    };
    match status {
        _ if !r.enabled => Half::Off,
        Some(RunState::Active) => Half::Running,
        Some(RunState::Error(e)) => Half::Failed(e.clone()),
        _ => Half::Starting,
    }
}

fn half_memo(id: String, host: Option<HostHalf>) -> Memo<Half> {
    Memo::new(move |_| {
        let linked = host.as_ref().is_some_and(|h| h.linked);
        let expected = linked
            && dev::allowed()
            && crate::state::config::feature("pluginDevClient") == Some(true);
        runtime::store().with(|s| {
            let status = s.status.get(&id);
            linked
                .then(|| linked_half(s.dev.get(&id), status, expected))
                .flatten()
                .unwrap_or_else(|| half(s.record(&id), status, host.as_ref()))
        })
    })
}

/// Fetches the client half from the host's source, at the host's version, and starts it.
async fn install_half(h: HostHalf) -> Result<(), String> {
    let url = h.repo_url.unwrap_or_default();
    let repos = runtime::trusted_repos().await;
    let Some(repo) = repos.into_iter().find(|r| r.url == url) else {
        return Err(t_with("plg.v.untrusted", &[("source", &url)]));
    };
    runtime::install(&repo, &h.id, Some(&h.version), &h.granted)
        .await
        .map(|_| ())
        .map_err(|e| e.message)
}

/// The host whose linked code runs here as `id`'s client half (reactive).
pub(super) fn linked_from(id: &str) -> Option<String> {
    runtime::store().with(|s| {
        let h = s.dev.get(id).filter(|h| h.state == dev::State::Ready)?;
        Some(dev::host_name(&h.host))
    })
}

/// Asks whether the code the host sent may run on this device.
fn ask_linked(ask: RwSignal<Option<Ask>>, id: &str) {
    let Some(half) = runtime::store().with_untracked(|s| s.dev.get(id).cloned()) else {
        return;
    };
    let Some(record) = half.record else { return };
    let host = dev::host_name(&half.host);
    let caps = record.granted_capabilities.clone();
    let shown = caps.clone();
    ask.set(Some(
        Ask::new(
            t_with("plg.v.dev_title", &[("name", &record.name())]),
            t_with("plg.v.dev_body", &[("host", &host)]).replace("\\n", "\n"),
            t("plg.v.dev_allow"),
            move || {
                if let Err(e) = dev::accept(&half.host, &record.id, &caps) {
                    crate::state::get().toasts.push(
                        crate::shell::toast::Toast::new(
                            crate::shell::toast::ToastKind::Error,
                            record.name(),
                        )
                        .detail(e.message),
                    );
                }
            },
        )
        .detail(move || consent_perms(&shown, 1.0, true)),
    ));
}

/// One line on why the client half isn't running, with the button that fixes it. `view` words it
/// for a page that can't show. Nothing while it runs.
#[component]
fn HalfLine(
    id: String,
    host: Option<HostHalf>,
    half: Half,
    ask: RwSignal<Option<Ask>>,
    #[prop(optional)] view: bool,
) -> impl IntoView {
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let (text, fix) = match &half {
        Half::Running => return ().into_any(),
        Half::Starting => (t("plg.v.starting").to_owned(), None),
        Half::Failed(e) => (t_with("plg.v.failed", &[("error", e)]), Some("plg.reload")),
        Half::Off => (t("plg.v.off").to_owned(), Some("plg.v.enable")),
        Half::Outdated(v) => (
            t_with("plg.v.outdated", &[("version", v)]),
            Some("plg.update"),
        ),
        Half::Absent if view => (t("plg.v.absent").to_owned(), Some("plg.v.install")),
        Half::Absent => (t("plg.v.absent_half").to_owned(), Some("plg.v.install")),
        Half::NoSource => (t("plg.v.no_source").to_owned(), None),
        Half::Ask { more } => (
            t(match (more, view) {
                (true, _) => "plg.v.dev_more",
                (_, true) => "plg.v.dev_ask",
                _ => "plg.v.dev_ask_half",
            })
            .to_owned(),
            Some("plg.v.dev_review"),
        ),
        Half::Refused(e) => (
            t_with("plg.v.dev_refused", &[("error", e)]),
            Some("plg.v.retry"),
        ),
        Half::Taken => (t("plg.v.dev_taken").to_owned(), None),
    };
    let bad = matches!(half, Half::Failed(_) | Half::Refused(_));
    let act = StoredValue::new((id, host, half));
    let on_fix = Callback::new(move |_| {
        if busy.get_untracked() {
            return;
        }
        let (id, host, half) = act.get_value();
        match half {
            Half::Ask { .. } => return ask_linked(ask, &id),
            Half::Refused(_) => return dev::sync(),
            _ => {}
        }
        busy.set(true);
        error.set(None);
        spawn_local(async move {
            let r = match (half, host) {
                (Half::Absent | Half::Outdated(_), Some(h)) => install_half(h).await,
                (Half::Off, _) => runtime::set_enabled(&id, true).await.map_err(|e| e.message),
                _ => {
                    runtime::reload(&id).await;
                    Ok(())
                }
            };
            let _ = busy.try_set(false);
            if let Err(e) = r {
                let _ = error.try_set(Some(e));
            }
        });
    });
    view! {
        <div class="pl-half" data-testid="plugin-half">
            <span class="pl-half-text" class:coral=bad role="status">{text}</span>
            {fix.map(|key| view! {
                <Button kind=ButtonKind::Primary label=Signal::derive(move || t(key).to_owned()) busy=busy on_press=on_fix />
            })}
            {move || error.get().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> })}
        </div>
    }
    .into_any()
}

/// The client half of a hybrid plugin installed on the host: running here, installable (fetched
/// from the same repo at the host's version and verified on device), or not possible.
#[component]
pub(crate) fn HybridClient(p: Value, ask: RwSignal<Option<Ask>>) -> impl IntoView {
    let host = StoredValue::new(HostHalf::of(&p));
    let id = s(&p, "id");
    let half = half_memo(id.clone(), Some(host.get_value()));
    move || match half.get() {
        Half::Running => {
            let from = linked_from(&id);
            let stop = from.is_some().then(|| {
                let id = id.clone();
                let on_stop = Callback::new(move |_| {
                    let host = runtime::store().with_untracked(|s| s.dev.get(&id).map(|h| h.host.clone()));
                    if let Some(host) = host {
                        dev::revoke(&host, &id);
                    }
                });
                view! { <Button label=Signal::derive(|| t("plg.v.dev_stop").to_owned()) on_press=on_stop /> }
            });
            let text = match &from {
                Some(h) => t_with("plg.v.dev_running", &[("host", h)]),
                None => t("plg.v.running").to_owned(),
            };
            view! {
                <div class="pl-half">
                    <span class="mint pn-small pl-half-text" data-testid=format!("plugins-client-component-{id}")>{text}</span>
                    {stop}
                </div>
            }
            .into_any()
        }
        h => view! { <HalfLine id=id.clone() host=Some(host.get_value()) half=h ask=ask /> }
            .into_any(),
    }
}

/// One of a plugin's `contributes.views` as the body of its tab: the sandboxed page itself, or
/// one line on why it can't run here and what to do. `host` is the host's half, if it has one.
#[component]
pub(crate) fn ViewPage(
    id: String,
    view_id: String,
    host: Option<HostHalf>,
    hooks: ViewHooks,
    ask: RwSignal<Option<Ask>>,
) -> impl IntoView {
    let half = half_memo(id.clone(), host.clone());
    let ids = StoredValue::new((id, view_id, host));
    view! {
        <div class="pl-view" data-testid="plugin-view">
            {move || {
                let (id, view_id, host) = ids.get_value();
                match half.get() {
                    Half::Running => view! { <ViewFrame id=id view_id=view_id hooks=hooks ask=ask /> }.into_any(),
                    h => view! { <HalfLine id=id host=host half=h ask=ask view=true /> }.into_any(),
                }
            }}
        </div>
    }
}

#[component]
fn ViewFrame(
    id: String,
    view_id: String,
    hooks: ViewHooks,
    ask: RwSignal<Option<Ask>>,
) -> impl IntoView {
    let host = NodeRef::<leptos::html::Div>::new();
    let error = RwSignal::new(None::<String>);
    let ready = RwSignal::new(false);
    let handle = StoredValue::new_local(None::<runtime::ViewHandle>);
    let alive = StoredValue::new(true);
    let ids = StoredValue::new((id, view_id));
    Effect::new(move |started: Option<bool>| {
        if started == Some(true) {
            return true;
        }
        let Some(el) = host.get() else { return false };
        let el: web_sys::Element = el.unchecked_into();
        let (p, v) = ids.get_value();
        spawn_local(async move {
            match runtime::open_view(&p, &v, el, hooks).await {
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
        <div class="pl-view-frame" class:ready=ready node_ref=host></div>
        {move || (!ready.get() && error.with(Option::is_none)).then(|| view! {
            <span class="faint pl-view-wait">{t("plg.v.starting")}</span>
        })}
        {move || error.get().map(|e| view! {
            <HalfLine id=ids.get_value().0 host=None half=Half::Failed(e) ask=ask view=true />
        })}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn record(version: &str) -> runtime::Record {
        serde_json::from_value(json!({
            "id": "acme.a", "version": version, "source": "official", "repoUrl": null,
            "enabled": true, "grantedCapabilities": [], "manifest": {"id": "acme.a"},
            "entrySource": "",
        }))
        .unwrap()
    }

    #[test]
    fn half_states() {
        let host =
            |url: Value| HostHalf::of(&json!({"id": "acme.a", "version": "1.0.0", "repoUrl": url}));
        let (sourced, dev) = (host(json!("https://x/index.json")), host(Value::Null));
        let r = record("1.0.0");
        let on = RunState::Active;
        assert_eq!(half(None, None, Some(&sourced)), Half::Absent);
        assert_eq!(half(None, None, Some(&dev)), Half::NoSource);
        assert_eq!(half(Some(&r), Some(&on), Some(&sourced)), Half::Running);
        assert_eq!(half(Some(&r), Some(&on), None), Half::Running);
        assert_eq!(half(Some(&r), None, Some(&sourced)), Half::Starting);
        let old = record("0.9.0");
        assert_eq!(
            half(Some(&old), Some(&on), Some(&sourced)),
            Half::Outdated("0.9.0".into())
        );
        assert_eq!(half(Some(&old), Some(&on), None), Half::Running);
        assert_eq!(
            half(Some(&r), Some(&RunState::Error("x".into())), None),
            Half::Failed("x".into())
        );
        let off = runtime::Record {
            enabled: false,
            ..r
        };
        assert_eq!(half(Some(&off), Some(&on), None), Half::Off);
    }

    #[test]
    fn linked_half_states() {
        let of = |state: dev::State, status: Option<&RunState>| {
            let h = dev::Half {
                host: dev::HostKey {
                    host: "h".into(),
                    server: "s".into(),
                },
                state,
                record: None,
            };
            linked_half(Some(&h), status, true)
        };
        assert_eq!(linked_half(None, None, false), None, "an older host");
        assert_eq!(linked_half(None, None, true), Some(Half::Starting));
        let ask = dev::State::Ask { more: true };
        assert_eq!(of(ask, None), Some(Half::Ask { more: true }));
        let on = RunState::Active;
        assert_eq!(of(dev::State::Taken, Some(&on)), Some(Half::Taken));
        assert_eq!(of(dev::State::Ready, Some(&on)), Some(Half::Running));
        assert_eq!(of(dev::State::Ready, None), Some(Half::Starting));
        assert_eq!(
            of(dev::State::Ready, Some(&RunState::Error("x".into()))),
            Some(Half::Failed("x".into()))
        );
    }
}

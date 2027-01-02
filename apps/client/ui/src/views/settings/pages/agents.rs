//! "Agents" pages (ui-next `Providers.tsx`, `Accounts.tsx`, `PermissionModes.tsx`,
//! `UsageLimits.tsx`): what the host can run and as whom.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Ico, Icon, Seg, Select, SelectOption};
use crate::state::config::{self, ns, provider_label, s, Action};
use crate::state::hosts::Host;
use crate::state::signin::{open_sign_in, SignInTarget};
use crate::state::Conn;
use crate::views::new_session::ModelInfo;
use crate::views::settings::kit::*;

use super::account_prefs::{account_tint, AccountPrefs};

fn entries(v: &Option<Value>) -> Vec<Value> {
    v.as_ref()
        .and_then(|p| p.get("entries"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// A provider the host doesn't build in but runs over ACP once it's in `providers.<id>` of its
/// config.json (ui-next `daemon/provider-catalog.ts`, mirroring the classic app's catalog).
pub struct CatalogProvider {
    pub id: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub command: &'static [&'static str],
}

pub const PROVIDER_CATALOG: &[CatalogProvider] = &[
    CatalogProvider {
        id: "antigravity",
        title: "Antigravity",
        description: "Google's agent, with your Google account",
        command: &["agy", "acp"],
    },
    CatalogProvider {
        id: "hermes",
        title: "Hermes",
        description: "Nous Research self-improving AI agent",
        command: &["hermes", "acp"],
    },
];

/// Catalog providers the host doesn't list yet.
pub fn addable_providers(installed: &[String]) -> Vec<&'static CatalogProvider> {
    PROVIDER_CATALOG
        .iter()
        .filter(|p| !installed.iter().any(|i| i == p.id))
        .collect()
}

/// The config patch that installs a catalog provider, switched on.
pub fn catalog_provider_patch(p: &CatalogProvider) -> Value {
    json!({ "providers": { p.id: {
        "extends": "acp",
        "label": p.title,
        "description": p.description,
        "command": p.command,
        "env": {},
        "enabled": true,
    } } })
}

/// The config patch that puts Antigravity in the place of a Gemini CLI added earlier.
pub fn replace_gemini_patch() -> Value {
    let mut patch = catalog_provider_patch(&PROVIDER_CATALOG[0]);
    patch["removeProviders"] = json!(["gemini"]);
    patch
}

// ----- accounts -------------------------------------------------------------------------------

const SWATCH: [&str; 5] = ["cyan", "violet", "mint", "amber", "coral"];

/// Accounts plus each account's usage windows (cached figures; a forced read per account trips
/// the provider's rate limit).
async fn load_accounts(c: DaemonClient) -> config::Answer {
    let list = ns(&c, "provider.account.list.request", json!({})).await?;
    let mut usage = serde_json::Map::new();
    for a in list
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
    {
        let fields = json!({ "provider": s(&a, "provider"), "providerAccountId": s(&a, "id"), "maxAgeMs": 300_000 });
        if let Ok(u) = ns(&c, "provider.usage.list.request", fields).await {
            let p = s(&a, "provider");
            let arr = u
                .get("providers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let pick = arr
                .iter()
                .find(|x| s(x, "providerId") == p)
                .or(arr.first())
                .cloned();
            if let Some(pick) = pick {
                usage.insert(s(&a, "id"), pick);
            }
        }
    }
    // Model catalogue per provider, for the default-model and model-access pickers.
    let mut models = serde_json::Map::new();
    let snap = config::settled_snapshot(&c).await.ok();
    if snap.is_some() {
        for e in entries(&snap) {
            if let Some(m) = e.get("models") {
                models.insert(s(&e, "provider"), m.clone());
            }
        }
    }
    Ok(json!({ "list": list, "usage": usage, "models": models, "snapshot": snap }))
}

#[component]
pub fn Accounts() -> impl IntoView {
    let app = crate::state::get();
    let ordered = Memo::new(move |_| {
        let active = app.hosts.active_id.get();
        let mut hs = app.hosts.hosts.get();
        hs.sort_by_key(|h| Some(&h.id) != active.as_ref());
        hs
    });
    move || {
        let hs = ordered.get();
        let named = hs.len() > 1;
        hs.into_iter()
            .map(|h| view! { <HostAccounts host=h named=named /> })
            .collect_view()
    }
}

/// Export a host's provider accounts as a JSON bundle, or import one exported elsewhere
/// (ui-next `Accounts.tsx` `Transfer`). Import never overwrites an existing account.
#[component]
fn Transfer(host_id: String, providers: Vec<String>, reload: Callback<()>) -> impl IntoView {
    let app = crate::state::get();
    let hid = StoredValue::new(host_id);
    let providers = StoredValue::new(providers);
    let exported = RwSignal::new(None::<String>);
    let paste = RwSignal::new(None::<String>);
    let note = RwSignal::new(None::<String>);
    let act = Action::new();
    let client = move || {
        app.conn
            .client_of(&hid.get_value())
            .ok_or_else(|| "This host is offline.".to_owned())
    };
    let export = Callback::new(move |_| {
        note.set(None);
        let ps = providers.get_value();
        act.run(
            "export",
            async move {
                let c = client()?;
                let mut bundles = Vec::new();
                for p in ps {
                    let v = ns(
                        &c,
                        "provider.account.export.request",
                        json!({ "provider": p }),
                    )
                    .await?;
                    if let Some(e) = v.get("error").and_then(Value::as_str) {
                        return Err(e.to_owned());
                    }
                    if let Some(b) = v.get("bundle").filter(|b| !b.is_null()) {
                        bundles.push(b.clone());
                    }
                }
                Ok(if bundles.len() == 1 {
                    bundles.remove(0)
                } else {
                    Value::Array(bundles)
                })
            },
            move |v| exported.set(serde_json::to_string_pretty(&v).ok()),
        );
    });
    let import = Callback::new(move |_| {
        note.set(None);
        let parsed: Value = match serde_json::from_str(&paste.get_untracked().unwrap_or_default()) {
            Ok(v) => v,
            Err(_) => {
                note.set(Some("That is not valid JSON.".into()));
                return;
            }
        };
        let list = match parsed {
            Value::Array(a) => a,
            v => vec![v],
        };
        let n = list.len();
        act.run(
            "import",
            async move {
                let c = client()?;
                for bundle in list {
                    let v = ns(
                        &c,
                        "provider.account.import.request",
                        json!({ "bundle": bundle }),
                    )
                    .await?;
                    if let Some(e) = v.get("error").and_then(Value::as_str) {
                        return Err(e.to_owned());
                    }
                }
                Ok(Value::Null)
            },
            move |_| {
                paste.set(None);
                note.set(Some(format!(
                    "Imported {n} bundle{}.",
                    if n == 1 { "" } else { "s" }
                )));
                reload.run(());
            },
        );
    });
    let pending = move |k: &'static str| act.pending.get() == Some(k);
    view! {
        <Section title="Move accounts between hosts">
            <Row label="Export bundle" hint="Contains credentials in plain text">
                {move || if exported.get().is_none() {
                    view! {
                        <Button
                            label=Signal::derive(move || if pending("export") { "Exporting…".to_owned() } else { "Export…".to_owned() })
                            disabled=Signal::derive(move || providers.with_value(Vec::is_empty) || act.busy())
                            on_press=export
                        />
                    }.into_any()
                } else {
                    view! { <Button label="Hide" on_press=Callback::new(move |_| exported.set(None)) /> }.into_any()
                }}
            </Row>
            {move || exported.get().map(|t| view! {
                <Block>
                    <textarea class="set-area tall t-mono" prop:value=t on:input=move |ev| exported.set(Some(event_target_value(&ev)))></textarea>
                </Block>
            })}
            <Row label="Import bundle">
                {move || paste.get().is_none().then(|| view! { <Button label="Paste JSON…" on_press=Callback::new(move |_| paste.set(Some(String::new()))) /> })}
            </Row>
            {move || paste.get().is_some().then(|| view! {
                <Block>
                    <textarea
                        class="set-area t-mono"
                        placeholder="Paste an exported bundle"
                        prop:value=move || paste.get().unwrap_or_default()
                        on:input=move |ev| paste.set(Some(event_target_value(&ev)))
                    ></textarea>
                    <Acts>
                        <Button label="Cancel" on_press=Callback::new(move |_| paste.set(None)) />
                        <Button
                            kind=ButtonKind::Primary
                            label=Signal::derive(move || if pending("import") { "Importing…".to_owned() } else { "Import".to_owned() })
                            disabled=Signal::derive(move || paste.get().unwrap_or_default().trim().is_empty() || act.busy())
                            on_press=import
                        />
                    </Acts>
                </Block>
            })}
            <ErrorLine text=Signal::derive(move || act.error.get().or_else(|| note.get())) />
        </Section>
    }
}

#[component]
fn HostAccounts(host: Host, named: bool) -> impl IntoView {
    let app = crate::state::get();
    let hid = StoredValue::new(host.id.clone());
    let conn = Memo::new(move |_| app.conn.link(&hid.get_value()).conn);
    let data = RwSignal::new(None::<Value>);
    let error = RwSignal::new(None::<String>);
    let tick = RwSignal::new(0u32);
    let alive = StoredValue::new(true);
    on_cleanup(move || {
        let _ = alive.try_set_value(false);
    });
    Effect::new(move |_| {
        tick.track();
        if conn.get() != Conn::Online {
            return;
        }
        let Some(c) = app.conn.client_of(&hid.get_value()) else {
            return;
        };
        spawn_local(async move {
            let r = load_accounts(c).await;
            if !alive.try_get_value().unwrap_or(false) {
                return;
            }
            match r {
                Ok(v) => {
                    data.set(Some(v));
                    error.set(None);
                }
                Err(e) => error.set(Some(e)),
            }
        });
    });
    let reload = Callback::new(move |_| tick.update(|t| *t += 1));
    let name = host.name.clone();
    view! {
        {named.then(|| view! {
            <div class="acct-host">
                <span class="t-label">{name}</span>
                <span class="t-mono faint">
                    {move || match conn.get() {
                        Conn::Online => "connected",
                        Conn::Connecting => "connecting…",
                        Conn::Offline => "offline",
                    }}
                </span>
            </div>
        })}
        {move || {
            if conn.get() != Conn::Online {
                let t = if conn.get() == Conn::Connecting { "Connecting…" } else { "Offline; its accounts show once it is back." };
                return view! { <p class="set-note top">{t}</p> }.into_any();
            }
            if let Some(e) = error.get() {
                return view! {
                    <div class="set-status">
                        <span class="set-status-err">{format!("Couldn’t load accounts: {e}")}</span>
                        <Button label="Retry" on_press=reload />
                    </div>
                }
                .into_any();
            }
            let Some(d) = data.get() else {
                return view! { <div class="set-status"><span class="t-label">"loading accounts…"</span></div> }.into_any();
            };
            let accounts = d.pointer("/list/accounts").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut groups: Vec<(String, Vec<Value>)> = Vec::new();
            for a in accounts {
                let p = s(&a, "provider");
                match groups.iter_mut().find(|g| g.0 == p) {
                    Some(g) => g.1.push(a),
                    None => groups.push((p, vec![a])),
                }
            }
            // A provider the host doesn't have shows only while it still holds a sign-in.
            let on_host = |p: &str| config::on_host(d.get("snapshot"), p);
            groups.retain(|(p, accts)| {
                on_host(p) || accts.iter().any(|a| a["authenticated"] == true)
            });
            let rest: Vec<String> = d
                .pointer("/list/capabilities")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|c| s(c, "provider"))
                .filter(|p| on_host(p) && !groups.iter().any(|g| &g.0 == p))
                .collect();
            // Providers whose extra accounts are switched on. An older daemon that does not say is
            // taken as on, so its accounts stay addable.
            let enabled: std::collections::HashSet<String> = d
                .pointer("/list/capabilities")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|c| c.get("enabled") != Some(&Value::Bool(false)))
                .map(|c| s(c, "provider"))
                .collect();
            let rest_on: Vec<(String, bool)> = rest.iter().map(|p| (p.clone(), enabled.contains(p))).collect();
            let usage = d.get("usage").cloned().unwrap_or(Value::Null);
            let models = d.get("models").cloned().unwrap_or(Value::Null);
            let hid = hid.get_value();
            let all: Vec<String> = groups.iter().map(|g| g.0.clone()).collect();
            let hid_t = hid.clone();
            view! {
                {groups
                    .into_iter()
                    .enumerate()
                    .map(|(i, (prov, accts))| {
                        let tint = SWATCH[i % SWATCH.len()];
                        let on_prov = enabled.contains(&prov);
                        let hid2 = hid.clone();
                        let hid = hid.clone();
                        let usage = usage.clone();
                        let pm: Vec<ModelInfo> = models
                            .get(&prov)
                            .and_then(|m| serde_json::from_value(m.clone()).ok())
                            .unwrap_or_default();
                        view! {
                            <Section title=provider_label(&prov)>
                                {accts
                                    .into_iter()
                                    .map(|a| {
                                        let u = usage.get(s(&a, "id")).cloned();
                                        view! { <AccountRow host_id=hid.clone() account=a usage=u tint=tint models=pm.clone() reload=reload /> }
                                    })
                                    .collect_view()}
                                <AddAccount host_id=hid2 enabled=on_prov provider=prov reload=reload />
                            </Section>
                        }
                    })
                    .collect_view()}
                {(!rest.is_empty()).then(|| view! {
                    <Section title="Other providers">
                        {rest_on.into_iter().map(|(p, on)| view! { <AddAccount host_id=hid.clone() enabled=on provider=p reload=reload /> }).collect_view()}
                    </Section>
                })}
                <Transfer host_id=hid_t providers=all reload=reload />
            }
            .into_any()
        }}
    }
}

pub(super) fn client_of(host_id: &str) -> Result<DaemonClient, String> {
    crate::state::get()
        .conn
        .client_of(host_id)
        .filter(|c| c.is_connected())
        .ok_or_else(|| "host offline".to_owned())
}

#[component]
fn AccountRow(
    host_id: String,
    account: Value,
    usage: Option<Value>,
    tint: &'static str,
    models: Vec<ModelInfo>,
    reload: Callback<()>,
) -> impl IntoView {
    let tint = account_tint(&account, tint);
    let prefs_view = StoredValue::new((account.clone(), models));
    let open = RwSignal::new(false);
    let act = Action::new();
    let id = s(&account, "id");
    let provider = s(&account, "provider");
    let authed = account.get("authenticated") == Some(&Value::Bool(true));
    let active = account.get("isActive") == Some(&Value::Bool(true));
    let u = usage.clone().unwrap_or(Value::Null);
    let sub = [
        u.get("accountEmail")
            .and_then(Value::as_str)
            .map(str::to_owned),
        u.get("planLabel")
            .and_then(Value::as_str)
            .map(str::to_owned),
        account
            .get("configDir")
            .and_then(Value::as_str)
            .map(str::to_owned),
        Some(if authed {
            "signed in".to_owned()
        } else {
            "signed out".to_owned()
        }),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ");
    let windows: Vec<Value> = u
        .get("windows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .take(2)
        .collect();
    let new_name = RwSignal::new(s(&account, "name"));
    let ctx = StoredValue::new((host_id, id, provider));
    let rpc = move |key: &'static str, req: &'static str, fields: Value| {
        let (h, _, _) = ctx.get_value();
        act.run(
            key,
            async move {
                let c = client_of(&h)?;
                ns(&c, req, fields).await
            },
            move |_| reload.run(()),
        );
    };
    let rename = move || {
        let n = new_name.get_untracked().trim().to_owned();
        if n.is_empty() {
            return;
        }
        let (_, id, _) = ctx.get_value();
        rpc(
            "rename",
            "provider.account.rename.request",
            json!({ "accountId": id, "name": n }),
        );
    };
    let sign_in = Callback::new(move |_| {
        let (h, id, p) = ctx.get_value();
        open_sign_in(SignInTarget {
            host_id: Some(h),
            provider: p,
            account_id: Some(id),
            account_name: None,
            install_first: false,
        });
    });
    view! {
        <div class="acct">
            <div class="acct-row">
                <span class="acct-sw" style=format!("background:var(--{tint})")></span>
                <div class="acct-text">
                    <span class="acct-name">
                        {s(&account, "name")}
                        // "active", not "default": a provider's built-in account is itself
                        // named "default" until renamed, so the old badge read as a duplicate.
                        {active.then(|| view! { <Pill text="active" /> })}
                    </span>
                    <span class="set-row-hint ellipsis">{sub}</span>
                </div>
                {(!windows.is_empty()).then(|| view! {
                    <div class="acct-windows">
                        {windows.into_iter().map(|w| {
                            let pct = w.get("usedPct").and_then(Value::as_f64);
                            view! {
                                <span class="acct-window">
                                    <span class="t-label">{s(&w, "label")}</span>
                                    <Meter pct=pct />
                                </span>
                            }
                        }).collect_view()}
                    </div>
                })}
                {(!authed).then(|| view! { <Button kind=ButtonKind::Primary label="Sign in" on_press=sign_in /> })}
                <Button label=Signal::derive(move || if open.get() { "Done".to_owned() } else { "Manage".to_owned() }) on_press=Callback::new(move |_| open.update(|o| *o = !*o)) />
            </div>
            <Show when=move || open.get()>
                <div class="acct-manage m-enter">
                    <ErrorLine text=act.error />
                    // Every account can be renamed, the built-in `default:<provider>` one
                    // included; only the label changes, the config directory stays put.
                    <div class="set-acts grow">
                        <Input value=new_name placeholder="Account name" grow=true on_enter=Callback::new(move |_| rename()) />
                        <Button
                            label="Rename"
                            disabled=Signal::derive(move || act.busy() || new_name.get().trim().is_empty())
                            on_press=Callback::new(move |_| rename())
                        />
                    </div>
                    {move || {
                        let (a, m) = prefs_view.get_value();
                        let (h, _, _) = ctx.get_value();
                        view! { <AccountPrefs host_id=h account=a models=m reload=reload /> }
                    }}
                    <Acts>
                        {(!active).then(|| view! {
                            <Button
                                label="Make active"
                                disabled=Signal::derive(move || act.busy())
                                on_press=Callback::new(move |_| {
                                    let (_, id, p) = ctx.get_value();
                                    rpc("default", "provider.account.set_active.request", json!({ "provider": p, "accountId": id }));
                                })
                            />
                        })}
                        {authed.then(|| view! { <Button label="Sign in again" on_press=sign_in /> })}
                        {authed.then(|| view! {
                            <Confirm
                                label="Sign out"
                                confirm="Sign out"
                                pending=Signal::derive(move || act.pending.get() == Some("signout"))
                                on_confirm=Callback::new(move |_| {
                                    let (_, id, _) = ctx.get_value();
                                    rpc("signout", "provider.account.sign_out.request", json!({ "accountId": id }));
                                })
                            />
                        })}
                        <Confirm
                            label="Remove"
                            confirm="Remove account"
                            pending=Signal::derive(move || act.pending.get() == Some("delete"))
                            on_confirm=Callback::new(move |_| {
                                let (_, id, _) = ctx.get_value();
                                rpc("delete", "provider.account.delete.request", json!({ "accountId": id }));
                            })
                        />
                    </Acts>
                </div>
            </Show>
        </div>
    }
}

#[component]
fn AddAccount(
    host_id: String,
    provider: String,
    /// Extra accounts are off for some providers until an owner turns them on; the daemon refuses
    /// the switch for anyone else and the error line says so (ui-next 78dde400).
    enabled: bool,
    reload: Callback<()>,
) -> impl IntoView {
    let adding = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let act = Action::new();
    let ctx = StoredValue::new((host_id, provider.clone()));
    let label = provider_label(&provider);
    let create = Callback::new(move |_| {
        let n = name.get_untracked().trim().to_owned();
        if n.is_empty() {
            return;
        }
        let (h, p) = ctx.get_value();
        act.run(
            "create",
            async move {
                let c = client_of(&h)?;
                ns(
                    &c,
                    "provider.account.create.request",
                    json!({ "provider": p, "name": n }),
                )
                .await
            },
            move |_| {
                adding.set(false);
                name.set(String::new());
                reload.run(());
            },
        );
    });
    let turn_on = Callback::new(move |_| {
        let (h, p) = ctx.get_value();
        act.run(
            "enable",
            async move {
                let c = client_of(&h)?;
                ns(
                    &c,
                    "provider.account.set_enabled.request",
                    json!({ "provider": p, "enabled": true }),
                )
                .await
            },
            move |_| {
                reload.run(());
                adding.set(true);
            },
        );
    });
    if !enabled {
        let label = label.clone();
        return view! {
            <div class="acct-add">
                <div class="set-acts">
                    <Button
                        label=Signal::derive(move || if act.busy() { "Turning on…".to_owned() } else { format!("Turn on {label} accounts") })
                        on_press=turn_on
                        disabled=Signal::derive(move || act.busy())
                    />
                </div>
                <ErrorLine text=act.error />
            </div>
        }
        .into_any();
    }
    view! {
        <div class="acct-add">
            {move || if adding.get() {
                view! {
                    <div class="set-acts grow">
                        <Input value=name placeholder="Account name, e.g. work" grow=true autofocus=true on_enter=create />
                        <Button label="Cancel" on_press=Callback::new(move |_| adding.set(false)) />
                        <Button kind=ButtonKind::Primary label="Add" disabled=Signal::derive(move || act.busy()) on_press=create />
                    </div>
                }.into_any()
            } else {
                let label = label.clone();
                view! {
                    <button class="acct-add-btn" on:click=move |_| adding.set(true)>
                        <Icon ico=Ico::Plus size=13.0 class="cyan2" />
                        <span>{format!("Add a {label} account")}</span>
                    </button>
                }.into_any()
            }}
            <ErrorLine text=act.error />
        </div>
    }
    .into_any()
}

// ----- permission modes -----------------------------------------------------------------------

const PROVIDERS: [&str; 4] = ["claude", "codex", "copilot", "opencode"];

const MODES: &[(&str, &str, [&str; 4])] = &[
    (
        "Plan",
        "Read and propose; nothing changes until you approve the plan",
        ["Plan Mode", "Plan feature", "Plan", "Plan"],
    ),
    (
        "Ask",
        "Ask before every edit and command",
        ["Always Ask", "Default Permissions", "Agent", "—"],
    ),
    (
        "Auto-edit",
        "Edit files freely, ask before commands",
        ["Accept File Edits", "Auto-review", "—", "Build"],
    ),
    (
        "Auto",
        "Provider decides what is safe; asks for risky actions",
        ["Auto mode", "—", "—", "—"],
    ),
    (
        "Unattended",
        "Never asks. Use in sandboxes and throwaway worktrees",
        ["Bypass", "Full Access", "Allow All", "—"],
    ),
];

#[component]
pub fn PermissionModes() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let start = move || {
        let mut o = vec![
            ("plan", "Plan"),
            ("ask", "Ask"),
            ("edits", "Auto-edit"),
            ("auto", "Auto"),
        ];
        if prefs.flag("allowUnattended") {
            o.push(("unattended", "Unattended"));
        }
        opts(&o)
    };
    // Columns for the providers the host has.
    let cfg = config::get();
    let shown = Memo::new(move |_| {
        PROVIDERS.map(|p| cfg.providers.with(|h| config::on_host(h.as_ref(), p)))
    });
    let columns = move || (0..PROVIDERS.len()).filter(move |i| shown.get()[*i]);
    view! {
        <Lede>"One vocabulary across providers. Each mode maps to the provider’s own name; providers that lack a level skip it in the picker."</Lede>
        <Section title="Modes">
            <div class="set-table-wrap">
                <table class="set-table modes">
                    <thead>
                        <tr>
                            <th class="t-label">"Mode"</th>
                            {move || columns().map(|i| view! { <th class="t-label">{provider_label(PROVIDERS[i])}</th> }).collect_view()}
                        </tr>
                    </thead>
                    <tbody>
                        {MODES.iter().map(|(name, desc, map)| view! {
                            <tr>
                                <td class="mode-cell">
                                    <span class="set-row-label">{*name}</span>
                                    <span class="set-row-hint">{*desc}</span>
                                </td>
                                {move || columns().map(|i| view! { <td class="t-mono" class:faint=map[i] == "—">{map[i]}</td> }).collect_view()}
                            </tr>
                        }).collect_view()}
                    </tbody>
                </table>
            </div>
        </Section>
        <Section title="Defaults">
            <Row label="New sessions start in">
                {move || view! {
                    <Seg
                        options=start()
                        value=Signal::derive(move || prefs.text("defaultMode"))
                        on_change=Callback::new(move |v: String| prefs.set("defaultMode", v))
                    />
                }}
            </Row>
            <Row label="Allow Unattended" hint="Off hides it from the picker on every client"><PrefToggle key="allowUnattended" /></Row>
            <Row label="Unattended only in worktrees" hint="Never on Local isolation">
                <PrefToggle key="unattendedWorktreesOnly" disabled=Signal::derive(move || !prefs.flag("allowUnattended")) />
            </Row>
            <Row label="⇧Tab cycles"><PrefSeg key="shiftTab" options=&[("safe", "Plan → Ask → Auto-edit"), ("all", "All modes")] /></Row>
        </Section>
    }
}

// ----- usage ----------------------------------------------------------------------------------

/// Plan usage per provider account on the active host, and the meter prefs.
#[component]
pub fn PlanUsage() -> impl IntoView {
    let usage = config::use_rpc(
        |c: DaemonClient| async move {
            ns(
                &c,
                "provider.usage.list.request",
                json!({ "maxAgeMs": 300_000 }),
            )
            .await
        },
        Signal::derive(|| true),
        None,
    );
    view! {
        <Section title="Plan usage">
            <RpcStatus rpc=usage what="usage">
                {move || {
                    let mut list = usage.data.get().and_then(|d| d.get("providers").and_then(Value::as_array).cloned()).unwrap_or_default();
                    // One with nothing to report is listed only if the host has it.
                    list.retain(|p| {
                        s(p, "status") != "unavailable"
                            || config::get().providers.with(|h| config::on_host(h.as_ref(), &s(p, "providerId")))
                    });
                    if list.is_empty() {
                        return view! { <Block><span class="set-row-hint">"No provider reports plan usage on this host."</span></Block> }.into_any();
                    }
                    list.into_iter().map(|p| {
                        let title = provider_label(&s(&p, "providerId"));
                        let sub = [s(&p, "accountEmail"), s(&p, "planLabel")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
                        let windows = p.get("windows").and_then(Value::as_array).cloned().unwrap_or_default();
                        view! {
                            <Item title=title sub=sub>
                                {windows.into_iter().take(3).map(|w| view! {
                                    <span class="acct-window">
                                        <span class="t-label">{s(&w, "label")}</span>
                                        <Meter pct=w.get("usedPct").and_then(Value::as_f64) />
                                    </span>
                                }).collect_view()}
                            </Item>
                        }
                    }).collect_view().into_any()
                }}
            </RpcStatus>
        </Section>
    }
}

/// This device › Usage meter: how the composer and status-bar rings refresh and warn.
#[component]
pub fn UsageMeter() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let num = move |k: &'static str| {
        Signal::derive(move || prefs.all.with(|m| m.get(k).and_then(Value::as_f64)))
    };
    let set_num = move |k: &'static str| {
        Callback::new(move |v: Option<f64>| {
            if let Some(v) = v {
                prefs.set(k, v);
            }
        })
    };
    view! {
        <Section title="Meters">
            <Row label="Refresh on a timer" hint="The usage endpoint rate-limits; Frogg backs off on its own when it does">
                <PrefToggle key="meterTimer" />
                <NumField value=num("meterSeconds") on_change=set_num("meterSeconds") unit="s" min=30.0 max=3600.0 />
            </Row>
            <Row label="Refresh on hover" hint="Pointer over the usage panel"><PrefToggle key="meterHover" /></Row>
            <Row label="Refresh after a reply" hint="When a session finishes a turn"><PrefToggle key="meterAfterReply" /></Row>
            <Row label="Warning at"><NumField value=num("warnPct") on_change=set_num("warnPct") unit="%" min=1.0 max=100.0 /></Row>
            <Row label="Critical at"><NumField value=num("criticalPct") on_change=set_num("criticalPct") unit="%" min=1.0 max=100.0 /></Row>
            <Row label="Animate changes"><PrefToggle key="meterAnimate" /></Row>
            <Row label="Show cost" hint="The session's spend next to the rings; off by default"><PrefToggle key="meterCost" /></Row>
        </Section>
        <LimitHit />
    }
}

/// "When a limit is hit": the composer countdown. Resuming is a host setting (Host › Sessions).
#[component]
fn LimitHit() -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let countdown = vec![
        SelectOption::new("reset", "Count down to the reset"),
        SelectOption::new("off", "No countdown"),
    ];
    view! {
        <Section title="When a limit is hit">
            <Row label="Auto-resume countdown" hint="Shown in the composer; cancel any time">
                <Select
                    options=countdown
                    value=Signal::derive(move || prefs.text("resumeCountdown"))
                    on_change=Callback::new(move |v: String| prefs.set("resumeCountdown", v))
                />
            </Row>
        </Section>
    }
}

#[cfg(test)]
mod catalog_tests {
    use super::*;

    #[test]
    fn catalog_is_offered_until_installed() {
        assert_eq!(addable_providers(&[]).len(), 2);
        assert!(addable_providers(&["antigravity".into(), "hermes".into()]).is_empty());
        assert_eq!(addable_providers(&["antigravity".into()])[0].id, "hermes");
    }

    #[test]
    fn antigravity_takes_geminis_place() {
        let p = replace_gemini_patch();
        assert_eq!(p["removeProviders"], json!(["gemini"]));
        assert_eq!(
            p["providers"]["antigravity"]["command"],
            json!(["agy", "acp"])
        );
    }

    #[test]
    fn patch_matches_classic_config_entry() {
        let p = catalog_provider_patch(&PROVIDER_CATALOG[0]);
        let g = &p["providers"]["antigravity"];
        assert_eq!(g["extends"], "acp");
        assert_eq!(g["enabled"], true);
        assert_eq!(g["command"], json!(["agy", "acp"]));
        assert!(g["env"].as_object().unwrap().is_empty());
    }
}

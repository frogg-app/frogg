//! Native `provider.account.*`, `provider.update.*`, `provider.usage.list` and
//! `provider.claude_plugins.list` for the daemon with no Node worker. Ports of
//! `ProviderAccountSession` + `ProviderAccountStore`, `ProviderUpdateSession` +
//! `ProviderUpdateService` and `listClaudePluginSources`; the payloads match theirs.

use super::accounts::is_hidden;
use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// `PROVIDER_ACCOUNT_CAPABILITIES` from `@frogg/protocol/provider-accounts`, verbatim.
const CAPABILITIES_JSON: &str = include_str!("provider_account_capabilities.json");
const DEFAULT_NAME: &str = "default";
const BUNDLE_VERSION: u64 = 1;
const SYSTEM_PROMPT_MAX: usize = 20_000;

/// Every request type this module answers.
pub const TYPES: &[&str] = &[
    "provider.account.list.request",
    "provider.account.create.request",
    "provider.account.delete.request",
    "provider.account.set_active.request",
    "provider.account.rename.request",
    "provider.account.set_enabled.request",
    "provider.account.sign_out.request",
    "provider.account.import.request",
    "provider.account.export.request",
    "provider.account.set_allowed_models.request",
    "provider.account.set_preferences.request",
    "provider.claude_plugins.list.request",
    "provider.update.check.request",
    "provider.update.install.request",
    "provider.update.set_preferences.request",
    "provider.usage.list.request",
];

pub fn claims(kind: &str) -> bool {
    TYPES.contains(&kind)
}

/// The response messages for `message`, and whether the provider accounts changed
/// (the caller then re-pushes the providers snapshot, `refreshProviderAccounts`).
pub async fn handle(home: &Path, user_home: &Path, message: &Value) -> (Vec<Value>, bool) {
    let kind = message["type"].as_str().unwrap_or("");
    let request_id = message.get("requestId").cloned().unwrap_or(json!(""));
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    let s = |k: &str| {
        message
            .get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let response = kind.replace(".request", ".response");
    let result = match kind {
        "provider.account.list.request" => Ok(Vec::new()),
        "provider.account.create.request" => {
            let linked = message
                .get("linkedFolders")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect::<Vec<_>>()
                });
            store.create(&s("provider"), &s("name"), linked)
        }
        "provider.account.delete.request" => store.delete(&s("accountId")),
        "provider.account.set_active.request" => store.set_active(
            &s("provider"),
            message.get("accountId").and_then(Value::as_str),
        ),
        "provider.account.set_enabled.request" => store.set_enabled(
            &s("provider"),
            message
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        ),
        "provider.account.rename.request" => store.rename(&s("accountId"), &s("name")),
        "provider.account.sign_out.request" => store.sign_out(&s("accountId")),
        "provider.account.import.request" => {
            store.import(message.get("bundle").unwrap_or(&Value::Null))
        }
        "provider.account.set_preferences.request" => store.set_preferences(
            &s("accountId"),
            message.get("preferences").unwrap_or(&Value::Null),
        ),
        "provider.account.set_allowed_models.request" => store.set_allowed_models(
            &s("accountId"),
            message
                .get("allowedModels")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                }),
        ),
        "provider.account.export.request" => {
            let ids: Option<Vec<String>> =
                message
                    .get("accountIds")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    });
            let payload = match store.export(&s("provider"), ids.as_deref()) {
                Ok(bundle) => json!({ "requestId": request_id, "bundle": bundle, "error": null }),
                Err(e) => json!({ "requestId": request_id, "bundle": null, "error": e }),
            };
            return (vec![json!({ "type": response, "payload": payload })], false);
        }
        "provider.claude_plugins.list.request" => {
            let sources = claude_plugin_sources(&store);
            let payload = json!({ "requestId": request_id, "sources": sources, "error": null });
            return (vec![json!({ "type": response, "payload": payload })], false);
        }
        "provider.update.check.request" => {
            let force = message.get("forceRefresh") == Some(&Value::Bool(true));
            let reply = updates::snapshot_response(
                &response,
                &request_id,
                &updates::Env::host(home, user_home),
                force,
            )
            .await;
            return (vec![reply], false);
        }
        "provider.update.set_preferences.request" => {
            if let Err(e) = updates::write_preferences(home, message) {
                return (
                    vec![rpc_error(
                        &request_id,
                        kind,
                        &format!("Failed to save provider update preferences: {e}"),
                        "provider_update_preferences_failed",
                    )],
                    false,
                );
            }
            let reply = updates::snapshot_response(
                &response,
                &request_id,
                &updates::Env::host(home, user_home),
                false,
            )
            .await;
            return (vec![reply], false);
        }
        "provider.update.install.request" => {
            let provider = s("provider");
            let r = updates::install(&updates::Env::host(home, user_home), &provider).await;
            let mut payload = r;
            payload["requestId"] = request_id;
            return (vec![json!({ "type": response, "payload": payload })], false);
        }
        "provider.usage.list.request" => {
            return (vec![usage_list(&store, message, &request_id).await], false);
        }
        _ => return (Vec::new(), false),
    };
    let mutation = kind != "provider.account.list.request";
    let (mut warnings, error, changed) = match result {
        Ok(w) => (w, Value::Null, mutation),
        Err(e) => (Vec::new(), json!(e), false),
    };
    if changed {
        warnings.extend(store.sync_aliases());
    }
    let mut payload = store.build_result(message["includeHidden"] == true);
    if !mutation && message["includeKeyAccounts"] == true {
        store.add_key_accounts(&mut payload);
    }
    if !mutation {
        if let Some(account) = store.sign_in_account(&s("provider")) {
            payload["accounts"] = json!([account]);
        }
    }
    payload["requestId"] = request_id;
    if !warnings.is_empty() {
        payload["warnings"] = json!(warnings);
    }
    payload["error"] = error;
    (
        vec![json!({ "type": response, "payload": payload })],
        changed,
    )
}

fn rpc_error(request_id: &Value, request_type: &str, error: &str, code: &str) -> Value {
    json!({ "type": "rpc_error", "payload": {
        "requestId": request_id, "requestType": request_type, "error": error, "code": code,
    }})
}

/// `handleProviderUsageListRequest`. Only the provider the client named is scoped
/// (COMPAT(providerUsageAccountScoped)): `providerAccountId` absent means its active
/// account, `null` its primary directory.
async fn usage_list(store: &Store, message: &Value, request_id: &Value) -> Value {
    let mut dirs = std::collections::HashMap::new();
    if let Some(provider) = message
        .get("provider")
        .and_then(Value::as_str)
        .filter(|p| !p.is_empty())
    {
        let account = message
            .get("providerAccountId")
            .map(|v| v.as_str().filter(|s| !s.is_empty()));
        if let Some(dir) = store.usage_config_dir(provider, account) {
            dirs.insert(provider.to_owned(), dir);
        }
    }
    let max_age = message
        .get("maxAgeMs")
        .and_then(Value::as_f64)
        .map(|m| m as i64);
    let usage = super::usage::list(store.user.clone(), max_age, &dirs).await;
    json!({ "type": "provider.usage.list.response", "payload": {
        "requestId": request_id, "fetchedAt": usage.fetched_at, "providers": usage.providers,
    }})
}

fn capabilities() -> Vec<Value> {
    serde_json::from_str(CAPABILITIES_JSON).expect("provider account capabilities")
}

fn default_id(provider: &str) -> String {
    format!("default:{provider}")
}

fn parse_default_id(id: &str) -> Option<&str> {
    id.strip_prefix("default:").filter(|p| !p.is_empty())
}

/// `toProviderAccountSlug`.
fn slug(name: &str) -> Option<String> {
    let slug = name.trim().to_lowercase();
    if slug.is_empty() || slug.chars().count() > 64 {
        return None;
    }
    let ok = slug.split('-').all(|part| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    });
    ok.then_some(slug)
}

/// `normalizeProviderAccountDisplayName`.
fn display_name(name: &str) -> Option<String> {
    let t = name.trim();
    let len = t.encode_utf16().count();
    if len == 0 || len > 64 || t.contains(['\r', '\n', '\t', '\0']) {
        return None;
    }
    Some(t.to_string())
}

fn unverified(cap: &Value) -> bool {
    cap.get("verified") == Some(&Value::Bool(false))
}

fn verification_note(cap: &Value) -> String {
    cap["verificationNote"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| {
            "its config directory and credential files were never confirmed against the CLI.".into()
        })
}

fn home_mode(cap: &Value) -> bool {
    cap["configDirMode"] == "home"
}

/// Where an account's credential files are named from. In home mode that is a home: the
/// account's own directory, or for the default account the home its primary dir sits in.
fn credential_root(config_dir: &str, cap: &Value) -> PathBuf {
    let dir = Path::new(config_dir);
    let primary = Path::new(cap["primaryDirName"].as_str().unwrap_or(""));
    if home_mode(cap) && dir.ends_with(primary) {
        let up = primary.components().count();
        return dir.ancestors().nth(up).unwrap_or(dir).to_path_buf();
    }
    dir.to_path_buf()
}

fn strs(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// `path.resolve` without touching the filesystem.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

type Res<T> = Result<T, String>;

/// How to sign one account in: its login command and the environment that points the
/// provider's CLI at it.
#[derive(Debug, PartialEq)]
pub struct AccountLaunch {
    pub command: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// `resolveProviderAccountEnvById`. None for an unknown account, or a stored one whose
/// provider has accounts disabled.
pub fn account_launch(home: &Path, user_home: &Path, account_id: &str) -> Option<AccountLaunch> {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    let (cap, env) = match store.find_account(account_id) {
        Some(account) => {
            let cap = store.capability(account["provider"].as_str()?)?;
            if cap["enabled"] != true {
                return None;
            }
            let key = cap["configDirEnv"].as_str()?.to_string();
            let dir = account["configDir"].as_str()?.to_string();
            (cap, vec![(key, dir)])
        }
        // The implicit default account is the provider's own config dir: no overlay, no opt-in.
        None => (store.capability(parse_default_id(account_id)?)?, Vec::new()),
    };
    Some(AccountLaunch {
        command: cap["loginCommand"]["command"].as_str()?.to_string(),
        args: strs(&cap["loginCommand"]["args"]),
        env,
    })
}

/// Refuses to change the account of a session when either end is hidden: whoever manages a
/// hidden account decides what runs on it. Arguments as in [`transfer_config_dirs`].
pub fn check_account_change(
    home: &Path,
    user_home: &Path,
    provider: &str,
    from: Option<Option<&str>>,
    to: Option<&str>,
) -> Res<()> {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    let from = match from {
        Some(id) => id.map(str::to_owned),
        None => store
            .active_ids()
            .get(provider)
            .and_then(Value::as_str)
            .map(str::to_owned),
    };
    let hidden = |id: Option<&str>| {
        id.and_then(|id| store.find_account(id))
            .is_some_and(|a| is_hidden(&a))
    };
    if from.as_deref() != to && (hidden(from.as_deref()) || hidden(to)) {
        return Err("This session's account is managed elsewhere and cannot be changed.".into());
    }
    Ok(())
}

/// `assertTransferableProviderAccount` + `resolveProviderAccountConfigDir` for both ends
/// of `agent.provider_account.transfer`. `from`: None = absent (the active account),
/// Some(None) = the primary dir. `to`: None = the primary dir.
pub fn transfer_config_dirs(
    home: &Path,
    user_home: &Path,
    provider: &str,
    from: Option<Option<&str>>,
    to: Option<&str>,
) -> Res<(PathBuf, PathBuf)> {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    let cap = store
        .capability(provider)
        .filter(|c| c["enabled"] == true)
        .ok_or_else(|| format!("Provider accounts are not enabled for \"{provider}\"."))?;
    if let Some(id) = to {
        let known = parse_default_id(id) == Some(provider)
            || store
                .find_account(id)
                .is_some_and(|a| a["provider"] == provider);
        if !known {
            return Err(format!(
                "Unknown provider account \"{id}\" for provider \"{provider}\"."
            ));
        }
    }
    let resolve = |id: Option<Option<&str>>| -> PathBuf {
        let primary = store.primary_dir(&cap);
        let config_dir_of = |dir: &str| {
            if home_mode(&cap) {
                Path::new(dir).join(cap["primaryDirName"].as_str().unwrap_or(""))
            } else {
                PathBuf::from(dir)
            }
        };
        let active = || {
            store
                .active_ids()
                .get(provider)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let resolved = match id {
            None => active(),
            Some(id) => id.map(str::to_owned),
        };
        let Some(id) = resolved else { return primary };
        if parse_default_id(&id) == Some(provider) {
            return primary;
        }
        let dir_of = |id: &str| {
            store
                .find_account(id)
                .filter(|a| a["provider"] == provider)
                .and_then(|a| a["configDir"].as_str().map(str::to_owned))
        };
        dir_of(&id)
            .or_else(|| active().and_then(|a| dir_of(&a)))
            .map(|d| config_dir_of(&d))
            .unwrap_or(primary)
    };
    Ok((resolve(from), resolve(Some(to))))
}

/// `resolveAgentProviderAccountEnv` for one process of `provider`: what points its CLI at
/// `account` (None: the active one, Some(None): the provider's own sign-in). An account that
/// cannot be used is an error, never another account's sign-in. This may set HOME, so it goes on
/// that process only.
pub fn account_env(
    home: Option<&Path>,
    provider: &str,
    account: &Option<Option<String>>,
) -> Res<Vec<(String, String)>> {
    let named = account.as_ref().and_then(Option::as_deref);
    let named = named.filter(|id| parse_default_id(id) != Some(provider));
    if account.is_some() && named.is_none() {
        return Ok(Vec::new());
    }
    let unusable = |why: &str| {
        let id = named.unwrap_or_default();
        format!("The account \"{id}\" chosen for {provider} cannot be used: {why}. Choose another account for this chat.")
    };
    let Some(home) = home else {
        return named.map_or(Ok(Vec::new()), |_| {
            Err(unusable("there is no Frogg folder"))
        });
    };
    let store = Store {
        home: home.to_path_buf(),
        user: PathBuf::new(),
    };
    let Some(cap) = store.capability(provider) else {
        return named.map_or(Ok(Vec::new()), |_| {
            Err(unusable("this provider has no accounts"))
        });
    };
    let entry = store.read_for_change()?.remove(provider);
    if cap["enabled"] != true {
        return named.map_or(Ok(Vec::new()), |_| {
            Err(unusable("accounts are turned off for this provider"))
        });
    }
    let active = store.active_ids().remove(provider);
    let Some(id) = named.or(active.as_ref().and_then(Value::as_str)) else {
        return Ok(Vec::new());
    };
    let accounts = entry.as_ref().map(accounts_of).unwrap_or_default();
    let dir = accounts
        .iter()
        .find(|a| a["id"] == id)
        .and_then(|a| a["configDir"].as_str())
        .ok_or_else(|| unusable("it no longer exists"))?;
    let key = cap["configDirEnv"].as_str().unwrap_or_default();
    Ok(vec![(key.to_string(), dir.to_string())])
}

/// The account a session of `provider` without one runs on: the active one, Some(None) for the
/// primary dir. None when the provider has no accounts, or config.json cannot be read.
pub fn active_account(home: &Path, user_home: &Path, provider: &str) -> Option<Option<String>> {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    store.read_for_change().ok()?;
    if store.capability(provider)?["enabled"] != true {
        return None;
    }
    let active = store.active_ids().remove(provider);
    Some(active.and_then(|id| id.as_str().map(str::to_owned)))
}

/// Whether the account new sessions of `provider` run on has credentials on this host. None
/// for a provider Frogg keeps no accounts for.
pub fn signed_in(home: &Path, user_home: &Path, provider: &str) -> Option<bool> {
    let active = active_account(home, user_home, provider).flatten();
    let account = account_of(home, user_home, provider, Some(active))?;
    Some(authenticated(&account, None))
}

fn account_of(
    home: &Path,
    user_home: &Path,
    provider: &str,
    account_id: Option<Option<String>>,
) -> Option<Value> {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    if store.capability(provider)?["enabled"] != true {
        return None;
    }
    let id = match account_id {
        None => store.active_ids().get(provider)?.as_str()?.to_owned(),
        Some(id) => id.unwrap_or_else(|| default_id(provider)),
    };
    let account = store.find_account(&id)?;
    if account["provider"] != provider {
        return None;
    }
    Some(account)
}

/// `ProviderAccountStore.allowedModelsFor`: the only models a session on this account may run,
/// None when it is not restricted (or the config cannot be read). `account_id` as in
/// [`account_system_prompt`].
pub fn account_allowed_models(
    home: &Path,
    user_home: &Path,
    provider: &str,
    account_id: Option<Option<String>>,
) -> Option<Vec<String>> {
    let account = account_of(home, user_home, provider, account_id)?;
    let models = account.get("allowedModels")?.as_array()?;
    Some(
        models
            .iter()
            .filter_map(|m| m.as_str().map(str::to_owned))
            .collect(),
    )
}

/// `ProviderAccountStore.systemPromptFor`: the account's `preferences.systemPrompt`.
/// `account_id` None = the provider's active account, Some(None) = its implicit default.
pub fn account_system_prompt(
    home: &Path,
    user_home: &Path,
    provider: &str,
    account_id: Option<Option<String>>,
) -> Option<String> {
    let account = account_of(home, user_home, provider, account_id)?;
    account["preferences"]["systemPrompt"]
        .as_str()
        .map(str::to_owned)
}

/// Brings the account commands in `~/.local/bin` up to date with `config.json` at startup.
pub fn sync_account_aliases(home: &Path, user_home: &Path) {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    for warning in store.sync_aliases() {
        tracing::warn!("{warning}");
    }
}

/// `ProviderAccountStore` over `$FROGG_HOME/config.json`.
struct Store {
    home: PathBuf,
    user: PathBuf,
}

impl Store {
    fn read_full(&self) -> Value {
        crate::daemon_config::config_value(&self.home)
    }

    /// [`Self::read`] for an account change: Err while config.json is damaged, before the
    /// change touches an account directory.
    fn read_for_change(&self) -> Res<Map<String, Value>> {
        let config = crate::daemon_config::config_for_write(&self.home)?;
        Ok(config
            .get("providerAccounts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default())
    }

    fn read(&self) -> Map<String, Value> {
        self.read_full()
            .get("providerAccounts")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    }

    fn write(&self, next: Map<String, Value>) -> Res<()> {
        let mut full = crate::daemon_config::config_for_write(&self.home)?;
        full["providerAccounts"] = Value::Object(next);
        crate::daemon_config::save_config(&self.home, &full)
    }

    fn list_capabilities(&self) -> Vec<Value> {
        let config = self.read();
        capabilities()
            .into_iter()
            .map(|mut cap| {
                let p = cap["provider"].as_str().unwrap_or("").to_string();
                if let Some(on) = config
                    .get(&p)
                    .and_then(|e| e.get("enabled"))
                    .and_then(Value::as_bool)
                {
                    cap["enabled"] = json!(on);
                }
                cap
            })
            .collect()
    }

    fn capability(&self, provider: &str) -> Option<Value> {
        self.list_capabilities()
            .into_iter()
            .find(|c| c["provider"] == provider)
    }

    fn require_enabled(&self, provider: &str) -> Res<Value> {
        let cap = self
            .capability(provider)
            .ok_or_else(|| format!("Provider \"{provider}\" does not support accounts."))?;
        if cap["enabled"] != true {
            let mut msg = format!(
                "Provider accounts are disabled for \"{provider}\". Turn on accounts for this provider in its provider settings."
            );
            if unverified(&cap) {
                msg.push_str(&format!(
                    " Note that this provider's account manifest is unverified: {}",
                    verification_note(&cap)
                ));
            }
            return Err(msg);
        }
        Ok(cap)
    }

    fn primary_dir(&self, cap: &Value) -> PathBuf {
        self.user.join(cap["primaryDirName"].as_str().unwrap_or(""))
    }

    fn active_ids(&self) -> Map<String, Value> {
        let mut out = Map::new();
        for (p, entry) in self.read() {
            let Some(id) = entry.get("activeAccountId").and_then(Value::as_str) else {
                continue;
            };
            if id.is_empty() {
                continue;
            }
            if accounts_of(&entry).iter().any(|a| a["id"] == id) {
                out.insert(p, json!(id));
            }
        }
        out
    }

    fn find_account(&self, id: &str) -> Option<Value> {
        self.read()
            .values()
            .flat_map(accounts_of)
            .find(|a| a["id"] == id)
    }

    fn locate(config: &Map<String, Value>, id: &str) -> Option<String> {
        config
            .iter()
            .find(|(_, e)| accounts_of(e).iter().any(|a| a["id"] == id))
            .map(|(p, _)| p.clone())
    }

    fn default_record(&self, cap: &Value, name: &str, created_at: String) -> Value {
        let provider = cap["provider"].as_str().unwrap_or("");
        json!({
            "id": default_id(provider), "provider": provider, "name": name,
            "configDir": self.primary_dir(cap), "linkedFolders": [], "createdAt": created_at,
        })
    }

    /// `list(provider, { includeImplicitDefault: true })`.
    fn list(&self, only: Option<&str>) -> Vec<Value> {
        self.list_with(only, false)
    }

    fn list_with(&self, only: Option<&str>, include_hidden: bool) -> Vec<Value> {
        let config = self.read();
        let caps = self.list_capabilities();
        let active = self.active_ids();
        let default_active = |id: &str| {
            parse_default_id(id).is_some_and(|p| match active.get(p) {
                None => true,
                Some(a) => a == id,
            })
        };
        let mut states = Vec::new();
        for (p, entry) in &config {
            if only.is_some_and(|o| o != p) {
                continue;
            }
            let cap = caps.iter().find(|c| c["provider"] == p.as_str());
            for account in accounts_of(entry) {
                if is_hidden(&account) && !include_hidden {
                    continue;
                }
                let id = account["id"].as_str().unwrap_or("").to_string();
                let mut state = account.clone();
                state["authenticated"] = json!(authenticated(&account, cap));
                state["isActive"] =
                    json!(default_active(&id) || entry.get("activeAccountId") == Some(&json!(id)));
                add_auth_kind(&mut state, cap);
                states.push(state);
            }
        }
        for cap in caps.iter().filter(|c| c["enabled"] == true) {
            let p = cap["provider"].as_str().unwrap_or("");
            if only.is_some_and(|o| o != p) {
                continue;
            }
            if config.get(p).and_then(|e| e.get("defaultRemoved")) == Some(&Value::Bool(true)) {
                continue;
            }
            let did = default_id(p);
            if states.iter().any(|s| s["id"] == did.as_str()) {
                continue;
            }
            let created = std::fs::metadata(self.primary_dir(cap))
                .and_then(|m| m.created())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let mut state = self.default_record(cap, DEFAULT_NAME, iso(created));
            state["authenticated"] = json!(authenticated(&state, Some(cap)));
            state["isActive"] = json!(default_active(&did));
            add_auth_kind(&mut state, Some(cap));
            states.push(state);
        }
        let rank = |s: &Value| u8::from(parse_default_id(s["id"].as_str().unwrap_or("")).is_none());
        let text = |s: &Value, k: &str| s[k].as_str().unwrap_or("").to_string();
        states.sort_by(|a, b| {
            locale_cmp(&text(a, "provider"), &text(b, "provider"))
                .then(rank(a).cmp(&rank(b)))
                .then_with(|| locale_cmp(&text(a, "name"), &text(b, "name")))
        });
        states
    }

    /// The default account of a provider whose accounts are off, for a client that asks about that
    /// provider to sign it in: signing in to the default needs no opt-in. Its directory is the
    /// home, as the sign-in starts there and the provider's own may not exist yet.
    fn sign_in_account(&self, provider: &str) -> Option<Value> {
        let cap = self.capability(provider)?;
        if cap["enabled"] == true || unverified(&cap) || !home_mode(&cap) {
            return None;
        }
        let mut state = self.default_record(&cap, DEFAULT_NAME, iso(0));
        state["configDir"] = json!(self.user);
        state["authenticated"] = json!(authenticated(&state, Some(&cap)));
        state["isActive"] = json!(true);
        Some(state)
    }

    /// The accounts a sandbox can have that the list leaves out: API keys and local servers set
    /// in a provider's `env`, and Antigravity's sign-in while its accounts are off. Only for a
    /// client that asks: they cannot be renamed, signed out or picked for a session.
    fn add_key_accounts(&self, payload: &mut Value) {
        let Some(accounts) = payload["accounts"].as_array_mut() else {
            return;
        };
        if let Some(cap) = self.capability("antigravity") {
            let mut state = self.default_record(&cap, DEFAULT_NAME, iso(0));
            let listed = accounts.iter().any(|a| a["id"] == state["id"]);
            if !listed && authenticated(&state, Some(&cap)) {
                state["authenticated"] = json!(true);
                state["isActive"] = json!(true);
                add_auth_kind(&mut state, Some(&cap));
                accounts.push(state);
            }
        }
        accounts.extend(crate::guests::accounts::key_rows(&self.home));
    }

    /// `syncAliases`: every stored account but a hidden one, or an unnamed default, which is the
    /// plain command.
    fn sync_aliases(&self) -> Vec<String> {
        let accounts: Vec<_> = self
            .read()
            .iter()
            .flat_map(|(provider, entry)| {
                accounts_of(entry)
                    .into_iter()
                    .map(move |a| (provider.clone(), a))
            })
            .filter(|(_, a)| !is_hidden(a))
            .filter_map(|(provider, a)| {
                let name = a["name"].as_str()?.to_string();
                let is_default = parse_default_id(a["id"].as_str()?).is_some();
                if is_default && name == DEFAULT_NAME {
                    return None;
                }
                let config_dir = match is_default {
                    true => None,
                    false => Some(a["configDir"].as_str()?.to_string()),
                };
                Some(super::account_aliases::Account {
                    provider,
                    name,
                    config_dir,
                })
            })
            .collect();
        super::account_aliases::sync(&self.home, &self.user, &accounts, &self.list_capabilities())
    }

    fn build_result(&self, include_hidden: bool) -> Value {
        json!({
            "accounts": self.list_with(None, include_hidden),
            "capabilities": self.list_capabilities(),
            "activeAccountIds": self.active_ids(),
        })
    }

    fn entry(config: &Map<String, Value>, provider: &str) -> Value {
        config
            .get(provider)
            .filter(|e| e.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}))
    }

    fn create(&self, provider: &str, name: &str, linked: Option<Vec<String>>) -> Res<Vec<String>> {
        let cap = self.require_enabled(provider)?;
        let slug = slug(name).ok_or_else(|| {
            format!("Account name \"{name}\" is not a valid slug. Use lowercase letters, digits and single hyphens.")
        })?;
        let mut config = self.read_for_change()?;
        let mut entry = Self::entry(&config, provider);
        let mut accounts = accounts_of(&entry);
        if accounts.iter().any(|a| a["name"] == slug.as_str()) {
            return Err(format!(
                "Account \"{slug}\" already exists for provider \"{provider}\"."
            ));
        }
        let primary = self.primary_dir(&cap);
        let config_dir = PathBuf::from(format!("{}-{slug}", primary.display()));
        let linkable = strs(&cap["linkableFolders"]);
        let requested = linked.unwrap_or_else(|| linkable.clone());
        let (link, unknown): (Vec<String>, Vec<String>) =
            requested.into_iter().partition(|f| linkable.contains(f));
        let provisioned = self.provision(&cap, &primary, &config_dir, &link);
        let account = json!({
            "id": uuid::Uuid::new_v4().to_string(), "provider": provider, "name": slug,
            "configDir": config_dir, "linkedFolders": provisioned.0,
            "createdAt": crate::now_iso8601(),
        });
        let id = account["id"].clone();
        accounts.push(account);
        entry["accounts"] = json!(accounts);
        if entry.get("activeAccountId").map_or(true, Value::is_null) {
            entry["activeAccountId"] = id;
        }
        config.insert(provider.into(), entry);
        self.write(config)?;
        let mut warnings = Vec::new();
        if unverified(&cap) {
            warnings.push(format!(
                "Provider \"{provider}\" has an unverified account manifest: {} Sign-in may write to the wrong directory or report the wrong state.",
                verification_note(&cap)
            ));
        }
        warnings.extend(unknown.iter().map(|f| {
            format!("Ignored unknown linkable folder \"{f}\" for provider \"{provider}\".")
        }));
        warnings.extend(provisioned.1);
        Ok(warnings)
    }

    /// `provisionProviderAccount`: (linked folders, warnings).
    fn provision(
        &self,
        cap: &Value,
        primary: &Path,
        account_dir: &Path,
        link: &[String],
    ) -> (Vec<String>, Vec<String>) {
        let mut warnings = Vec::new();
        let config_dir = if home_mode(cap) {
            account_dir.join(cap["primaryDirName"].as_str().unwrap_or(""))
        } else {
            account_dir.to_path_buf()
        };
        let _ = std::fs::create_dir_all(&config_dir);
        let linked = link
            .iter()
            .filter(|f| link_entry(primary, &config_dir, f, &mut warnings))
            .cloned()
            .collect();
        if home_mode(cap) {
            for entry in strs(&cap["homeLinks"]) {
                link_entry(&self.user, account_dir, &entry, &mut warnings);
            }
        }
        (linked, warnings)
    }

    fn delete(&self, id: &str) -> Res<Vec<String>> {
        let removed = || {
            vec!["Account removed. Its config directory was left on disk and can be deleted manually.".to_string()]
        };
        let provider = match parse_default_id(id) {
            Some(p) => {
                self.require_enabled(p)?;
                p.to_string()
            }
            None => {
                let p = Self::locate(&self.read(), id)
                    .ok_or_else(|| format!("Unknown provider account \"{id}\"."))?;
                self.require_enabled(&p)?;
                p
            }
        };
        let mut config = self.read_for_change()?;
        let mut entry = Self::entry(&config, &provider);
        let accounts: Vec<Value> = accounts_of(&entry)
            .into_iter()
            .filter(|a| a["id"] != id)
            .collect();
        if entry.get("activeAccountId") == Some(&json!(id)) {
            entry["activeAccountId"] = accounts
                .iter()
                .find(|a| !is_hidden(a))
                .map(|a| a["id"].clone())
                .unwrap_or(Value::Null);
        }
        entry["accounts"] = json!(accounts);
        if parse_default_id(id).is_some() {
            entry["defaultRemoved"] = json!(true);
        }
        config.insert(provider, entry);
        self.write(config)?;
        Ok(removed())
    }

    fn set_enabled(&self, provider: &str, enabled: bool) -> Res<Vec<String>> {
        if self.capability(provider).is_none() {
            return Err(format!(
                "Provider \"{provider}\" does not support accounts."
            ));
        }
        let mut config = self.read_for_change()?;
        let mut entry = Self::entry(&config, provider);
        entry["enabled"] = json!(enabled);
        config.insert(provider.into(), entry);
        self.write(config)?;
        Ok(Vec::new())
    }

    fn set_active(&self, provider: &str, id: Option<&str>) -> Res<Vec<String>> {
        self.require_enabled(provider)?;
        let mut config = self.read_for_change()?;
        let mut entry = Self::entry(&config, provider);
        if let Some(id) = id {
            if !accounts_of(&entry)
                .iter()
                .any(|a| a["id"] == id && !is_hidden(a))
            {
                return Err(format!(
                    "Unknown provider account \"{id}\" for provider \"{provider}\"."
                ));
            }
        }
        entry["activeAccountId"] = json!(id);
        config.insert(provider.into(), entry);
        self.write(config)?;
        Ok(Vec::new())
    }

    /// Applies `f` to the stored account, materialising the implicit default's
    /// record first when `id` names it (`rename`, `setAllowedModels`, `setPreferences`).
    fn update_account(
        &self,
        id: &str,
        default_name: &str,
        check: impl FnOnce(&[Value], &str) -> Res<()>,
        f: impl Fn(&mut Value),
    ) -> Res<Vec<String>> {
        let mut config = self.read_for_change()?;
        let existing = Self::locate(&config, id);
        let provider = existing
            .clone()
            .or_else(|| parse_default_id(id).map(str::to_owned))
            .ok_or_else(|| format!("Unknown provider account \"{id}\"."))?;
        let cap = self.require_enabled(&provider)?;
        let mut entry = Self::entry(&config, &provider);
        let mut accounts = accounts_of(&entry);
        check(&accounts, &provider)?;
        if existing.is_some() {
            for a in accounts.iter_mut().filter(|a| a["id"] == id) {
                f(a);
            }
        } else {
            let mut record = self.default_record(&cap, default_name, crate::now_iso8601());
            f(&mut record);
            accounts.push(record);
        }
        entry["accounts"] = json!(accounts);
        config.insert(provider, entry);
        self.write(config)?;
        Ok(Vec::new())
    }

    fn rename(&self, id: &str, name: &str) -> Res<Vec<String>> {
        let display = display_name(name).ok_or_else(|| {
            format!("Account name \"{name}\" is not usable. Use non-blank, single-line text of at most 64 characters.")
        })?;
        let d = display.clone();
        self.update_account(
            id,
            &display,
            |accounts, provider| {
                if accounts
                    .iter()
                    .any(|a| a["id"] != id && a["name"] == d.as_str())
                {
                    return Err(format!(
                        "Account \"{d}\" already exists for provider \"{provider}\"."
                    ));
                }
                Ok(())
            },
            |a| a["name"] = json!(display),
        )
    }

    fn set_allowed_models(&self, id: &str, models: Option<Vec<String>>) -> Res<Vec<String>> {
        let normalized = models.map(|m| {
            let mut out: Vec<String> = Vec::new();
            for model in m.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
                if !out.iter().any(|o| o == model) {
                    out.push(model.to_string());
                }
            }
            out
        });
        self.update_account(
            id,
            DEFAULT_NAME,
            |_, _| Ok(()),
            |a| match &normalized {
                None => {
                    a.as_object_mut().map(|o| o.remove("allowedModels"));
                }
                Some(m) => a["allowedModels"] = json!(m),
            },
        )
    }

    fn set_preferences(&self, id: &str, preferences: &Value) -> Res<Vec<String>> {
        let normalized = normalize_preferences(preferences);
        let config = self.read();
        let provider = Self::locate(&config, id)
            .or_else(|| parse_default_id(id).map(str::to_owned))
            .ok_or_else(|| format!("Unknown provider account \"{id}\"."))?;
        self.require_enabled(&provider)?;
        let hide = normalized.as_ref().is_some_and(|n| n["hidden"] == true);
        if hide && parse_default_id(id).is_some() {
            return Err("The default account cannot be hidden.".into());
        }
        if let Some(p) = normalized.as_ref().and_then(|n| n["systemPrompt"].as_str()) {
            if p.encode_utf16().count() > SYSTEM_PROMPT_MAX {
                return Err(format!(
                    "System prompt is longer than {SYSTEM_PROMPT_MAX} characters."
                ));
            }
        }
        self.update_account(
            id,
            DEFAULT_NAME,
            |_, _| Ok(()),
            |a| {
                if let Some(o) = a.as_object_mut() {
                    o.remove("preferences");
                    if let Some(n) = &normalized {
                        o.insert("preferences".into(), n.clone());
                    }
                }
            },
        )?;
        // New sessions must not start on an account nobody can see.
        if hide && self.active_ids().get(&provider) == Some(&json!(id)) {
            return self.set_active(&provider, None);
        }
        Ok(Vec::new())
    }

    fn credential_paths(&self, config_dir: &str, cap: &Value) -> Res<Vec<(String, PathBuf)>> {
        let root = credential_root(config_dir, cap);
        let root = root.to_string_lossy();
        strs(&cap["credentialFiles"])
            .into_iter()
            .map(|f| inside(&root, &f).map(|p| (f, p)))
            .collect()
    }

    fn sign_out(&self, id: &str) -> Res<Vec<String>> {
        let config = self.read_for_change()?;
        let (provider, account, cap) = match Self::locate(&config, id) {
            Some(p) => {
                let cap = self.require_enabled(&p)?;
                (p, self.find_account(id).unwrap_or_default(), cap)
            }
            None => {
                let p = parse_default_id(id)
                    .ok_or_else(|| format!("Unknown provider account \"{id}\"."))?;
                let cap = self.require_enabled(p)?;
                let rec = self.default_record(&cap, DEFAULT_NAME, crate::now_iso8601());
                (p.to_string(), rec, cap)
            }
        };
        let present: Vec<_> = self
            .credential_paths(account["configDir"].as_str().unwrap_or(""), &cap)?
            .into_iter()
            .filter(|(_, p)| p.exists())
            .collect();
        if present.is_empty() {
            return Err(format!(
                "Account \"{}\" is not signed in to provider \"{provider}\".",
                account["name"].as_str().unwrap_or("")
            ));
        }
        let mut warnings = Vec::new();
        for (file, path) in present {
            if let Err(e) = std::fs::remove_file(&path) {
                if e.kind() != std::io::ErrorKind::NotFound {
                    warnings.push(format!("Could not remove credential file \"{file}\": {e}"));
                }
            }
        }
        let mut config = self.read_for_change()?;
        let mut entry = Self::entry(&config, &provider);
        let accounts: Vec<Value> = accounts_of(&entry)
            .into_iter()
            .map(|mut a| {
                if a["id"] == id {
                    a.as_object_mut().map(|o| o.remove("lastAuthenticatedAt"));
                }
                a
            })
            .collect();
        entry["accounts"] = json!(accounts);
        config.insert(provider, entry);
        self.write(config)?;
        Ok(warnings)
    }

    fn export(&self, provider: &str, ids: Option<&[String]>) -> Res<Value> {
        let cap = self.require_enabled(provider)?;
        let stored: Vec<Value> = accounts_of(&Self::entry(&self.read(), provider))
            .into_iter()
            .filter(|a| a["provider"] == provider)
            .collect();
        let wanted = ids.filter(|i| !i.is_empty());
        if let Some(wanted) = wanted {
            for id in wanted {
                if !stored.iter().any(|a| a["id"] == id.as_str()) {
                    return Err(format!(
                        "Unknown provider account \"{id}\" for provider \"{provider}\"."
                    ));
                }
            }
        }
        let selected: Vec<Value> = stored
            .into_iter()
            .filter(|a| match wanted {
                Some(w) => w.iter().any(|id| a["id"] == id.as_str()),
                None => !is_hidden(a),
            })
            .collect();
        if selected.is_empty() {
            return Err(format!(
                "Provider \"{provider}\" has no accounts to export."
            ));
        }
        let mut accounts = Vec::new();
        for account in selected {
            let mut credentials = Vec::new();
            for (file, path) in
                self.credential_paths(account["configDir"].as_str().unwrap_or(""), &cap)?
            {
                if let Ok(bytes) = std::fs::read(&path) {
                    credentials.push(json!({
                        "file": file,
                        "contentsBase64": base64::engine::general_purpose::STANDARD.encode(bytes),
                    }));
                }
            }
            accounts.push(json!({ "account": account, "credentials": credentials }));
        }
        Ok(json!({
            "version": BUNDLE_VERSION, "provider": provider,
            "exportedAt": crate::now_iso8601(), "accounts": accounts,
        }))
    }

    fn import(&self, bundle: &Value) -> Res<Vec<String>> {
        if bundle["version"].as_u64() != Some(BUNDLE_VERSION) {
            return Err(format!(
                "Unsupported provider account bundle version {}; this daemon reads version {BUNDLE_VERSION}.",
                bundle["version"]
            ));
        }
        let provider = bundle["provider"].as_str().unwrap_or("");
        let cap = self.require_enabled(provider)?;
        let entries = bundle["accounts"].as_array().cloned().unwrap_or_default();
        if entries.is_empty() {
            return Err("Provider account bundle contains no accounts.".into());
        }
        let mut config = self.read_for_change()?;
        let mut entry = Self::entry(&config, provider);
        let mut accounts = accounts_of(&entry);
        let creds_allowed = strs(&cap["credentialFiles"]);
        let (mut seen_ids, mut seen_names): (Vec<Value>, Vec<Value>) = (
            accounts.iter().map(|a| a["id"].clone()).collect(),
            accounts.iter().map(|a| a["name"].clone()).collect(),
        );
        for e in &entries {
            let a = &e["account"];
            let name = a["name"].as_str().unwrap_or("");
            if a["provider"] != provider {
                return Err(format!(
                    "Bundle account \"{name}\" belongs to provider \"{}\", not \"{provider}\".",
                    a["provider"].as_str().unwrap_or("")
                ));
            }
            if seen_ids.contains(&a["id"]) {
                return Err(format!(
                    "Provider account id \"{}\" already exists for provider \"{provider}\". Remove it before importing.",
                    a["id"].as_str().unwrap_or("")
                ));
            }
            if seen_names.contains(&a["name"]) {
                return Err(format!(
                    "Provider account \"{name}\" already exists for provider \"{provider}\". Rename or remove it before importing."
                ));
            }
            if parse_default_id(a["id"].as_str().unwrap_or("")).is_some() {
                return Err(format!(
                    "Bundle account \"{name}\" carries a reserved default-account id and cannot be imported."
                ));
            }
            for c in e["credentials"].as_array().into_iter().flatten() {
                let file = c["file"].as_str().unwrap_or("");
                if !creds_allowed.iter().any(|f| f == file) {
                    return Err(format!(
                        "Bundle account \"{name}\" carries unexpected credential file \"{file}\" for provider \"{provider}\"."
                    ));
                }
            }
            seen_ids.push(a["id"].clone());
            seen_names.push(a["name"].clone());
        }
        let primary = self.primary_dir(&cap);
        let linkable = strs(&cap["linkableFolders"]);
        let mut warnings = Vec::new();
        let mut first = None;
        for e in &entries {
            let mut account = e["account"].clone();
            let tag = slug(account["name"].as_str().unwrap_or(""))
                .unwrap_or_else(|| account["id"].as_str().unwrap_or("").to_string());
            let config_dir = PathBuf::from(format!("{}-{tag}", primary.display()));
            let link: Vec<String> = strs(&account["linkedFolders"])
                .into_iter()
                .filter(|f| linkable.contains(f))
                .collect();
            let (linked, w) = self.provision(&cap, &primary, &config_dir, &link);
            warnings.extend(w);
            for c in e["credentials"].as_array().into_iter().flatten() {
                let path = inside(
                    &config_dir.to_string_lossy(),
                    c["file"].as_str().unwrap_or(""),
                )?;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(c["contentsBase64"].as_str().unwrap_or(""))
                    .map_err(|e| e.to_string())?;
                write_private(&path, &bytes).map_err(|e| e.to_string())?;
            }
            account["configDir"] = json!(config_dir);
            account["linkedFolders"] = json!(linked);
            first.get_or_insert_with(|| account["id"].clone());
            accounts.push(account);
        }
        entry["accounts"] = json!(accounts);
        if entry.get("activeAccountId").map_or(true, Value::is_null) {
            entry["activeAccountId"] = first.unwrap_or(Value::Null);
        }
        config.insert(provider.into(), entry);
        self.write(config)?;
        Ok(warnings)
    }

    /// `resolveProviderAccountConfigDir` with the wire's three states: `None` (absent) is
    /// the active account, `Some(None)` the primary directory, `Some(Some(id))` that account.
    fn usage_config_dir(&self, provider: &str, account: Option<Option<&str>>) -> Option<PathBuf> {
        let cap = self.capability(provider).filter(|c| c["enabled"] == true)?;
        let id = match account {
            None => self
                .active_ids()
                .get(provider)
                .and_then(Value::as_str)
                .map(str::to_owned),
            Some(a) => a.map(str::to_owned),
        };
        match id {
            None => Some(self.primary_dir(&cap)),
            Some(id) => self.resolve_config_dir(provider, &id),
        }
    }

    /// `resolveProviderAccountConfigDir(store, provider, accountId)`.
    fn resolve_config_dir(&self, provider: &str, id: &str) -> Option<PathBuf> {
        let cap = self.capability(provider).filter(|c| c["enabled"] == true)?;
        let of = |dir: &str| {
            if home_mode(&cap) {
                Path::new(dir).join(cap["primaryDirName"].as_str().unwrap_or(""))
            } else {
                PathBuf::from(dir)
            }
        };
        if parse_default_id(id) == Some(provider) {
            return Some(self.primary_dir(&cap));
        }
        match self.find_account(id).filter(|a| a["provider"] == provider) {
            Some(a) => Some(of(a["configDir"].as_str().unwrap_or(""))),
            None => {
                let active = self
                    .active_ids()
                    .get(provider)
                    .and_then(Value::as_str)
                    .and_then(|a| self.find_account(a))
                    .filter(|a| a["provider"] == provider);
                Some(match active {
                    Some(a) => of(a["configDir"].as_str().unwrap_or("")),
                    None => self.primary_dir(&cap),
                })
            }
        }
    }
}

fn accounts_of(entry: &Value) -> Vec<Value> {
    entry
        .get("accounts")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn authenticated(account: &Value, cap: Option<&Value>) -> bool {
    let fallback;
    let cap = match cap {
        Some(c) => c,
        None => {
            let p = account["provider"].as_str().unwrap_or("");
            match capabilities().into_iter().find(|c| c["provider"] == p) {
                Some(c) => {
                    fallback = c;
                    &fallback
                }
                None => return false,
            }
        }
    };
    let dir = credential_root(account["configDir"].as_str().unwrap_or(""), cap);
    strs(&cap["credentialFiles"])
        .iter()
        .any(|f| dir.join(f).exists())
}

/// `authKind`, left out when it cannot be told.
fn add_auth_kind(state: &mut Value, cap: Option<&Value>) {
    let Some(cap) = cap else { return };
    let root = credential_root(state["configDir"].as_str().unwrap_or(""), cap);
    let provider = state["provider"].as_str().unwrap_or("");
    if let Some(kind) = crate::guests::accounts::auth_kind(provider, &root) {
        state["authKind"] = json!(kind.as_str());
    }
}

/// An account's credential files.
pub struct FoundAccount {
    pub provider: String,
    /// What `files` are relative to.
    pub root: PathBuf,
    pub files: Vec<String>,
    /// What they are relative to under a home of their own.
    pub inside: PathBuf,
}

/// Finds a stored or default sign-in account by its id.
pub fn find_account(home: &Path, user_home: &Path, id: &str) -> Option<FoundAccount> {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    let stored = store
        .list_with(None, true)
        .into_iter()
        .find(|a| a["id"] == id);
    let account = match stored {
        Some(account) => account,
        None => store.default_record(
            &store.capability(parse_default_id(id)?)?,
            DEFAULT_NAME,
            iso(0),
        ),
    };
    let provider = account["provider"].as_str()?.to_string();
    let cap = store.capability(&provider)?;
    let inside = if home_mode(&cap) {
        PathBuf::new()
    } else {
        PathBuf::from(cap["primaryDirName"].as_str()?)
    };
    Some(FoundAccount {
        provider,
        root: credential_root(account["configDir"].as_str()?, &cap),
        files: strs(&cap["credentialFiles"]),
        inside,
    })
}

/// Approximates `String#localeCompare` for account names: case-insensitive first.
fn locale_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

fn iso(ms: i64) -> String {
    crate::files::iso_from_ms(ms)
}

/// `resolveInsideConfigDir`.
fn inside(config_dir: &str, file: &str) -> Res<PathBuf> {
    let root = normalize(&std::env::current_dir().unwrap_or_default().join(config_dir));
    let abs = normalize(&root.join(file));
    if abs != root && !abs.starts_with(&root) {
        return Err(format!(
            "Credential file \"{file}\" resolves outside the account config directory."
        ));
    }
    Ok(abs)
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(bytes)
}

/// `linkEntry` in the provisioner.
fn link_entry(
    source_root: &Path,
    target_root: &Path,
    entry: &str,
    warnings: &mut Vec<String>,
) -> bool {
    let source = source_root.join(entry);
    let target = target_root.join(entry);
    if std::fs::symlink_metadata(&target).is_ok() {
        return true;
    }
    if !source.exists() {
        warnings.push(format!(
            "Skipped \"{entry}\": {} does not exist.",
            source.display()
        ));
        return false;
    }
    let linked = target
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| symlink(&source, &target));
    match linked {
        Ok(()) => true,
        Err(e) => {
            warnings.push(format!(
                "Could not link \"{entry}\" ({} -> {}): {e}. On Windows, symlink creation needs Developer Mode or an elevated shell.",
                source.display(),
                target.display()
            ));
            false
        }
    }
}

#[cfg(unix)]
fn symlink(source: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, target)
}

#[cfg(windows)]
fn symlink(source: &Path, target: &Path) -> std::io::Result<()> {
    if source.is_dir() {
        std::os::windows::fs::symlink_dir(source, target)
    } else {
        std::os::windows::fs::symlink_file(source, target)
    }
}

/// `normalizePreferences`.
fn normalize_preferences(p: &Value) -> Option<Value> {
    if !p.is_object() {
        return None;
    }
    let mut next = Map::new();
    for key in [
        "color",
        "systemPrompt",
        "defaultModelId",
        "defaultThinkingOptionId",
    ] {
        if let Some(v) = p[key].as_str().map(str::trim).filter(|v| !v.is_empty()) {
            next.insert(key.into(), json!(v));
        }
    }
    let args: Vec<&str> = p["launchArgs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .collect();
    if !args.is_empty() {
        next.insert("launchArgs".into(), json!(args));
    }
    if p["hidden"] == true {
        next.insert("hidden".into(), json!(true));
    }
    (!next.is_empty()).then_some(Value::Object(next))
}

// ---- provider.claude_plugins.list ----

fn read_json_object(path: &Path) -> Option<Map<String, Value>> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v.as_object().cloned())
}

fn non_empty(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

/// `parsePluginVersion`: (major, minor, patch, prerelease).
fn parse_plugin_version(v: &str) -> Option<(u64, u64, u64, Option<String>)> {
    let core = v.split('+').next()?;
    let (nums, pre) = match core.split_once('-') {
        Some((n, p)) if !p.is_empty() => (n, Some(p.to_string())),
        Some(_) => return None,
        None => (core, None),
    };
    let parts: Vec<u64> = nums
        .split('.')
        .map(|p| {
            (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                .then(|| p.parse().ok())
                .flatten()
        })
        .collect::<Option<_>>()?;
    (parts.len() == 3).then(|| (parts[0], parts[1], parts[2], pre))
}

/// `comparePluginVersions`.
fn compare_plugin_versions(a: &str, b: &str) -> std::cmp::Ordering {
    match (parse_plugin_version(a), parse_plugin_version(b)) {
        (Some(pa), Some(pb)) => {
            (pa.0, pa.1, pa.2)
                .cmp(&(pb.0, pb.1, pb.2))
                .then_with(|| match (&pa.3, &pb.3) {
                    (x, y) if x == y => std::cmp::Ordering::Equal,
                    (None, _) => std::cmp::Ordering::Greater,
                    (_, None) => std::cmp::Ordering::Less,
                    (Some(x), Some(y)) => x.cmp(y),
                })
        }
        _ => locale_cmp(a, b),
    }
}

fn read_claude_plugin_status(config_dir: &Path, disable: bool) -> (Vec<Value>, Vec<Value>) {
    let plugins_dir = config_dir.join("plugins");
    let mut markets: Vec<(String, bool, Option<String>, Option<String>)> = Vec::new();
    for (name, raw) in
        read_json_object(&plugins_dir.join("known_marketplaces.json")).unwrap_or_default()
    {
        let auto = if disable {
            false
        } else {
            raw["autoUpdate"].as_bool().unwrap_or(matches!(
                name.as_str(),
                "claude-plugins-official" | "anthropic-agent-skills"
            ))
        };
        markets.push((
            name,
            auto,
            non_empty(&raw["lastUpdated"]),
            non_empty(&raw["installLocation"]),
        ));
    }
    let installed =
        read_json_object(&plugins_dir.join("installed_plugins.json")).unwrap_or_default();
    let by_id = installed
        .get("plugins")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut manifests: std::collections::HashMap<String, Vec<Value>> = Default::default();
    let mut plugins = Vec::new();
    for (id, raw) in by_id {
        let (name, marketplace) = match id.rfind('@') {
            Some(at) if at > 0 => (id[..at].to_string(), id[at + 1..].to_string()),
            _ => (id.clone(), String::new()),
        };
        let market = markets.iter().find(|m| m.0 == marketplace);
        let entry = market.and_then(|m| {
            let location = m.3.as_ref()?;
            let list = manifests.entry(m.0.clone()).or_insert_with(|| {
                read_json_object(&Path::new(location).join(".claude-plugin/marketplace.json"))
                    .and_then(|o| o.get("plugins").and_then(Value::as_array).cloned())
                    .unwrap_or_default()
            });
            let e = list.iter().find(|p| p["name"] == name.as_str())?.clone();
            let mut version = non_empty(&e["version"]);
            let mut description = non_empty(&e["description"]);
            if let Some(src) = non_empty(&e["source"]).filter(|s| s.starts_with("./")) {
                if version.is_none() || description.is_none() {
                    let base = normalize(Path::new(location));
                    let root = normalize(&base.join(&src));
                    if root.starts_with(&base) && root != base {
                        let own = read_json_object(&root.join(".claude-plugin/plugin.json"))
                            .unwrap_or_default();
                        version = version.or_else(|| own.get("version").and_then(non_empty));
                        description =
                            description.or_else(|| own.get("description").and_then(non_empty));
                    }
                }
            }
            Some((version, description))
        });
        for install in raw.as_array().into_iter().flatten() {
            let installed_version = non_empty(&install["version"]);
            let latest = entry.as_ref().and_then(|e| e.0.clone());
            let due = match (&installed_version, &latest) {
                (Some(i), Some(l)) if i != l => compare_plugin_versions(l, i).is_gt(),
                _ => false,
            };
            plugins.push(json!({
                "id": id, "name": name, "marketplace": marketplace,
                "scope": non_empty(&install["scope"]).unwrap_or_else(|| "user".into()),
                "projectPath": non_empty(&install["projectPath"]),
                "description": entry.as_ref().and_then(|e| e.1.clone()),
                "installedVersion": installed_version, "latestVersion": latest,
                "updateDue": due, "autoUpdate": market.is_some_and(|m| m.1),
                "lastUpdated": non_empty(&install["lastUpdated"]),
            }));
        }
    }
    plugins.sort_by(|a, b| {
        (b["updateDue"] == true)
            .cmp(&(a["updateDue"] == true))
            .then_with(|| {
                locale_cmp(
                    a["id"].as_str().unwrap_or(""),
                    b["id"].as_str().unwrap_or(""),
                )
            })
    });
    markets.sort_by(|a, b| locale_cmp(&a.0, &b.0));
    let markets = markets
        .into_iter()
        .map(|(name, auto, last, _)| json!({ "name": name, "autoUpdate": auto, "lastUpdated": last }))
        .collect();
    (plugins, markets)
}

/// `listClaudePluginSources`.
fn claude_plugin_sources(store: &Store) -> Vec<Value> {
    let disable = std::env::var("DISABLE_AUTOUPDATER").is_ok_and(|v| !v.is_empty())
        && !std::env::var("FORCE_AUTOUPDATE_PLUGINS").is_ok_and(|v| !v.is_empty());
    let primary = store
        .capability("claude")
        .map(|c| store.primary_dir(&c))
        .unwrap_or_else(|| store.user.join(".claude"));
    let accounts = store.list(Some("claude"));
    let mut dirs: Vec<(PathBuf, Option<String>, Option<String>)> = Vec::new();
    if accounts.is_empty() {
        dirs.push((primary.clone(), None, None));
    }
    for a in &accounts {
        let id = a["id"].as_str().unwrap_or("");
        dirs.push((
            store
                .resolve_config_dir("claude", id)
                .unwrap_or_else(|| primary.clone()),
            Some(id.to_string()),
            a["name"].as_str().map(str::to_owned),
        ));
    }
    let mut groups: Vec<(PathBuf, Value)> = Vec::new();
    for (dir, id, name) in dirs {
        let plugins_dir = dir.join("plugins");
        let key = crate::realpath::canonicalize(&plugins_dir).unwrap_or(plugins_dir);
        let index = match groups.iter().position(|g| g.0 == key) {
            Some(i) => i,
            None => {
                let (plugins, marketplaces) = read_claude_plugin_status(&dir, disable);
                groups.push((
                    key,
                    json!({
                        "configDir": dir, "accountIds": [], "accountNames": [],
                        "plugins": plugins, "marketplaces": marketplaces,
                    }),
                ));
                groups.len() - 1
            }
        };
        let group = &mut groups[index].1;
        if let Some(id) = id {
            group["accountIds"].as_array_mut().unwrap().push(json!(id));
        }
        if let Some(name) = name {
            group["accountNames"]
                .as_array_mut()
                .unwrap()
                .push(json!(name));
        }
    }
    groups.into_iter().map(|g| g.1).collect()
}

/// The Claude config folders, one per account (`default` when there are none), as
/// (account id, display name, config dir). Shared by `provider.mcp.*` and `project.marketplace.*`.
pub fn claude_account_dirs(home: &Path, user_home: &Path) -> Vec<(String, String, PathBuf)> {
    let store = Store {
        home: home.to_path_buf(),
        user: user_home.to_path_buf(),
    };
    let primary = store
        .capability("claude")
        .map(|c| store.primary_dir(&c))
        .unwrap_or_else(|| user_home.join(".claude"));
    let accounts = store.list(Some("claude"));
    if accounts.is_empty() {
        return vec![("default:claude".into(), "default".into(), primary)];
    }
    accounts
        .iter()
        .map(|a| {
            let id = a["id"].as_str().unwrap_or("").to_string();
            let dir = store
                .resolve_config_dir("claude", &id)
                .unwrap_or_else(|| primary.clone());
            let name = a["name"].as_str().unwrap_or(&id).to_string();
            (id, name, dir)
        })
        .collect()
}

// ---- provider.update.* ----

pub use updates::{native_bin_dirs, spawn_auto_update};

mod updates {
    use super::*;

    const CACHE_TTL: Duration = Duration::from_secs(30 * 60);
    const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
    const INSTALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
    const REGISTRY_TIMEOUT: Duration = Duration::from_secs(15);

    static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);

    /// Where binaries and the registry are looked up (overridden in tests).
    pub struct Env {
        pub path: Option<std::ffi::OsString>,
        pub user_home: PathBuf,
        pub registry: String,
        pub cache: bool,
        pub home: PathBuf,
    }

    impl Env {
        pub fn host(home: &Path, user_home: &Path) -> Self {
            Env {
                path: std::env::var_os("PATH"),
                user_home: user_home.to_path_buf(),
                registry: "https://registry.npmjs.org".into(),
                cache: true,
                home: home.to_path_buf(),
            }
        }
    }

    struct Descriptor {
        provider: &'static str,
        binary: &'static str,
        kind: &'static str,
        npm: Option<&'static str>,
        self_update: &'static [&'static str],
        manual: Option<&'static str>,
        native_unix: Option<&'static str>,
        native_windows: Option<&'static str>,
        bin_dirs: &'static [&'static str],
    }

    /// `PROVIDER_UPDATE_DESCRIPTORS` from `@frogg/protocol/provider-updates`.
    const DESCRIPTORS: &[Descriptor] = &[
        Descriptor { provider: "claude", binary: "claude", kind: "npm", npm: Some("@anthropic-ai/claude-code"), self_update: &["update"], manual: Some("https://docs.claude.com/en/docs/claude-code/setup"), native_unix: Some("curl -fsSL https://claude.ai/install.sh | bash"), native_windows: Some("irm https://claude.ai/install.ps1 | iex"), bin_dirs: &[".local/bin"] },
        Descriptor { provider: "codex", binary: "codex", kind: "npm", npm: Some("@openai/codex"), self_update: &["update"], manual: Some("https://github.com/openai/codex"), native_unix: None, native_windows: None, bin_dirs: &[] },
        Descriptor { provider: "copilot", binary: "copilot", kind: "npm", npm: Some("@github/copilot"), self_update: &[], manual: Some("https://github.com/github/copilot-cli"), native_unix: Some("curl -fsSL https://gh.io/copilot-install | bash"), native_windows: None, bin_dirs: &[".local/bin"] },
        Descriptor { provider: "opencode", binary: "opencode", kind: "npm", npm: Some("opencode-ai"), self_update: &["upgrade"], manual: Some("https://opencode.ai/docs"), native_unix: Some("curl -fsSL https://opencode.ai/install | bash"), native_windows: None, bin_dirs: &[".opencode/bin", ".local/bin"] },
        Descriptor { provider: "cursor", binary: "cursor-agent", kind: "native", npm: None, self_update: &["update"], manual: Some("https://cursor.com/docs/cli/overview"), native_unix: Some("curl -fsSL https://cursor.com/install | bash"), native_windows: None, bin_dirs: &[".local/bin"] },
        Descriptor { provider: "gemini", binary: "gemini", kind: "npm", npm: Some("@google/gemini-cli"), self_update: &[], manual: Some("https://github.com/google-gemini/gemini-cli"), native_unix: None, native_windows: None, bin_dirs: &[] },
        Descriptor { provider: "antigravity", binary: "agy", kind: "native", npm: None, self_update: &["update"], manual: Some("https://antigravity.google/docs/cli"), native_unix: Some("curl -fsSL https://antigravity.google/cli/install.sh | bash"), native_windows: None, bin_dirs: &[".local/bin"] },
        Descriptor { provider: "hermes", binary: "hermes", kind: "native", npm: None, self_update: &[], manual: Some("https://hermesagent.com/docs/getting-started/installation"), native_unix: Some("curl -fsSL https://hermesagent.com/install.sh | bash -s -- --non-interactive --skip-browser"), native_windows: Some("& ([scriptblock]::Create((irm https://hermesagent.com/install.ps1))) -NonInteractive -SkipBrowser"), bin_dirs: if cfg!(windows) { &["AppData/Local/hermes/bin"] } else { &[".local/bin"] } },
        Descriptor { provider: "pi", binary: "pi", kind: "unmanaged", npm: None, self_update: &[], manual: None, native_unix: None, native_windows: None, bin_dirs: &[] },
        Descriptor { provider: "omp", binary: "omp", kind: "unmanaged", npm: None, self_update: &[], manual: None, native_unix: None, native_windows: None, bin_dirs: &[] },
    ];

    /// Where the native installers put their binaries, below the user's home.
    pub fn native_bin_dirs() -> impl Iterator<Item = &'static str> {
        DESCRIPTORS.iter().flat_map(|d| d.bin_dirs.iter().copied())
    }

    fn native_script(d: &Descriptor) -> Option<&'static str> {
        if cfg!(windows) {
            d.native_windows
        } else {
            d.native_unix
        }
    }

    fn updatable(d: &Descriptor) -> bool {
        match d.kind {
            "native" => d.native_unix.is_some() || d.native_windows.is_some(),
            "npm" => d.npm.is_some(),
            _ => false,
        }
    }

    fn install_command(d: &Descriptor) -> Option<String> {
        let script = native_script(d).map(str::to_owned);
        if d.kind == "native" {
            return script;
        }
        d.npm
            .map(|p| format!("npm install -g {p}@latest"))
            .or(script)
    }

    /// `findExecutable` over PATH plus the descriptors' native bin dirs.
    fn resolve(env: &Env, d: &Descriptor) -> Option<PathBuf> {
        let mut dirs: Vec<PathBuf> = env
            .path
            .as_ref()
            .map(|p| std::env::split_paths(p).collect())
            .unwrap_or_default();
        for desc in DESCRIPTORS {
            for rel in desc.bin_dirs {
                let dir = env.user_home.join(rel);
                if !dirs.contains(&dir) && dir.exists() {
                    dirs.push(dir);
                }
            }
        }
        if cfg!(windows) {
            return crate::command::find_in(d.binary, &dirs);
        }
        dirs.iter()
            .map(|dir| dir.join(d.binary))
            .find(|p| executable(p))
    }

    fn executable(p: &Path) -> bool {
        let Ok(meta) = std::fs::metadata(p) else {
            return false;
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.is_file() && meta.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        meta.is_file()
    }

    /// `extractVersion`: the first `\b\d+.\d+.\d+([-+][0-9A-Za-z.-]+)?`.
    pub fn extract_version(text: &str) -> Option<String> {
        let b = text.as_bytes();
        let digits = |mut i: usize| {
            let s = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            (i > s).then_some(i)
        };
        for start in 0..b.len() {
            if !b[start].is_ascii_digit() || (start > 0 && b[start - 1].is_ascii_alphanumeric()) {
                continue;
            }
            let Some(mut i) = digits(start) else { continue };
            let mut ok = true;
            for _ in 0..2 {
                if i < b.len() && b[i] == b'.' {
                    match digits(i + 1) {
                        Some(j) => i = j,
                        None => ok = false,
                    }
                } else {
                    ok = false;
                }
                if !ok {
                    break;
                }
            }
            if !ok {
                continue;
            }
            let mut end = i;
            if i < b.len() && (b[i] == b'-' || b[i] == b'+') {
                let mut j = i + 1;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'.' || b[j] == b'-')
                {
                    j += 1;
                }
                // Backtrack to a word boundary, as the regex's trailing \b does.
                while j > i + 1 && !b[j - 1].is_ascii_alphanumeric() {
                    j -= 1;
                }
                if j > i + 1 {
                    end = j;
                }
            }
            if end < b.len() && b[end].is_ascii_alphanumeric() && end == i {
                continue;
            }
            return Some(text[start..end].to_string());
        }
        None
    }

    fn compare(left: &str, right: &str) -> std::cmp::Ordering {
        let parse = |v: &str| {
            let core: String = v
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            let nums: Vec<u64> = core
                .split('.')
                .take(3)
                .filter_map(|n| n.parse().ok())
                .collect();
            let pre = v[core.len()..].strip_prefix('-').map(str::to_owned);
            (nums.len() == 3).then_some((nums, pre))
        };
        let (Some((ln, lp)), Some((rn, rp))) = (parse(left), parse(right)) else {
            return std::cmp::Ordering::Equal;
        };
        ln.cmp(&rn).then_with(|| match (lp, rp) {
            (l, r) if l == r => std::cmp::Ordering::Equal,
            (None, _) => std::cmp::Ordering::Greater,
            (_, None) => std::cmp::Ordering::Less,
            (Some(l), Some(r)) => l.cmp(&r),
        })
    }

    fn newer(candidate: Option<&str>, current: Option<&str>) -> bool {
        match (candidate, current) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(c), Some(i)) => compare(c, i).is_gt(),
        }
    }

    /// `execCommand`: (stdout, stderr), or Node's `Command failed` message.
    async fn exec(
        command: &Path,
        args: &[&str],
        timeout: Duration,
    ) -> Result<(String, String), String> {
        let mut cmd = crate::command::tool(command);
        cmd.args(args)
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        let out = tokio::time::timeout(timeout, cmd.output())
            .await
            .map_err(|_| {
                format!(
                    "Command timed out: {} {}",
                    command.display(),
                    args.join(" ")
                )
            })?
            .map_err(|e| e.to_string())?;
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if !out.status.success() {
            return Err(format!(
                "Command failed: {} {}\n{stderr}",
                command.display(),
                args.join(" ")
            ));
        }
        Ok((stdout, stderr))
    }

    fn joined(out: (String, String)) -> String {
        [out.0, out.1]
            .iter()
            .filter(|p| !p.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string()
    }

    async fn probe(binary: &Path) -> (Option<String>, Option<String>) {
        match exec(binary, &["--version"], VERSION_TIMEOUT).await {
            Ok((o, e)) => match extract_version(&o).or_else(|| extract_version(&e)) {
                Some(v) => (Some(v), None),
                None => (None, Some("Version output not recognised".into())),
            },
            Err(e) => (None, Some(e)),
        }
    }

    async fn latest(env: &Env, package: &str) -> (Option<String>, Option<String>) {
        let url = format!(
            "{}/{}",
            env.registry,
            package.replace('@', "%40").replace('/', "%2F")
        );
        let headers = [("accept", "application/vnd.npm.install-v1+json".to_string())];
        match crate::workspaces::https::get(&url, &headers, REGISTRY_TIMEOUT).await {
            Err(e) => (None, Some(e)),
            Ok(r) if !r.ok() => (None, Some(format!("Registry responded {}", r.status))),
            Ok(r) => match serde_json::from_slice::<Value>(&r.body).ok().and_then(|v| {
                v.pointer("/dist-tags/latest")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            }) {
                Some(v) => (Some(v), None),
                None => (None, Some("No latest dist-tag".into())),
            },
        }
    }

    /// The first look waits until the daemon has settled (`INITIAL_DELAY_MS`).
    const FIRST_CHECK: Duration = Duration::from_secs(30);
    /// How often the settings are read; an interval is not shorter.
    const SETTINGS_TICK: Duration = Duration::from_secs(60);

    /// `ProviderAutoUpdater`: keeps the provider CLIs of this host current while
    /// `providerUpdates.autoUpdate` is on. Off, there is nothing to look for: clients ask for
    /// the versions they show.
    pub fn spawn_auto_update(home: PathBuf, user_home: PathBuf) {
        tokio::spawn(async move {
            tokio::time::sleep(FIRST_CHECK).await;
            let mut last: Option<Instant> = None;
            loop {
                let wanted = preferences(&home);
                if auto_update_due(&wanted, last.map(|at| at.elapsed())) {
                    last = Some(Instant::now());
                    auto_update(&Env::host(&home, &user_home), &wanted).await;
                }
                tokio::time::sleep(SETTINGS_TICK).await;
            }
        });
    }

    /// True when `preferences` ask for an update run, `since` the last one.
    pub fn auto_update_due(preferences: &Value, since: Option<Duration>) -> bool {
        let minutes = preferences["checkIntervalMinutes"].as_f64().unwrap_or(0.0);
        preferences["checkEnabled"] == true
            && preferences["autoUpdate"] == true
            && since.is_none_or(|since| since.as_secs_f64() >= minutes * 60.0)
    }

    /// Updates the installed CLIs that have a newer release, less the ignored ones. Returns
    /// the results.
    pub async fn auto_update(env: &Env, preferences: &Value) -> Vec<Value> {
        let ignored = |d: &&Descriptor| {
            preferences["ignoredProviders"]
                .as_array()
                .is_some_and(|list| list.iter().any(|p| p == d.provider))
        };
        // The registry is only asked about what is on this host.
        let wanted = DESCRIPTORS
            .iter()
            .filter(|d| d.kind == "npm" && !ignored(d) && resolve(env, d).is_some());
        let entries = futures_util::future::join_all(wanted.map(|d| check_one(env, d))).await;
        let mut results = Vec::new();
        for entry in entries {
            if entry["status"] != "update-available" {
                if !entry["error"].is_null() {
                    tracing::warn!(provider = %entry["provider"], error = %entry["error"],
                        "provider update check failed");
                }
                continue;
            }
            let result = install(env, entry["provider"].as_str().unwrap_or("")).await;
            if result["error"].is_null() {
                tracing::info!(provider = %result["provider"], from = %result["previousVersion"],
                    to = %result["installedVersion"], updated = %result["updated"],
                    "auto-updated provider");
            } else {
                tracing::warn!(provider = %result["provider"], error = %result["error"],
                    "provider auto-update failed");
            }
            results.push(result);
        }
        results
    }

    async fn check_one(env: &Env, d: &Descriptor) -> Value {
        let binary = resolve(env, d);
        let (installed, installed_err) = match &binary {
            Some(b) => probe(b).await,
            None => (None, None),
        };
        let mut entry = json!({
            "provider": d.provider, "installedVersion": installed, "packageName": d.npm,
            "updatable": updatable(d), "binaryPath": binary, "manualInstallUrl": d.manual,
            "installCommand": install_command(d), "latestVersion": null,
        });
        if d.kind == "native" || !updatable(d) {
            entry["status"] = json!(if binary.is_some() {
                "unmanaged"
            } else {
                "not-installed"
            });
            entry["error"] = json!(installed_err);
            return entry;
        }
        let (latest, latest_err) = latest(env, d.npm.unwrap_or("")).await;
        entry["latestVersion"] = json!(latest);
        if binary.is_none() {
            entry["status"] = json!("not-installed");
            entry["error"] = json!(latest_err);
            return entry;
        }
        entry["status"] = json!(if installed.is_none() {
            "unknown"
        } else if newer(latest.as_deref(), installed.as_deref()) {
            "update-available"
        } else {
            "up-to-date"
        });
        entry["error"] = json!(installed_err.or(latest_err));
        entry
    }

    /// `ProviderUpdateService.check`.
    pub async fn check(env: &Env, force: bool) -> Value {
        if env.cache && !force {
            if let Some((at, snap)) = CACHE.lock().unwrap().as_ref() {
                if at.elapsed() < CACHE_TTL {
                    return snap.clone();
                }
            }
        }
        let entries =
            futures_util::future::join_all(DESCRIPTORS.iter().map(|d| check_one(env, d))).await;
        let snap = json!({ "checkedAt": crate::now_iso8601(), "entries": entries });
        if env.cache {
            *CACHE.lock().unwrap() = Some((Instant::now(), snap.clone()));
        }
        snap
    }

    /// `ProviderUpdatePreferencesStore.resolved`.
    pub fn preferences(home: &Path) -> Value {
        let config = Store {
            home: home.into(),
            user: PathBuf::new(),
        }
        .read_full();
        let p = &config["providerUpdates"];
        json!({
            "checkEnabled": p["checkEnabled"].as_bool()
                .unwrap_or(crate::branding::DEFAULT_PROVIDER_UPDATE_CHECKS),
            "autoUpdate": p["autoUpdate"].as_bool().unwrap_or(false),
            "checkIntervalMinutes": p.get("checkIntervalMinutes").filter(|v| v.is_number()).cloned().unwrap_or(json!(720)),
            "ignoredProviders": p.get("ignoredProviders").filter(|v| v.is_array()).cloned().unwrap_or(json!([])),
        })
    }

    pub fn write_preferences(home: &Path, message: &Value) -> Result<(), String> {
        let mut config = crate::daemon_config::config_for_write(home)?;
        if !config["providerUpdates"].is_object() {
            config["providerUpdates"] = json!({});
        }
        for key in [
            "checkEnabled",
            "autoUpdate",
            "checkIntervalMinutes",
            "ignoredProviders",
        ] {
            if let Some(v) = message.get(key).filter(|v| !v.is_null()) {
                config["providerUpdates"][key] = v.clone();
            }
        }
        crate::daemon_config::save_config(home, &config)
    }

    pub async fn snapshot_response(
        kind: &str,
        request_id: &Value,
        env: &Env,
        force: bool,
    ) -> Value {
        let preferences = preferences(&env.home);
        let snap = check(env, force).await;
        json!({ "type": kind, "payload": {
            "requestId": request_id, "checkedAt": snap["checkedAt"], "entries": snap["entries"],
            "preferences": preferences, "error": null,
        }})
    }

    fn result(
        provider: &str,
        updated: bool,
        previous: Option<String>,
        installed: Option<String>,
        error: Option<String>,
        output: String,
    ) -> Value {
        json!({
            "provider": provider, "updated": updated, "previousVersion": previous,
            "installedVersion": installed, "error": error, "output": output,
        })
    }

    async fn run_script(script: &str) -> Result<String, String> {
        let (cmd, args): (&str, Vec<&str>) = if cfg!(windows) {
            (
                "powershell.exe",
                vec![
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-Command",
                    script,
                ],
            )
        } else {
            ("/bin/sh", vec!["-c", script])
        };
        exec(Path::new(cmd), &args, INSTALL_TIMEOUT)
            .await
            .map(joined)
    }

    /// `ProviderUpdateService.update`: runs the same npm / self-update / native
    /// installer commands the Node service does.
    pub async fn install(env: &Env, provider: &str) -> Value {
        // One at a time: the user can ask for one while the background run is at it.
        static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _installing = INSTALLING.lock().await;
        let Some(d) = DESCRIPTORS.iter().find(|d| d.provider == provider) else {
            return result(
                provider,
                false,
                None,
                None,
                Some(format!("Unknown provider: {provider}")),
                String::new(),
            );
        };
        if !updatable(d) {
            let name = crate::branding::NAME;
            let msg = match d.manual {
                Some(url) => format!("{provider} is not installed through a channel {name} manages. Update it manually: {url}"),
                None => format!("{provider} is not installed through a channel {name} manages."),
            };
            return result(provider, false, None, None, Some(msg), String::new());
        }
        let binary = resolve(env, d);
        let previous = match &binary {
            Some(b) => probe(b).await.0,
            None => None,
        };
        let outcome = if d.kind == "native" {
            let Some(script) = native_script(d) else {
                return result(
                    provider,
                    false,
                    previous.clone(),
                    previous,
                    Some(format!("{provider} has no installer for this host's OS.")),
                    String::new(),
                );
            };
            run_script(script).await
        } else {
            let npm_managed = binary.as_ref().is_some_and(|b| {
                crate::realpath::canonicalize(b)
                    .unwrap_or_else(|_| b.clone())
                    .components()
                    .any(|c| c.as_os_str() == "node_modules")
            });
            let can_self = binary.is_some() && !d.self_update.is_empty();
            let self_update = || async {
                exec(binary.as_ref().unwrap(), d.self_update, INSTALL_TIMEOUT)
                    .await
                    .map(joined)
            };
            let first = if can_self && !npm_managed {
                self_update().await
            } else {
                let target = format!("{}@latest", d.npm.unwrap_or(""));
                exec(
                    Path::new("npm"),
                    &["install", "--global", &target],
                    INSTALL_TIMEOUT,
                )
                .await
                .map(joined)
            };
            match first {
                Ok(o) => Ok(o),
                Err(e) if can_self => self_update()
                    .await
                    .map_err(|f| if f.is_empty() { e } else { f }),
                Err(e) => match native_script(d).filter(|_| binary.is_none()) {
                    Some(script) => run_script(script).await,
                    None => Err(e),
                },
            }
        };
        let output = match outcome {
            Ok(o) => o,
            Err(e) => {
                return result(
                    provider,
                    false,
                    previous.clone(),
                    previous,
                    Some(e),
                    String::new(),
                )
            }
        };
        *CACHE.lock().unwrap() = None;
        let updated_path = resolve(env, d);
        let installed = match &updated_path {
            Some(b) => probe(b).await.0,
            None => None,
        };
        if d.kind == "native" {
            if updated_path.is_none() {
                return result(
                    provider,
                    false,
                    previous,
                    installed,
                    Some(format!(
                        "The installer finished but {provider} is still not on the host's PATH."
                    )),
                    output,
                );
            }
            let updated = installed != previous || binary.is_none();
            return result(provider, updated, previous, installed, None, output);
        }
        let updated = installed.is_some() && installed != previous;
        result(provider, updated, previous, installed, None, output)
    }
}

#[cfg(test)]
#[path = "provider_rpc_tests.rs"]
mod tests;

//! The accounts a sandbox can be given: API keys and local model servers from `config.json`
//! (`agents.providers.<id>.env`), used through the gateway, and the owner's own sign-ins, whose
//! credential files are copied in. How each one signs in is `authKind`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

use super::models::Api;
use crate::agents::provider::ProviderSpec;

/// The `account` of a grant whose guest signs in inside the sandbox.
pub const GUEST_ACCOUNT: &str = "guest";
const KEY_PREFIX: &str = "key:";

/// A value that never shows in a log or an error.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[secret]")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthKind {
    ApiKey,
    Local,
    Subscription,
}

impl AuthKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ApiKey => "apiKey",
            Self::Local => "local",
            Self::Subscription => "subscription",
        }
    }
}

/// The CLIs a sandbox can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    Claude,
    Codex,
    Antigravity,
    Pi,
}

impl Cli {
    /// The CLI behind a provider, or why it cannot run in a sandbox.
    pub fn of(spec: &ProviderSpec) -> Result<Self, String> {
        let program = spec
            .command
            .as_ref()
            .and_then(|c| c.first())
            .and_then(|c| Path::new(c).file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        Ok(match spec.extends.as_str() {
            "claude" => Self::Claude,
            "codex" => Self::Codex,
            // Version 1.19.6 hangs on every request once it has a plugin, and Frogg gives each
            // OpenCode server one (`agents/opencode/agent_env.rs`). The rest is ready for it.
            "opencode" => {
                return Err(
                    "OpenCode cannot run in a sandbox yet: its current version stops answering."
                        .into(),
                )
            }
            "pi" => Self::Pi,
            "acp" if program == "agy" => Self::Antigravity,
            _ => {
                return Err(format!(
                    "\"{}\" cannot run in a sandbox. Claude, Codex, Antigravity and Pi can.",
                    spec.id
                ))
            }
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Antigravity => "antigravity",
            Self::Pi => "pi",
        }
    }

    fn speaks(self, api: Api) -> bool {
        match self {
            Self::Claude => api == Api::Anthropic,
            Self::Codex => api == Api::Responses,
            Self::Antigravity => api == Api::Gemini,
            Self::Pi => true,
        }
    }

    /// Where a sign-in and the requests made with it go. Opened only for a sandbox that has a
    /// sign-in of this provider. The browser part of a sign-in runs on the person's own device.
    pub fn sign_in_hosts(self) -> &'static [&'static str] {
        match self {
            Self::Claude => &[
                "api.anthropic.com",
                "claude.ai",
                "claude.com",
                "platform.claude.com",
            ],
            Self::Codex => &["api.openai.com", "auth.openai.com", "chatgpt.com"],
            Self::Antigravity => &[
                "accounts.google.com",
                "antigravity.google",
                "cloudcode-pa.googleapis.com",
                "daily-cloudcode-pa.googleapis.com",
                "oauth2.googleapis.com",
                "www.googleapis.com",
            ],
            // Only with API keys, through the gateway.
            Self::Pi => &[],
        }
    }
}

/// Where the gateway sends a grant's requests.
#[derive(Debug, Clone, PartialEq)]
pub struct Upstream {
    pub api: Api,
    /// No trailing slash and no version.
    pub base: String,
    pub key: Option<Secret>,
    /// Send the key as `Authorization: Bearer` where the API's own header differs.
    pub bearer: bool,
    pub kind: AuthKind,
    /// The owner says its answers cost nothing.
    pub no_cost: bool,
}

impl Upstream {
    pub fn official(&self) -> bool {
        self.base == self.api.official_base()
    }
}

/// A file to copy into the sandbox's home.
#[derive(Debug, Clone, PartialEq)]
pub struct CredentialFile {
    pub from: PathBuf,
    /// Relative to the home inside.
    pub to: PathBuf,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Gateway(Upstream),
    SignIn(Vec<CredentialFile>),
    Guest,
}

/// Finds the account a grant names and decides again how it signs in.
pub fn resolve(
    home: &Path,
    user_home: &Path,
    spec: &ProviderSpec,
    account: &str,
) -> Result<Source, String> {
    let cli = Cli::of(spec)?;
    if account == GUEST_ACCOUNT {
        return match cli {
            Cli::Claude | Cli::Codex | Cli::Antigravity => Ok(Source::Guest),
            // Its sign-in needs a terminal, and a sandbox's page has none.
            Cli::Pi => Err(format!(
                "Nobody can sign in to {} inside a sandbox. Use an API key.",
                cli.name()
            )),
        };
    }
    let upstream = if let Some(id) = account.strip_prefix(KEY_PREFIX) {
        let holder = crate::agents::providers::specs(home)
            .into_iter()
            .find(|s| s.id == id)
            .ok_or("This account is not on this host any more")?;
        from_env(&holder)?
    } else {
        let found = crate::agents::provider_rpc::find_account(home, user_home, account)
            .filter(|a| a.provider == cli.name())
            .ok_or_else(|| format!("This account is not one of {}'s", cli.name()))?;
        let refused =
            || "Frogg cannot tell how this account signs in, so it stays out of sandboxes";
        match auth_kind(&found.provider, &found.root).ok_or_else(refused)? {
            AuthKind::Subscription => {
                if !matches!(cli, Cli::Claude | Cli::Codex | Cli::Antigravity) {
                    return Err(format!(
                        "A {} sign-in cannot be copied into a sandbox. Use an API key.",
                        cli.name()
                    ));
                }
                let files: Vec<CredentialFile> = found
                    .files
                    .iter()
                    .map(|f| CredentialFile {
                        from: found.root.join(f),
                        to: found.inside.join(f),
                    })
                    .filter(|f| f.from.is_file())
                    .collect();
                if files.is_empty() {
                    return Err("This account is not signed in".into());
                }
                return Ok(Source::SignIn(files));
            }
            _ => stored_key(&found.provider, &found.root).ok_or_else(refused)?,
        }
    };
    if !cli.speaks(upstream.api) {
        return Err(format!(
            "{} cannot use this account: it speaks another API",
            cli.name()
        ));
    }
    Ok(Source::Gateway(upstream))
}

/// Tokens of a sign-in, whatever they are filed under. The gateway carries API keys only.
fn is_sign_in_token(key: &str) -> bool {
    [
        "sk-ant-oat",
        "sk-ant-ort",
        "sk-ant-sid",
        "sk-ant-admin",
        "ya29.",
        "eyJ",
        "gho_",
        "ghu_",
        "rt_",
    ]
    .iter()
    .any(|p| key.starts_with(p))
}

fn api_key(value: &str) -> Result<Secret, String> {
    let value = value.trim();
    if is_sign_in_token(value) {
        return Err(
            "This is a sign-in token, not an API key. The gateway only takes API keys.".into(),
        );
    }
    if value.is_empty() || value.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err("The API key of this account is not usable".into());
    }
    Ok(Secret::new(value))
}

/// The account in a provider's `env`: a key, a local server, or both.
pub fn from_env(spec: &ProviderSpec) -> Result<Upstream, String> {
    let env = |k: &str| {
        spec.env
            .get(k)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .map(str::to_string)
    };
    let no_cost = spec.params["noCost"] == true;
    let wanted = spec.params["api"].as_str().map(|v| {
        Api::parse(v).ok_or("params.api must be anthropic, responses, chat or gemini".to_string())
    });
    let wanted = wanted.transpose()?;
    let mut found = Vec::new();
    let anthropic = (env("ANTHROPIC_API_KEY"), env("ANTHROPIC_BASE_URL"));
    let token = env("ANTHROPIC_AUTH_TOKEN");
    if anthropic.0.is_some() || anthropic.1.is_some() || token.is_some() {
        found.push(build(
            Api::Anthropic,
            anthropic.0,
            token,
            anthropic.1,
            no_cost,
        ));
    }
    if env("OPENAI_API_KEY").is_some() || env("OPENAI_BASE_URL").is_some() {
        let base = env("OPENAI_BASE_URL");
        let chat = wanted == Some(Api::Chat)
            || (wanted.is_none() && base.is_some() && spec.extends != "codex");
        let api = if chat { Api::Chat } else { Api::Responses };
        found.push(build(api, env("OPENAI_API_KEY"), None, base, no_cost));
    }
    let google = env("GEMINI_API_KEY").or_else(|| env("GOOGLE_API_KEY"));
    let base = env("GOOGLE_GEMINI_BASE_URL");
    if google.is_some() || base.is_some() {
        found.push(build(Api::Gemini, google, None, base, no_cost));
    }
    if let Some(api) = wanted {
        found.retain(|u| !matches!(u, Ok(u) if u.api != api));
    }
    match found.len() {
        0 => Err("This provider has no API key or server address in its env settings".into()),
        1 => found.remove(0),
        _ => {
            Err("This provider has keys for more than one API. Set params.api to say which.".into())
        }
    }
}

fn build(
    api: Api,
    key: Option<String>,
    token: Option<String>,
    base: Option<String>,
    no_cost: bool,
) -> Result<Upstream, String> {
    let base = match base {
        Some(base) => base_url(api, &base)?,
        None => api.official_base().to_string(),
    };
    let official = base == api.official_base();
    let kind = if is_local(&base) {
        AuthKind::Local
    } else {
        AuthKind::ApiKey
    };
    let bearer = key.is_none() && token.is_some();
    let key = key.or(token).map(|k| api_key(&k)).transpose()?;
    if key.is_none() && kind != AuthKind::Local {
        return Err("This provider has a server address but no API key".into());
    }
    if official && api == Api::Anthropic {
        let key = key.as_ref().map(Secret::expose).unwrap_or("");
        if bearer || !key.starts_with("sk-ant-api") {
            return Err("This is not an Anthropic API key".into());
        }
    }
    if kind != AuthKind::Local && base.starts_with("http://") {
        return Err(
            "The server address must use https, so the key is not sent in the clear".into(),
        );
    }
    Ok(Upstream {
        api,
        base,
        key,
        bearer,
        kind,
        no_cost: no_cost && !official,
    })
}

/// The address without its version, checked. Errors never repeat it: it can hold a password.
fn base_url(api: Api, value: &str) -> Result<String, String> {
    let bad = || "The server address of this account is not usable".to_string();
    let uri: axum::http::Uri = value.trim().parse().map_err(|_| bad())?;
    let authority = uri.authority().ok_or_else(bad)?;
    if authority.as_str().contains('@') {
        return Err(
            "The server address of this account holds a password. Put it in the key.".into(),
        );
    }
    if !matches!(uri.scheme_str(), Some("http" | "https")) || uri.query().is_some() {
        return Err(bad());
    }
    let path = uri.path().trim_end_matches('/');
    let version = if api == Api::Gemini { "/v1beta" } else { "/v1" };
    let path = path.strip_suffix(version).unwrap_or(path);
    Ok(format!(
        "{}://{}{path}",
        uri.scheme_str().unwrap_or("https"),
        authority
    ))
}

/// A server on this machine or the owner's network.
fn is_local(base: &str) -> bool {
    let Ok(uri) = base.parse::<axum::http::Uri>() else {
        return false;
    };
    let host = uri.host().unwrap_or("");
    let host = host.trim_start_matches('[').trim_end_matches(']');
    crate::netclass::is_loopback_alias(host)
        || crate::netclass::is_loopback_ip(host)
        || crate::netclass::is_private_lan_ip(host)
        || host.ends_with(".local")
        || host == "host.docker.internal"
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

/// Whether a value is there, without keeping it.
#[derive(Default)]
struct Present(bool);

impl<'de> Deserialize<'de> for Present {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Option::<serde::de::IgnoredAny>::deserialize(d).map(|v| Self(v.is_some()))
    }
}

#[derive(Deserialize)]
struct ClaudeCredentials {
    #[serde(rename = "claudeAiOauth", default)]
    sign_in: Present,
}

#[derive(Deserialize, Default)]
struct ClaudeSettings {
    #[serde(default)]
    env: BTreeMap<String, Value>,
    #[serde(rename = "apiKeyHelper", default)]
    helper: Present,
}

#[derive(Deserialize)]
struct CodexAuth {
    #[serde(rename = "OPENAI_API_KEY", default)]
    key: Option<String>,
    #[serde(default)]
    tokens: Present,
}

/// How a stored account signs in. None when that cannot be told: not signed in, a key helper,
/// or a credential kept outside the files Frogg knows (the macOS keychain).
pub fn auth_kind(provider: &str, root: &Path) -> Option<AuthKind> {
    match provider {
        "claude" => {
            let file = root.join(".credentials.json");
            if file.exists() {
                match read_json::<ClaudeCredentials>(&file) {
                    Some(c) if c.sign_in.0 => return Some(AuthKind::Subscription),
                    // Only MCP sign-ins in it.
                    Some(_) => {}
                    None => return None,
                }
            }
            stored_key(provider, root).map(|u| u.kind)
        }
        "codex" => {
            let auth: CodexAuth = read_json(&root.join("auth.json"))?;
            if auth.tokens.0 {
                return Some(AuthKind::Subscription);
            }
            stored_key(provider, root).map(|u| u.kind)
        }
        "antigravity" => root
            .join(".gemini/antigravity-cli/antigravity-oauth-token-unified")
            .is_file()
            .then_some(AuthKind::Subscription),
        "gemini" => root
            .join(".gemini/oauth_creds.json")
            .is_file()
            .then_some(AuthKind::Subscription),
        _ => None,
    }
}

/// The API key an account directory is set up with.
fn stored_key(provider: &str, root: &Path) -> Option<Upstream> {
    match provider {
        "claude" => {
            let settings: ClaudeSettings =
                read_json(&root.join("settings.json")).unwrap_or_default();
            if settings.helper.0 {
                return None;
            }
            let env = |k: &str| settings.env.get(k)?.as_str().map(str::to_string);
            let key = env("ANTHROPIC_API_KEY");
            let token = env("ANTHROPIC_AUTH_TOKEN");
            if key.is_none() && token.is_none() {
                return None;
            }
            build(Api::Anthropic, key, token, env("ANTHROPIC_BASE_URL"), false).ok()
        }
        "codex" => {
            let auth: CodexAuth = read_json(&root.join("auth.json"))?;
            build(Api::Responses, auth.key, None, None, false).ok()
        }
        _ => None,
    }
}

/// The rows `provider.account.list` adds for `includeKeyAccounts`: keys and local servers of the
/// providers a sandbox can run. Never the key or the address.
pub fn key_rows(home: &Path) -> Vec<Value> {
    crate::agents::providers::specs(home)
        .iter()
        .filter(|spec| Cli::of(spec).is_ok())
        .filter_map(|spec| {
            let upstream = from_env(spec).ok()?;
            let label = spec.label.clone().unwrap_or_else(|| spec.id.clone());
            let what = match upstream.kind {
                AuthKind::Local => "local server",
                _ => "API key",
            };
            Some(json!({
                "id": format!("{KEY_PREFIX}{}", spec.id),
                "provider": spec.id,
                "name": format!("{label} {what}"),
                "configDir": "config.json",
                "linkedFolders": [],
                "createdAt": "1970-01-01T00:00:00.000Z",
                "authenticated": true,
                "isActive": false,
                "authKind": upstream.kind.as_str(),
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(extends: &str, env: &[(&str, &str)], params: Value) -> ProviderSpec {
        ProviderSpec {
            id: "p".into(),
            extends: extends.into(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            params,
            ..Default::default()
        }
    }

    #[test]
    fn keys_and_local_servers_are_told_apart() {
        let u = from_env(&spec(
            "claude",
            &[("ANTHROPIC_API_KEY", "sk-ant-api03-x")],
            json!({}),
        ))
        .unwrap();
        assert_eq!(
            (u.api, u.kind, u.official()),
            (Api::Anthropic, AuthKind::ApiKey, true)
        );
        let u = from_env(&spec(
            "opencode",
            &[("OPENAI_BASE_URL", "http://192.168.1.5:11434/v1/")],
            json!({ "noCost": true }),
        ))
        .unwrap();
        assert_eq!(
            (u.api, u.kind, u.no_cost),
            (Api::Chat, AuthKind::Local, true)
        );
        assert_eq!(u.base, "http://192.168.1.5:11434");
        let u = from_env(&spec(
            "codex",
            &[("OPENAI_API_KEY", "sk-x")],
            json!({ "noCost": true }),
        ))
        .unwrap();
        assert_eq!((u.api, u.no_cost), (Api::Responses, false));
        let both = [
            ("OPENAI_API_KEY", "sk-x"),
            ("ANTHROPIC_API_KEY", "sk-ant-api03-x"),
        ];
        assert!(from_env(&spec("pi", &both, json!({})))
            .unwrap_err()
            .contains("params.api"));
        let u = from_env(&spec("pi", &both, json!({ "api": "anthropic" }))).unwrap();
        assert_eq!(u.api, Api::Anthropic);
    }

    #[test]
    fn sign_in_tokens_never_become_gateway_keys() {
        for (k, v) in [
            ("ANTHROPIC_API_KEY", "sk-ant-oat01-secret"),
            ("ANTHROPIC_AUTH_TOKEN", "sk-ant-oat01-secret"),
            ("ANTHROPIC_AUTH_TOKEN", "secret-other"),
            ("OPENAI_API_KEY", "eyJsecret.jwt"),
            ("GEMINI_API_KEY", "ya29.secret"),
        ] {
            let error = from_env(&spec("pi", &[(k, v)], json!({}))).unwrap_err();
            assert!(!error.contains("secret"), "{error}");
        }
    }

    #[test]
    fn errors_and_debug_output_hold_no_secrets() {
        for base in [
            "https://me:hunter2@llm.example.com",
            "http://llm.example.com/hunter2",
            "hunter2",
        ] {
            let env = [("OPENAI_API_KEY", "sk-hunter2"), ("OPENAI_BASE_URL", base)];
            let error = from_env(&spec("codex", &env, json!({}))).unwrap_err();
            assert!(!error.contains("hunter2"), "{error}");
        }
        assert_eq!(format!("{:?}", Secret::new("hunter2")), "[secret]");
    }

    #[test]
    fn account_folders_say_how_they_sign_in() {
        let dir = std::env::temp_dir().join(format!("frogg-kind-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let put = |name: &str, v: Value| std::fs::write(dir.join(name), v.to_string()).unwrap();
        assert_eq!(auth_kind("claude", &dir), None);
        put(
            "settings.json",
            json!({ "env": { "ANTHROPIC_API_KEY": "sk-ant-api03-x" } }),
        );
        assert_eq!(auth_kind("claude", &dir), Some(AuthKind::ApiKey));
        put(".credentials.json", json!({ "mcpOAuth": {} }));
        assert_eq!(auth_kind("claude", &dir), Some(AuthKind::ApiKey));
        put(
            ".credentials.json",
            json!({ "claudeAiOauth": { "accessToken": "FAKE" } }),
        );
        assert_eq!(auth_kind("claude", &dir), Some(AuthKind::Subscription));
        put(
            "auth.json",
            json!({ "OPENAI_API_KEY": "sk-x", "tokens": null }),
        );
        assert_eq!(auth_kind("codex", &dir), Some(AuthKind::ApiKey));
        put(
            "auth.json",
            json!({ "OPENAI_API_KEY": null, "tokens": { "access_token": "FAKE" } }),
        );
        assert_eq!(auth_kind("codex", &dir), Some(AuthKind::Subscription));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

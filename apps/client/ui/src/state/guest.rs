//! Sandboxes (`docs/plans/guest-access.md`), both sides of them.
//!
//! - Owner: a sandbox is a daemon of its own in a container, with a copy of one project, made
//!   through `guests.*` on this host. The owner signs in to it from elsewhere, or gives someone
//!   the login. [`offered`] says whether to show any of that; it needs the brand's switch, the
//!   daemon's `guestAccess` feature and an owner's device.
//! - Signed in to one: a daemon that answers `server_info.guest` is a sandbox. The shell then
//!   shows only its chats (`shell::guest`), and the pickers only what is allowed. Presentation
//!   only: the daemon enforces the limits.

use std::collections::{HashMap, HashSet};

use leptos::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::config::{self, ns, Answer};
use super::{storage, Conn};

/// `guestAccess.enabled` in the brand's manifest (`build.rs`). Off unless it says `true`.
const BRAND_ALLOWS: bool = matches!(env!("FROGG_UI_GUEST_ACCESS").as_bytes(), b"enabled");

pub const FEATURE: &str = "guestAccess";

/// As the sign-in page of a daemon has it.
pub const PASSWORD_MIN: usize = 8;

/// Making or starting a guest clones the project and starts a container.
const SLOW_MS: u64 = 300_000;

/// The providers a sandbox can run (`provider.account.list` and `guests.create` know no others).
pub const PROVIDERS: [&str; 4] = ["claude", "codex", "antigravity", "pi"];

/// The ones whose sign-in works inside a sandbox, without a terminal.
pub const SIGNS_IN_THERE: [&str; 3] = ["claude", "codex", "antigravity"];

/// The `account` of a grant whose provider is signed in to inside the sandbox.
pub const SIGN_IN_THERE: &str = "guest";

// ---- owner side ----

/// Whether to show guest access on the active host (reactive on its link).
pub fn offered() -> bool {
    BRAND_ALLOWS
        && config::feature(FEATURE) == Some(true)
        && matches!(config::caller_role().as_deref(), None | Some("owner"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GuestState {
    Starting,
    Running,
    #[default]
    Stopped,
    Error,
}

impl GuestState {
    pub fn label(self) -> &'static str {
        match self {
            GuestState::Starting => "Starting",
            GuestState::Running => "Running",
            GuestState::Stopped => "Stopped",
            GuestState::Error => "Error",
        }
    }

    pub fn tint(self) -> &'static str {
        match self {
            GuestState::Starting => "amber",
            GuestState::Running => "mint",
            GuestState::Stopped => "muted",
            GuestState::Error => "coral",
        }
    }
}

/// What a guest may use of one provider.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Grant {
    pub provider: String,
    /// The owner's account that pays; a guest's own `server_info` leaves it out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub models: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_effort: Option<String>,
    /// How `server_info.guest` says a provider signs in there: `copied` from the host, `guest` by
    /// whoever is in the sandbox, or through the gateway when there is none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login: Option<String>,
    /// Reported, never sent. `false`: the provider's own CLI holds a sign-in there, so the limits
    /// are a default and the spending limit doesn't count it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforced: Option<bool>,
}

impl Grant {
    /// "Codex · 2 models · up to high"
    pub fn summary(&self) -> String {
        let mut out = format!(
            "{} · {} model{}",
            config::provider_label(&self.provider),
            self.models.len(),
            if self.models.len() == 1 { "" } else { "s" }
        );
        if let Some(e) = &self.max_effort {
            out.push_str(&format!(" · up to {e}"));
        }
        out
    }
}

/// The grants in a `grants` list, each with a provider.
fn grants_of(v: &Value) -> Vec<Grant> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| Grant::deserialize(g).ok())
        .filter(|g| !g.provider.is_empty())
        .collect()
}

/// A guest as `guests.list` reports it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Guest {
    pub id: String,
    pub username: String,
    pub project_name: String,
    pub grants: Vec<Grant>,
    pub spend_limit_usd: Option<f64>,
    pub spent_usd: Option<f64>,
    pub state: GuestState,
    pub error: Option<String>,
    /// It failed, and the host starts it again by itself.
    pub retrying: bool,
    pub url: Option<String>,
    /// Reached over the internet, not only on the host itself.
    pub public: bool,
    /// Its address on the owner's domain, which stays the same.
    pub address: Option<String>,
}

impl Guest {
    /// Spent so far against the limit: "$3.20 of $10.00".
    pub fn spend(&self) -> String {
        let spent = money(self.spent_usd.unwrap_or(0.0));
        match self.spend_limit_usd {
            Some(l) => format!("{spent} of {} spent", money(l)),
            None => format!("{spent} spent, no limit"),
        }
    }

    pub fn spent_pct(&self) -> Option<f64> {
        let limit = self.spend_limit_usd.filter(|l| *l > 0.0)?;
        Some(self.spent_usd.unwrap_or(0.0) / limit * 100.0)
    }

    /// Whether its link is a new one after each start.
    pub fn link_changes(&self) -> bool {
        self.public
            && self.address.is_none()
            && self
                .link()
                .is_none_or(|l| super::guest_gone::quick_link(l.trim_start_matches("https://")))
    }

    pub fn link(&self) -> Option<String> {
        self.url.clone().filter(|u| !u.trim().is_empty())
    }
}

/// The owner's own domain on this host, as `guests.domain.get` reports it.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Domain {
    pub state: DomainState,
    /// Not known yet when Cloudflare has not said it.
    pub domain: Option<String>,
    /// Where the owner agrees, while that is waited for.
    pub link: Option<String>,
    pub reason: Option<String>,
    /// The name the owner's sandbox gateway (`deploy/sandbox-gateway/`) has, when this host uses one. A sandbox
    /// without an address on the domain then has a link there that stays the same.
    pub connect: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DomainState {
    #[default]
    None,
    Waiting,
    Failed,
    Connected,
}

impl Domain {
    pub fn connected(&self) -> bool {
        self.state == DomainState::Connected
    }
}

pub async fn domain(c: &frogg_client_core::DaemonClient) -> Answer {
    ns(c, "guests.domain.get.request", json!({})).await
}

/// What a removal or a disconnect could not delete at Cloudflare, in the host's words.
pub fn left(answer: &Value) -> Vec<String> {
    let all = answer["left"].as_array().into_iter().flatten();
    all.filter_map(|l| l.as_str().map(str::to_owned)).collect()
}

/// The first part of an address, made of a login name.
pub fn address_of(name: &str) -> String {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    let name: String = name.trim().to_lowercase().chars().map(plain).collect();
    name.trim_matches('-').to_owned()
}

pub fn address_ok(address: &str) -> bool {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    !address.is_empty()
        && address.len() <= 50
        && address.chars().all(plain)
        && !address.starts_with('-')
        && !address.ends_with('-')
}

fn money(v: f64) -> String {
    format!("${v:.2}")
}

/// The sandboxes in a `guests.list` answer; one that can't be read is left out.
pub fn guests(answer: &Value) -> Vec<Guest> {
    answer["guests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|g| Guest::deserialize(g).ok())
        .filter(|g| !g.id.is_empty())
        .collect()
}

/// The guest a create, start or stop answered with.
pub fn guest_of(answer: &Value) -> Option<Guest> {
    Guest::deserialize(&answer["guest"])
        .ok()
        .filter(|g| !g.id.is_empty())
}

pub async fn list(c: &frogg_client_core::DaemonClient) -> Answer {
    ns(c, "guests.list.request", json!({})).await
}

/// A request that may take as long as a clone and a container start.
pub async fn slow(req: &str, fields: Value) -> Answer {
    let resp = format!("{}.response", req.trim_end_matches(".request"));
    config::call(&config::need()?, req, fields, &resp, Some(SLOW_MS)).await
}

/// How an account signs in, as `provider.account.list` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An API key or a local model server: goes through the host's gateway, which holds the
    /// limits.
    Key,
    /// A sign-in that is copied into the sandbox.
    Subscription,
    /// Signed in to inside the sandbox; nothing comes from the host.
    There,
}

/// An account's kind, or why it can't be picked.
pub fn kind_of(account: &Value) -> Result<Kind, &'static str> {
    let kind = match account.get("authKind").and_then(Value::as_str) {
        Some("apiKey" | "local") => Kind::Key,
        Some("subscription") => Kind::Subscription,
        _ => return Err("This host can't use it in a sandbox"),
    };
    if account.get("authenticated") == Some(&Value::Bool(false)) {
        return Err("Signed out");
    }
    Ok(kind)
}

/// Characters that can't be mistaken for one another when read out.
const PASSWORD_CHARS: &[u8] = b"abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// A password from random bytes: 16 characters in groups of four. Bytes past the last whole
/// multiple of the alphabet are skipped, so no character is likelier. `None`: too few bytes.
pub fn password_from(bytes: &[u8]) -> Option<String> {
    let n = PASSWORD_CHARS.len();
    let picked: Vec<char> = bytes
        .iter()
        .map(|b| usize::from(*b))
        .filter(|b| *b < 256 / n * n)
        .map(|b| char::from(PASSWORD_CHARS[b % n]))
        .take(16)
        .collect();
    (picked.len() == 16).then(|| {
        picked
            .chunks(4)
            .map(|c| c.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("-")
    })
}

pub fn new_password() -> Option<String> {
    let crypto = web_sys::window()?.crypto().ok()?;
    (0..8).find_map(|_| {
        let mut bytes = [0u8; 64];
        crypto.get_random_values_with_u8_array(&mut bytes).ok()?;
        password_from(&bytes)
    })
}

/// A free login name from a project's: "Web Shop" is "web-shop", then "web-shop-2".
pub fn login_name(project: &str, taken: &[String]) -> String {
    let mut base = String::new();
    for c in project.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c);
        } else if !base.is_empty() && !base.ends_with('-') {
            base.push('-');
        }
    }
    base.truncate(24);
    let base = match base.trim_end_matches('-') {
        "" => "sandbox",
        b => b,
    };
    std::iter::once(base.to_owned())
        .chain((2..).map(|n| format!("{base}-{n}")))
        .find(|n| !taken.contains(n))
        .unwrap_or_default()
}

/// How far a thinking level goes; `None` for one whose effort isn't known.
pub fn effort_rank(id: &str) -> Option<u8> {
    Some(match id {
        "off" | "none" => 0,
        "minimal" => 1,
        "low" => 2,
        "medium" => 3,
        "high" => 4,
        "xhigh" => 5,
        "max" => 6,
        _ => return None,
    })
}

/// The levels a limit can be set to, out of what the picked models offer, lowest first.
pub fn limits<'a>(levels: impl Iterator<Item = (&'a str, &'a str)>) -> Vec<(String, String)> {
    let mut seen = HashSet::new();
    let mut out: Vec<(String, String)> = levels
        .filter(|(id, _)| effort_rank(id).is_some_and(|r| r > 0) && seen.insert(id.to_string()))
        .map(|(id, label)| (id.to_owned(), label.to_owned()))
        .collect();
    out.sort_by_key(|(id, _)| effort_rank(id));
    out
}

/// What "New sandbox" starts from.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Origin {
    /// The checkout of the session it was opened from: its path and name.
    pub checkout: Option<(String, String)>,
    pub provider: Option<String>,
}

/// The "New sandbox" dialog's state (`views::guests::SandboxDialog`).
pub fn making() -> RwSignal<Option<Origin>> {
    store().making
}

// ---- guest side ----

/// `server_info.guest`: who signed in to this sandbox, and what it may use.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Me {
    pub username: String,
    pub grants: Vec<Grant>,
}

/// The guest in a raw `server_info`. Any object there counts: a field this client can't read
/// must not open the full app.
pub fn from_info(info: &Value) -> Option<Me> {
    let g = info.get("guest").filter(|g| g.is_object())?;
    Some(Me {
        username: g["username"].as_str().unwrap_or_default().to_owned(),
        grants: grants_of(&g["grants"]),
    })
}

/// Hosts this device is a guest on, kept so a reload starts in the guest's view.
const KEY: &str = "frogg-next:guest-hosts";

#[derive(Clone, Copy)]
struct Store {
    hosts: RwSignal<HashMap<String, Me>>,
    /// The dialog that makes a sandbox: open, from this session's checkout when there is one.
    making: RwSignal<Option<Origin>>,
    /// The page's own sandbox refused this browser: it has to sign in again.
    signed_out: RwSignal<Option<String>>,
    /// A host just signed in to, which has not said yet whether as a guest.
    asking: RwSignal<Option<String>>,
}

thread_local! {
    static STORE: Store = {
        let owner = super::app_root();
        let s = owner.with(|| Store {
            hosts: RwSignal::new(storage::get_json(KEY).unwrap_or_default()),
            making: RwSignal::new(None),
            signed_out: RwSignal::new(None),
            asking: RwSignal::new(None),
        });
        std::mem::forget(owner);
        s
    };
}

fn store() -> Store {
    STORE.with(|s| *s)
}

/// Takes what a host's `server_info` says about this device.
pub fn note(host_id: &str, info: Option<&Value>) {
    let s = store();
    let me = info.and_then(from_info);
    if s.hosts.with_untracked(|h| h.get(host_id) != me.as_ref()) {
        s.hosts.update(|h| {
            match me {
                Some(me) => h.insert(host_id.to_owned(), me),
                None => h.remove(host_id),
            };
        });
        s.hosts.with_untracked(|h| storage::set_json(KEY, h));
    }
    answered(host_id);
    if s.signed_out.with_untracked(Option::is_some) {
        s.signed_out.set(None);
    }
}

/// A sign-in page led to this host: nothing is shown until it says who signed in.
pub fn ask(host_id: &str) {
    store().asking.set(Some(host_id.to_owned()));
}

/// The host answered, or can't be reached.
pub fn answered(host_id: &str) {
    let s = store();
    if s.asking.with_untracked(|a| a.as_deref() == Some(host_id)) {
        s.asking.set(None);
    }
}

/// Whether this device was a guest on a host when last connected.
pub fn known(host_id: &str) -> bool {
    store().hosts.with_untracked(|h| h.contains_key(host_id))
}

pub fn signed_out(host_id: &str) {
    store().signed_out.set(Some(host_id.to_owned()));
}

/// Whether the active host is a sandbox that has to be signed in to again (reactive).
pub fn must_sign_in() -> bool {
    let active = super::get().hosts.active_id.get();
    active.is_some() && store().signed_out.get() == active
}

/// Whether the active host has yet to say who signed in (reactive).
pub fn asking() -> bool {
    let active = super::get().hosts.active_id.get();
    active.is_some() && store().asking.get() == active
}

/// Who this device is on the active host, when a guest (reactive).
pub fn me() -> Option<Me> {
    let id = super::get().hosts.active_id.get()?;
    store().hosts.with(|h| h.get(&id).cloned())
}

/// Whether the active host has this device as a guest (reactive).
pub fn on() -> bool {
    super::get()
        .hosts
        .active_id
        .get()
        .is_some_and(|id| store().hosts.with(|h| h.contains_key(&id)))
}

/// [`on`], for handlers and component setup.
pub fn on_untracked() -> bool {
    untrack(on)
}

/// Whether a provider's own sign-in may be offered on the active host: anywhere but a sandbox,
/// where the owner picked the sign-ins, except for one left to be signed in to there.
pub fn may_sign_in(provider: &str) -> bool {
    untrack(me).is_none_or(|m| m.signs_in(provider))
}

impl Me {
    pub fn signs_in(&self, provider: &str) -> bool {
        self.grants
            .iter()
            .any(|g| g.provider == provider && g.login.as_deref() == Some("guest"))
    }
}

/// A providers snapshot from the active host, down to what its guest may use.
pub fn limit(snapshot: Value) -> Value {
    match untrack(me) {
        Some(me) => limit_to(snapshot, &me),
        None => snapshot,
    }
}

fn limit_to(mut snapshot: Value, me: &Me) -> Value {
    let Some(entries) = snapshot.get_mut("entries").and_then(Value::as_array_mut) else {
        return snapshot;
    };
    entries.retain_mut(|e| {
        let Some(grant) = me.grants.iter().find(|g| e["provider"] == *g.provider) else {
            return false;
        };
        let Some(models) = e.get_mut("models").and_then(Value::as_array_mut) else {
            // Still being asked, or failed: nothing to pick from yet.
            return true;
        };
        models.retain(|m| allows(grant, m));
        for m in models.iter_mut() {
            limit_effort(m, grant);
        }
        // One that failed stays, to say why.
        !models.is_empty() || e["status"] == "error"
    });
    snapshot
}

fn allows(grant: &Grant, model: &Value) -> bool {
    let listed = |v: &Value| {
        v.as_str()
            .is_some_and(|id| grant.models.iter().any(|m| m == id))
    };
    listed(&model["id"])
        || model["aliases"]
            .as_array()
            .is_some_and(|a| a.iter().any(listed))
}

fn limit_effort(model: &mut Value, grant: &Grant) {
    let Some(max) = grant.max_effort.as_deref() else {
        return;
    };
    let within = |id: &str| {
        id == max
            || effort_rank(id)
                .zip(effort_rank(max))
                .is_some_and(|(a, b)| a <= b)
    };
    let Some(levels) = model
        .get_mut("thinkingOptions")
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    levels.retain(|l| l["id"].as_str().is_some_and(within));
    let highest = levels
        .iter()
        .filter_map(|l| l["id"].as_str())
        .max_by_key(|id| effort_rank(id))
        .map(str::to_owned);
    let default = model["defaultThinkingOptionId"].as_str();
    if default.is_some_and(|d| !within(d)) {
        model["defaultThinkingOptionId"] = highest.map_or(Value::Null, Value::from);
    }
}

/// Opens a new chat in the project the guest is in.
pub fn new_chat() {
    let app = super::get();
    if app.conn.active_link_untracked().conn != Conn::Online {
        return;
    }
    let project = untrack(|| {
        let s = app.selected_session()?;
        crate::views::sessions::menus::project_id_of(&s, &super::projects::get())
    });
    if project.is_some() {
        app.ui.new_session_project.set(project);
    }
    app.ui.set_new_session(true, None);
}

/// Signs this device out: the daemon forgets it, and so does this browser. The daemon's part can
/// fail (offline); the credential is dropped here all the same.
pub async fn sign_out() {
    let app = super::get();
    let Some(host) = app.hosts.active_id.get_untracked() else {
        return;
    };
    if let Ok(c) = config::need() {
        let revoked = async {
            let list = ns(&c, "device.list.request", json!({})).await?;
            let own = list["devices"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|d| d["current"] == true)
                .and_then(|d| d["id"].as_str())
                .ok_or("This device is not listed")?;
            ns(&c, "device.revoke.request", json!({ "deviceId": own })).await
        };
        if let Err(e) = revoked.await {
            leptos::logging::warn!("sign out: {e}");
        }
    }
    let s = store();
    s.hosts.update(|h| {
        h.remove(&host);
    });
    s.hosts.with_untracked(|h| storage::set_json(KEY, h));
    app.hosts.remove(&host);
    // Back to the sign-in page, or to another host this device has.
    if let Some(w) = web_sys::window() {
        let _ = w.location().reload();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_account_says_how_it_signs_in() {
        let a = |k: Value, on: bool| json!({ "authenticated": on, "authKind": k });
        assert_eq!(kind_of(&a(json!("apiKey"), true)), Ok(Kind::Key));
        assert_eq!(kind_of(&a(json!("local"), true)), Ok(Kind::Key));
        assert_eq!(
            kind_of(&a(json!("subscription"), true)),
            Ok(Kind::Subscription)
        );
        assert_eq!(kind_of(&a(json!("subscription"), false)), Err("Signed out"));
        // A daemon that doesn't say never gets one offered.
        assert!(kind_of(&a(Value::Null, true)).is_err());
    }

    #[test]
    fn login_names_are_plain_and_free() {
        assert_eq!(login_name("Web Shop!", &[]), "web-shop");
        let taken = ["web-shop".to_owned(), "web-shop-2".to_owned()];
        assert_eq!(login_name("web_shop", &taken), "web-shop-3");
        assert_eq!(login_name("店", &[]), "sandbox");
    }

    #[test]
    fn a_sandbox_offers_only_the_sign_in_left_to_it() {
        let me = from_info(&json!({ "guest": { "username": "me", "grants": [
            { "provider": "claude", "login": "copied" },
            { "provider": "codex", "login": "guest" },
        ] } }))
        .unwrap();
        assert!(!me.signs_in("claude"));
        assert!(me.signs_in("codex"));
    }

    #[test]
    fn guests_read_as_the_plan_has_them() {
        let list = guests(&json!({ "guests": [
            { "id": "g1", "username": "sam", "projectName": "web-shop",
              "grants": [
                  { "provider": "codex", "account": "a1", "models": ["a", "b"], "maxEffort": "high" },
                  { "provider": "claude", "account": "a2", "models": ["c"] },
              ],
              "spendLimitUsd": 10, "spentUsd": 3.2,
              "state": "running", "url": "https://x.example", "createdAt": "2026-12-31T00:00:00Z" },
            { "id": "g2", "username": "alex", "state": "error", "error": "No Docker" },
            { "id": "g3", "state": "new-state" },
        ]}));
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].spend(), "$3.20 of $10.00 spent");
        assert_eq!(list[0].spent_pct(), Some(32.0));
        assert_eq!(list[0].grants[0].summary(), "Codex · 2 models · up to high");
        assert!(list[0].grants[1].summary().ends_with(" · 1 model"));
        assert_eq!(list[1].state, GuestState::Error);
        assert_eq!(list[1].spend(), "$0.00 spent, no limit");
        assert_eq!(list[1].link(), None);
    }

    #[test]
    fn passwords_come_from_unbiased_bytes() {
        let p = password_from(&(0u8..64).collect::<Vec<_>>()).unwrap();
        assert_eq!(p, "abcd-efgh-jkmn-pqrs");
        assert!(p.len() >= PASSWORD_MIN);
        // 220 to 255 are past four whole alphabets.
        assert_eq!(password_from(&[255; 64]), None);
        assert_eq!(PASSWORD_CHARS.len(), 55);
    }

    #[test]
    fn limits_are_sorted_and_known() {
        let l = limits(
            [
                ("ultracode", "Ultracode"),
                ("high", "High"),
                ("off", "Off"),
                ("low", "Low"),
                ("high", "High"),
            ]
            .into_iter(),
        );
        let ids: Vec<_> = l.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(ids, ["low", "high"]);
    }

    #[test]
    fn any_guest_object_is_a_guest() {
        assert_eq!(from_info(&json!({ "status": "server_info" })), None);
        assert_eq!(from_info(&json!({ "guest": null })), None);
        assert_eq!(from_info(&json!({ "guest": {} })), Some(Me::default()));
        let me = from_info(&json!({ "guest": { "username": "sam", "grants": [
            { "provider": "claude", "models": ["opus"], "maxEffort": "high" }, "odd",
        ] } }))
        .unwrap();
        assert_eq!((me.username.as_str(), me.grants.len()), ("sam", 1));
    }

    #[test]
    fn a_host_says_what_its_domain_and_addresses_are() {
        let d = |v: Value| Domain::deserialize(&v).unwrap();
        assert_eq!(
            d(json!({ "state": "none", "domain": null })),
            Domain::default()
        );
        let on = d(json!({ "state": "connected", "domain": "example.com", "left": [] }));
        assert!(on.connected() && on.domain.as_deref() == Some("example.com"));
        let waiting = d(json!({ "state": "waiting", "link": "https://x" }));
        assert_eq!(waiting.state, DomainState::Waiting);
        let all = guests(&json!({ "guests": [
            { "id": "a", "public": true, "address": "shop.example.com" },
            { "id": "b", "public": true }, { "id": "c" },
            { "id": "d", "public": true, "url": "https://calm-river.trycloudflare.com" },
            { "id": "e", "public": true, "url": "https://sandbox.example.com/connect/e" } ] }));
        let changes: Vec<_> = all.iter().map(Guest::link_changes).collect();
        assert_eq!(changes, [false, true, false, true, false]);
        let through = d(json!({ "state": "none", "connect": "sandbox.example.com" }));
        assert!(!through.connected() && through.connect.is_some());
        assert_eq!(
            left(&json!({ "left": ["the DNS record x", 1] })),
            ["the DNS record x"]
        );
        for (name, address) in [("Web.Shop_2", "web-shop-2"), ("-a-", "a"), ("é", "")] {
            assert_eq!(address_of(name), address);
        }
        assert!(address_ok("web-shop") && !address_ok("Web") && !address_ok("a.b"));
    }

    #[test]
    fn pickers_keep_only_what_is_allowed() {
        let level = |id: &str| json!({ "id": id, "label": id });
        let snap = json!({ "entries": [
            { "provider": "claude", "models": [
                { "id": "opus", "defaultThinkingOptionId": "max",
                  "thinkingOptions": [level("off"), level("low"), level("high"), level("max"), level("ultracode")] },
                { "id": "sonnet-5", "aliases": ["sonnet"], "defaultThinkingOptionId": "low",
                  "thinkingOptions": [level("low"), level("max")] },
                { "id": "fable" },
            ]},
            { "provider": "codex", "models": [{ "id": "gpt", "thinkingOptions": [level("max")] }] },
            { "provider": "pi", "status": "loading" },
            { "provider": "gemini", "models": [{ "id": "pro" }] },
            { "provider": "opencode", "models": [{ "id": "other" }] },
        ]});
        let grant = |p: &str, m: &[&str], e: Option<&str>| Grant {
            provider: p.into(),
            account: None,
            models: m.iter().map(|m| m.to_string()).collect(),
            max_effort: e.map(str::to_owned),
            login: None,
            enforced: None,
        };
        let me = Me {
            username: "sam".into(),
            grants: vec![
                grant("claude", &["opus", "sonnet"], Some("high")),
                grant("codex", &["gpt"], None),
                grant("pi", &["x"], None),
                grant("opencode", &["mine"], None),
            ],
        };
        let out = limit_to(snap, &me);
        let entries = out["entries"].as_array().unwrap();
        let on: Vec<_> = entries
            .iter()
            .map(|e| e["provider"].as_str().unwrap())
            .collect();
        assert_eq!(on, ["claude", "codex", "pi"]);
        let models = entries[0]["models"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        let ids: Vec<_> = models[0]["thinkingOptions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["off", "low", "high"]);
        assert_eq!(models[0]["defaultThinkingOptionId"], "high");
        assert_eq!(models[1]["defaultThinkingOptionId"], "low");
        // Nothing granted: nothing on offer, rather than all.
        let none = limit_to(out, &Me::default());
        assert!(none["entries"].as_array().unwrap().is_empty());
    }
}

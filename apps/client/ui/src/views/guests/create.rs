//! "New sandbox": which project, the login, which providers with which account, models and
//! effort, what API keys may spend, and whether the link is public. Everything has a default, so
//! the usual case is one press. Then the sandbox starting, its link or its error.

use std::collections::{BTreeMap, BTreeSet};

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{password_ok, CopyButton, LinkField, PasswordField};
use crate::components::{
    provider_svg, Button, ButtonKind, Checkbox, Ico, Icon, ProviderMark, Select, SelectOption,
    Sheet, Switch, TextInput,
};
use crate::state::config::{self, Action};
use crate::state::guest::{self, Domain, Grant, Guest, GuestState, Kind, Origin};
use crate::state::projects;
use crate::state::Tool;
use crate::views::new_session::{Choice, ModelInfo, ProviderEntry};
use crate::views::settings::kit::NumField;

const COPIED: &str = "Your sign-in is copied into this sandbox. Anyone you give the login to can use it and may be able to read it, and sharing it probably breaks your provider's terms.";
const LOOSE: &str = "Models and effort are a default here, not a hard lock, and the spending limit doesn't cover it.";

#[derive(Debug, Clone, PartialEq)]
struct Account {
    id: String,
    name: String,
    kind: Result<Kind, &'static str>,
    active: bool,
    allowed: Option<Vec<String>>,
}

/// A provider a sandbox could run, with its accounts; signing in there comes last.
#[derive(Debug, Clone, PartialEq)]
struct Offer {
    provider: String,
    label: String,
    models: Vec<ModelInfo>,
    accounts: Vec<Account>,
}

impl Offer {
    fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    fn kind(&self, account: &str) -> Option<Kind> {
        self.account(account)?.kind.ok()
    }

    /// The account to start on: the host's active one, else another that works.
    fn preferred(&self) -> Option<&Account> {
        let usable = || self.accounts.iter().filter(|a| a.kind.is_ok());
        usable().find(|a| a.active).or_else(|| usable().next())
    }

    /// Whether an account of the host's can be used, so nobody has to sign in again.
    fn ready(&self) -> bool {
        self.preferred().is_some_and(|a| a.kind != Ok(Kind::There))
    }

    /// The models an account may use.
    fn models_of(&self, account: &str) -> Vec<&ModelInfo> {
        let allowed = self.account(account).and_then(|a| a.allowed.as_ref());
        self.models
            .iter()
            .filter(|m| allowed.is_none_or(|a| a.contains(&m.id)))
            .collect()
    }

    /// The defaults: every model the account has, at any effort.
    fn start(&self) -> Option<Pick> {
        let account = self.preferred()?.id.clone();
        Some(Pick {
            models: self
                .models_of(&account)
                .iter()
                .map(|m| m.id.clone())
                .collect(),
            account,
            effort: "max".to_owned(),
        })
    }
}

/// What is chosen of one provider.
#[derive(Debug, Clone, PartialEq)]
struct Pick {
    account: String,
    models: BTreeSet<String>,
    effort: String,
}

type Picks = BTreeMap<String, Pick>;

/// The effort levels the picked models have, lowest first; empty when they have none.
fn levels(offer: &Offer, pick: &Pick) -> Vec<(String, String)> {
    let options: Vec<&Choice> = offer
        .models_of(&pick.account)
        .into_iter()
        .filter(|m| pick.models.contains(&m.id))
        .flat_map(|m| m.thinking_options.iter().flatten())
        .collect();
    guest::limits(options.iter().map(|o| (o.id.as_str(), o.label.as_str())))
}

/// The limit that applies: the chosen one, else the closest below it, else the lowest.
fn limit_in(levels: &[(String, String)], want: &str) -> Option<String> {
    let rank = guest::effort_rank(want);
    levels
        .iter()
        .rev()
        .find(|(id, _)| guest::effort_rank(id) <= rank)
        .or(levels.first())
        .map(|(id, _)| id.clone())
}

fn grants(offers: &[Offer], picks: &Picks) -> Vec<Grant> {
    offers
        .iter()
        .filter_map(|o| {
            let p = picks.get(&o.provider)?;
            Some(Grant {
                provider: o.provider.clone(),
                account: Some(p.account.clone()),
                models: o
                    .models_of(&p.account)
                    .into_iter()
                    .filter(|m| p.models.contains(&m.id))
                    .map(|m| m.id.clone())
                    .collect(),
                // None where no picked model has levels.
                max_effort: limit_in(&levels(o, p), &p.effort),
                login: None,
                enforced: None,
            })
        })
        .collect()
}

/// The host's ready providers that a sandbox can run; the ones with an account of the host's
/// come first.
fn offers(snapshot: &Value, accounts: &Value) -> Vec<Offer> {
    let accounts = accounts["accounts"].as_array();
    let mut out: Vec<Offer> = snapshot["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| serde_json::from_value::<ProviderEntry>(e.clone()).ok())
        .filter(|e| e.enabled && e.status == "ready")
        .filter(|e| guest::PROVIDERS.contains(&e.provider.as_str()))
        .map(|e| {
            let mut list: Vec<Account> = accounts
                .into_iter()
                .flatten()
                .filter(|a| a["provider"] == *e.provider)
                .filter_map(|a| {
                    Some(Account {
                        id: a["id"].as_str()?.to_owned(),
                        name: a["name"].as_str().unwrap_or("default").to_owned(),
                        kind: guest::kind_of(a),
                        active: a["isActive"] == true,
                        allowed: a["allowedModels"].as_array().map(|m| {
                            m.iter()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .collect()
                        }),
                    })
                })
                .collect();
            if guest::SIGNS_IN_THERE.contains(&e.provider.as_str()) {
                list.push(Account {
                    id: guest::SIGN_IN_THERE.to_owned(),
                    name: "Sign in inside the sandbox".to_owned(),
                    kind: Ok(Kind::There),
                    active: false,
                    allowed: None,
                });
            }
            Offer {
                label: e
                    .label
                    .clone()
                    .unwrap_or_else(|| config::provider_label(&e.provider)),
                accounts: list,
                models: e.models.unwrap_or_default(),
                provider: e.provider,
            }
        })
        .filter(|o| !o.models.is_empty())
        .collect();
    out.sort_by_key(|o| !o.ready());
    out
}

/// What is on to begin with: the session's provider, else the first the host has an account for.
fn first_picks(offers: &[Offer], provider: Option<&str>) -> Picks {
    offers
        .iter()
        .filter(|o| o.ready())
        .find(|o| Some(o.provider.as_str()) == provider)
        .or_else(|| offers.iter().find(|o| o.ready()))
        .and_then(|o| Some((o.provider.clone(), o.start()?)))
        .into_iter()
        .collect()
}

/// What the form is filled from.
#[derive(Debug, Clone, PartialEq)]
struct Found {
    offers: Vec<Offer>,
    /// Folders to copy: (path, name).
    projects: Vec<(String, String)>,
    /// Login names in use.
    taken: Vec<String>,
    domain: Domain,
}

async fn load(c: DaemonClient, from: &Origin) -> Result<Found, String> {
    // Only here: other account pickers don't offer keys and local servers.
    let accounts = config::call(
        &c,
        "provider.account.list.request",
        json!({ "includeKeyAccounts": true }),
        "provider.account.list.response",
        None,
    )
    .await?;
    let taken = guest::guests(&guest::list(&c).await?);
    let mut folders: Vec<(String, String)> = projects::list_projects_on(&c)
        .await?
        .into_iter()
        .filter(|p| p.is_git() && p.chats != Some(true))
        .map(|p| (p.project_root_path.clone(), p.name()))
        .collect();
    // The session's own checkout first: a worktree is not in the list.
    if let Some(o) = &from.checkout {
        folders.retain(|f| f.0 != o.0);
        folders.insert(0, o.clone());
    }
    // An older host has no such thing.
    let domain = guest::domain(&c).await.unwrap_or_default();
    Ok(Found {
        domain: Domain::deserialize(&domain).unwrap_or_default(),
        offers: offers(&config::settled_snapshot(&c).await?, &accounts),
        projects: folders,
        taken: taken.into_iter().map(|g| g.username).collect(),
    })
}

/// How often a starting sandbox is asked for.
const POLL_MS: i32 = 2_000;
const DEFAULT_SPEND: Option<f64> = Some(10.0);

#[component]
pub fn SandboxDialog() -> impl IntoView {
    let making = guest::making();
    let open = Signal::derive(move || making.with(Option::is_some));
    let on_close = Callback::new(move |_| making.set(None));
    let project = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let password = RwSignal::new(String::new());
    let budget = RwSignal::new(DEFAULT_SPEND);
    let public = RwSignal::new(true);
    let found = RwSignal::new(None::<Result<Found, String>>);
    let picks = RwSignal::new(Picks::new());
    let made = RwSignal::new(None::<Guest>);
    let act = Action::new();
    let domain = Memo::new(move |_| match found.get() {
        Some(Ok(f)) if f.domain.connected() => Some(f.domain),
        _ => None,
    });
    let fixed = Memo::new(move |_| public.get() && domain.with(Option::is_some));
    // Follows the name until it is changed by hand.
    let address = RwSignal::new(String::new());
    let followed = StoredValue::new(String::new());
    Effect::new(move |_| {
        let next = name.with(|n| guest::address_of(n));
        if address.with_untracked(|a| followed.with_value(|f| a == f)) {
            followed.set_value(next.clone());
            address.set(next);
        }
    });
    let label = Memo::new(move |_| address.with(|a| a.trim().to_lowercase()));
    // Each opening is a new sandbox: answers to an earlier one are dropped.
    let round = StoredValue::new(0u32);
    let suggest = move |path: &str| {
        found.with_untracked(|f| {
            if let Some(Ok(f)) = f {
                if let Some((_, n)) = f.projects.iter().find(|p| p.0 == path) {
                    name.set(guest::login_name(n, &f.taken));
                }
            }
        });
    };
    Effect::new(move |_| {
        let from = making.get();
        round.update_value(|r| *r += 1);
        let Some(from) = from else {
            // Not kept around once the dialog is gone.
            password.set(String::new());
            return;
        };
        let this = round.get_value();
        project.set(String::new());
        name.set(String::new());
        password.set(guest::new_password().unwrap_or_default());
        budget.set(DEFAULT_SPEND);
        public.set(true);
        followed.set_value(String::new());
        address.set(String::new());
        picks.set(Picks::new());
        found.set(None);
        made.set(None);
        act.pending.set(None);
        act.error.set(None);
        spawn_local(async move {
            let r = match config::need() {
                Ok(c) => load(c, &from).await,
                Err(e) => Err(e),
            };
            if round.get_value() != this {
                return;
            }
            let first = r.as_ref().ok().and_then(|f| f.projects.first().cloned());
            if let Ok(f) = &r {
                picks.set(first_picks(&f.offers, from.provider.as_deref()));
            }
            found.set(Some(r));
            if let Some((path, _)) = first {
                suggest(&path);
                project.set(path);
            }
        });
    });
    // One that is starting is asked for until it runs or fails.
    let follow = move |g: Guest| {
        let this = round.get_value();
        let id = g.id.clone();
        let mut state = g.state;
        made.set(Some(g));
        spawn_local(async move {
            while state == GuestState::Starting {
                crate::plugins::sandbox::sleep(POLL_MS).await;
                if round.get_value() != this {
                    return;
                }
                let Ok(c) = config::need() else { continue };
                let Ok(list) = guest::list(&c).await else {
                    continue;
                };
                if round.get_value() != this {
                    return;
                }
                let now = guest::guests(&list)
                    .into_iter()
                    .find(|g| g.id == id)
                    .unwrap_or_else(|| Guest {
                        username: made
                            .with_untracked(|m| m.as_ref().map(|g| g.username.clone()))
                            .unwrap_or_default(),
                        state: GuestState::Error,
                        error: Some("The sandbox was removed.".to_owned()),
                        ..Guest::default()
                    });
                state = now.state;
                made.set(Some(now));
            }
        });
    };
    let answered = move |this: u32, v: Value| {
        if round.get_value() != this {
            return;
        }
        match guest::guest_of(&v) {
            Some(g) => follow(g),
            // The name has a record already, which is never touched.
            None if v["taken"].is_object() => {
                let text = |k: &str| v["taken"][k].as_str().unwrap_or_default().to_owned();
                address.set(text("suggestion"));
                act.error.set(Some(format!(
                    "{} is already used in your domain. The address is now another one; change it if you like, then create again.",
                    text("address"),
                )));
            }
            None => act
                .error
                .set(Some("The host's answer had no sandbox in it.".to_owned())),
        }
    };
    let chosen = Memo::new(move |_| {
        found.with(|f| match f {
            Some(Ok(f)) => picks.with(|p| grants(&f.offers, p)),
            _ => Vec::new(),
        })
    });
    // Whether anything picked goes through the gateway, which is what counts spending.
    let metered = Memo::new(move |_| {
        found.with(|f| match f {
            Some(Ok(f)) => picks.with(|p| {
                f.offers.iter().any(|o| {
                    p.get(&o.provider)
                        .is_some_and(|p| o.kind(&p.account) == Some(Kind::Key))
                })
            }),
            _ => false,
        })
    });
    // What is still missing, said beside the button.
    let missing = Memo::new(move |_| {
        if found.with(|f| !matches!(f, Some(Ok(_)))) {
            return Some("");
        }
        if project.with(String::is_empty) {
            return Some("Pick a project.");
        }
        if name.with(|n| n.trim().is_empty()) {
            return Some("Give it a name.");
        }
        if fixed.get() && !label.with(|a| guest::address_ok(a)) {
            return Some("The address can have letters, digits and dashes.");
        }
        if !password.with(|p| password_ok(p)) {
            return Some("The password needs at least 8 characters.");
        }
        chosen.with(|c| {
            if c.is_empty() {
                Some("Turn on a provider.")
            } else if c.iter().any(|g| g.models.is_empty()) {
                Some("Pick a model for each provider.")
            } else {
                None
            }
        })
    });
    let create = move || {
        if missing.get_untracked().is_some() {
            return;
        }
        let mut body = json!({
            "username": name.get_untracked().trim(),
            "password": password.get_untracked().trim(),
            "projectPath": project.get_untracked(),
            "grants": chosen.get_untracked(),
            "tunnel": public.get_untracked(),
        });
        if fixed.get_untracked() {
            body["address"] = label.get_untracked().into();
        }
        if let Some(l) = budget.get_untracked().filter(|_| metered.get_untracked()) {
            body["spendLimitUsd"] = l.into();
        }
        let this = round.get_value();
        act.run(
            "create",
            async move { guest::slow("guests.create.request", body).await },
            move |v| answered(this, v),
        );
    };
    let again = Callback::new(move |_| {
        let Some(id) = made.get_untracked().map(|g| g.id) else {
            return;
        };
        let this = round.get_value();
        act.run(
            "start",
            async move { guest::slow("guests.start.request", json!({ "id": id })).await },
            move |v| answered(this, v),
        );
    });
    let to_devices = Callback::new(move |_| {
        making.set(None);
        let ui = crate::state::get().ui;
        ui.set_tool(Tool::Settings);
        ui.open_settings(Some("my-devices".to_owned()));
    });
    let form = move || {
        view! {
            <p class="gst-note">
                "A copy of the project with an agent of its own, to use from any browser. Everything committed to the project can be read there, history included. Uncommitted changes aren't copied."
            </p>
            {move || found.get().and_then(Result::err).map(|e| view! {
                <span class="gst-err t-mono" role="alert">{format!("Couldn’t load what a sandbox needs: {e}")}</span>
            })}
            <div class="gst-field">
                <span class="t-label">"Project"</span>
                {move || {
                    let ready = found.with(|f| match f {
                        Some(Ok(f)) => Some(f.projects.clone()),
                        _ => None,
                    });
                    let placeholder = if ready.is_some() { "No git projects on this host" } else { "Loading projects…" };
                    let options = ready.unwrap_or_default().into_iter().map(|(path, name)| {
                        let mut o = SelectOption::new(path.clone(), name);
                        o.hint = Some(path);
                        o
                    }).collect::<Vec<_>>();
                    view! {
                        <Select options=options value=project placeholder=placeholder on_change=Callback::new(move |v: String| {
                            suggest(&v);
                            project.set(v);
                        }) />
                    }
                }}
            </div>
            <div class="gst-field">
                <span class="t-label">"Name to sign in with"</span>
                <TextInput value=name placeholder="web-shop" />
            </div>
            <PasswordField value=password />
            <div class="gst-field">
                <span class="t-label">"Providers"</span>
                {move || match found.get() {
                    None => view! { <span class="t-label m-shimmer-text">"loading providers…"</span> }.into_any(),
                    Some(Err(_)) => ().into_any(),
                    Some(Ok(f)) if f.offers.is_empty() => view! {
                        <span class="gst-hint">"No provider a sandbox can run is ready on this host."</span>
                    }.into_any(),
                    Some(Ok(f)) => view! {
                        <div class="gst-provs">
                            {f.offers.into_iter().map(|o| view! { <ProviderCard offer=o picks=picks /> }).collect_view()}
                        </div>
                    }
                    .into_any(),
                }}
            </div>
            <Show when=move || metered.get()>
                <div class="gst-row">
                    <div class="gst-row-t">
                        <span>"Spending limit"</span>
                        <span class="gst-hint">"For all API keys together. Empty means no limit."</span>
                    </div>
                    <NumField value=budget on_change=Callback::new(move |v: Option<f64>| budget.set(v.filter(|v| *v > 0.0))) unit="USD" step=0.01 placeholder="none" />
                </div>
            </Show>
            <div class="gst-row">
                <div class="gst-row-t">
                    <span>"Public link"</span>
                    <span class="gst-hint">"Opens from anywhere, behind the name and password. Off: only in a browser on the host itself."</span>
                </div>
                <Switch value=public on_change=Callback::new(move |v| public.set(v)) aria_label="Public link" />
            </div>
            <Show when=move || fixed.get()>
                <div class="gst-field">
                    <span class="t-label">"Address"</span>
                    <div class="gst-inline gst-address">
                        <TextInput value=address mono=true />
                        <span class="t-mono gst-suffix">{move || {
                            let known = domain.get().and_then(|d| d.domain);
                            format!(".{}", known.as_deref().unwrap_or("your domain"))
                        }}</span>
                    </div>
                    <span class="gst-hint">"It stays the same when the sandbox or Frogg restarts."</span>
                </div>
            </Show>
            <Show when=move || public.get() && found.with(|f| matches!(f, Some(Ok(_)))) && !fixed.get()>
                <span class="gst-hint">{move || {
                    let stays = found.with(|f| matches!(f, Some(Ok(f)) if f.domain.connect.is_some()));
                    if stays { "Its link stays the same when the sandbox or Frogg restarts." } else { super::LINK_CHANGES }
                }}</span>
            </Show>
            <div class="gst-foot">
                {move || act.error.get().map(|e| view! { <span class="gst-err t-mono" role="alert">{e}</span> })}
                <div class="sheet-actions">
                    <span class="sheet-foot">{move || missing.get()}</span>
                    <Button label="Cancel" on_press=on_close />
                    <Button
                        label=Signal::derive(move || if act.busy() { "Creating…".to_owned() } else { "Create sandbox".to_owned() })
                        kind=ButtonKind::Primary
                        busy=Signal::derive(move || act.busy())
                        disabled=Signal::derive(move || act.busy() || missing.get().is_some())
                        on_press=Callback::new(move |_| create())
                    />
                </div>
            </div>
        }
        .into_any()
    };
    let state = Memo::new(move |_| made.with(|m| m.as_ref().map(|g| g.state)));
    let result = move |state: GuestState| {
        let made = made.get_untracked().unwrap_or_default();
        let who = made.username.clone();
        match state {
            GuestState::Starting => view! {
                <div class="gst-state" role="status">
                    <span class="gst-spin"><Icon ico=Ico::Loader size=20.0 /></span>
                    <span class="gst-state-t">{format!("Starting {who}…")}</span>
                    <span class="gst-hint">"Copying the project and starting its container. You can close this; it carries on, and shows in Settings › Devices."</span>
                </div>
                // Closing now would lose it.
                <Login name=who password=password />
                <div class="sheet-actions"><Button label="Close" on_press=on_close /></div>
            }
            .into_any(),
            GuestState::Error => view! {
                <div class="gst-state bad" role="alert">
                    <Icon ico=Ico::AlertTriangle size=20.0 />
                    <span class="gst-state-t">{format!("{who} couldn’t start")}</span>
                    <span class="gst-err t-mono">{made.error.clone().unwrap_or_else(|| "The host gave no reason.".to_owned())}</span>
                </div>
                {move || act.error.get().map(|e| view! { <span class="gst-err t-mono" role="alert">{e}</span> })}
                <div class="sheet-actions">
                    <Button label="Open Devices" on_press=to_devices />
                    {(!made.id.is_empty()).then(|| view! {
                        <Button
                            label=Signal::derive(move || if act.busy() { "Starting…".to_owned() } else { "Try again".to_owned() })
                            kind=ButtonKind::Primary
                            busy=Signal::derive(move || act.busy())
                            on_press=again
                        />
                    })}
                </div>
            }
            .into_any(),
            GuestState::Running | GuestState::Stopped => view! {
                <div class="gst-state ok" role="status">
                    <Icon ico=Ico::Check size=20.0 />
                    <span class="gst-state-t">{if state == GuestState::Running { format!("{who} is ready") } else { format!("{who} is stopped") }}</span>
                    <span class="gst-hint">"Open the link anywhere and sign in with the name and password. The password isn't shown again."</span>
                </div>
                {match made.link() {
                    Some(url) => view! {
                        <div class="gst-field"><span class="t-label">"Link"</span><LinkField url=url /></div>
                    }.into_any(),
                    None => view! {
                        <span class="gst-hint">"There is no link yet. It shows in Settings › Devices once the host has one."</span>
                    }.into_any(),
                }}
                <Login name=who password=password />
                <div class="sheet-actions">
                    <Button label="Open Devices" on_press=to_devices />
                    <Button label="Done" kind=ButtonKind::Primary on_press=on_close />
                </div>
            }
            .into_any(),
        }
    };
    view! {
        <Sheet open=open on_close=on_close title="New sandbox".to_string() width=520.0>
            {move || match state.get() {
                Some(s) => result(s),
                None => form(),
            }}
        </Sheet>
    }
}

/// The login to keep: a name and the password only this dialog still knows.
#[component]
fn Login(name: String, password: RwSignal<String>) -> impl IntoView {
    view! {
        <div class="gst-field">
            <span class="t-label">"Name and password"</span>
            <div class="gst-link">
                <span class="gst-link-t whole t-mono">{name}" · "{move || password.get()}</span>
                <CopyButton text=password label="Copy password" />
            </div>
        </div>
    }
}

/// One provider: on or off, then its account, models and highest effort.
#[component]
fn ProviderCard(offer: Offer, picks: RwSignal<Picks>) -> impl IntoView {
    let id = StoredValue::new(offer.provider.clone());
    let has_mark = provider_svg(&offer.provider).is_some();
    let label = offer.label.clone();
    let offer = StoredValue::new(offer);
    let pick = Memo::new(move |_| picks.with(|p| id.with_value(|id| p.get(id).cloned())));
    let on = Memo::new(move |_| pick.with(Option::is_some));
    let none = offer.with_value(|o| o.preferred().is_none());
    let set = move |f: &dyn Fn(&mut Pick)| {
        picks.update(|p| {
            if let Some(p) = id.with_value(|id| p.get_mut(id)) {
                f(p);
            }
        });
    };
    let toggle = Callback::new(move |v: bool| {
        picks.update(|p| {
            let id = id.get_value();
            match offer.with_value(Offer::start).filter(|_| v) {
                Some(s) => p.insert(id, s),
                None => p.remove(&id),
            };
        });
    });
    let account = Memo::new(move |_| pick.get().map(|p| p.account).unwrap_or_default());
    let kind = Memo::new(move |_| account.with(|a| offer.with_value(|o| o.kind(a))));
    // "me@example · 4 models", so a folded card says what it would use.
    let summary = move || {
        offer.with_value(|o| match pick.get() {
            Some(_) => String::new(),
            None => o
                .preferred()
                .map(|a| match a.kind {
                    Ok(Kind::There) => "No account on this host; sign in inside the sandbox".into(),
                    _ => a.name.clone(),
                })
                .unwrap_or_else(|| match o.accounts.iter().find_map(|a| a.kind.err()) {
                    Some(why) => why.to_owned(),
                    None => "No account or key for it on this host".to_owned(),
                }),
        })
    };
    let accounts = move || {
        offer
            .get_value()
            .accounts
            .into_iter()
            .map(|a| {
                let aid = StoredValue::new(a.id);
                let chosen = move || account.with(|c| aid.with_value(|a| a == c));
                let note = match a.kind {
                    Err(e) => Some(e),
                    Ok(Kind::Key) => Some("API key or local server"),
                    Ok(_) => None,
                };
                view! {
                    <button
                        type="button"
                        class="sm-choice gst-acct"
                        class:on=chosen
                        role="radio"
                        aria-checked=move || chosen().to_string()
                        disabled=a.kind.is_err()
                        on:click=move |_| set(&|p| {
                            if aid.with_value(|a| *a == p.account) {
                                return;
                            }
                            p.account = aid.get_value();
                            // The models the new account may use, of those picked; else all it has.
                            offer.with_value(|o| {
                                let ok: BTreeSet<String> = o.models_of(&p.account).iter().map(|m| m.id.clone()).collect();
                                p.models.retain(|m| ok.contains(m));
                                if p.models.is_empty() {
                                    p.models = ok;
                                }
                            });
                        })
                    >
                        <span class="sm-radio"></span>
                        <span class="gst-row-t">
                            <span>{a.name}</span>
                            {note.map(|n| view! { <span class="gst-hint">{n}</span> })}
                        </span>
                    </button>
                }
            })
            .collect_view()
    };
    let models = move || {
        let account = account.get();
        let list = offer.with_value(|o| {
            o.models_of(&account)
                .into_iter()
                .map(|m| (m.id.clone(), m.label.clone()))
                .collect::<Vec<_>>()
        });
        list.into_iter()
            .map(|(mid, label)| {
                let mid = StoredValue::new(mid);
                let picked = Signal::derive(move || {
                    pick.with(|p| {
                        p.as_ref()
                            .is_some_and(|p| mid.with_value(|m| p.models.contains(m)))
                    })
                });
                let flip = move |v: bool| {
                    set(&|p| {
                        if v {
                            p.models.insert(mid.get_value());
                        } else {
                            mid.with_value(|m| p.models.remove(m));
                        }
                    })
                };
                view! {
                    <div class="gst-model" on:click=move |_| flip(!picked.get_untracked())>
                        <Checkbox checked=picked on_change=Callback::new(flip) aria_label=label.clone() />
                        <span>{label.clone()}</span>
                    </div>
                }
            })
            .collect_view()
    };
    let efforts = Memo::new(move |_| {
        pick.with(|p| {
            p.as_ref()
                .map(|p| offer.with_value(|o| levels(o, p)))
                .unwrap_or_default()
        })
    });
    let effort = Signal::derive(move || {
        let want = pick.get().map(|p| p.effort).unwrap_or_default();
        efforts.with(|l| limit_in(l, &want)).unwrap_or_default()
    });
    view! {
        <div class="gst-prov" class:on=move || on.get()>
            <div class="gst-prov-head">
                {if has_mark {
                    view! { <ProviderMark provider=id.get_value() /> }.into_any()
                } else {
                    view! { <Icon ico=Ico::Bot size=16.0 class="faint" /> }.into_any()
                }}
                <span class="gst-row-t">
                    <span class="gst-prov-t">{label.clone()}</span>
                    {move || Some(summary()).filter(|s| !s.is_empty()).map(|s| view! { <span class="gst-hint">{s}</span> })}
                </span>
                <Switch value=on on_change=toggle aria_label=label.clone() disabled=none />
            </div>
            <Show when=move || on.get()>
                <div class="gst-prov-body m-enter">
                    <div class="gst-field">
                        <span class="t-label">"Account"</span>
                        // Above the list, so it is in view before the first press.
                        {move || (kind.get() == Some(Kind::Subscription)).then(|| view! { <span class="gst-warn">{COPIED}</span> })}
                        <div class="sm-choices" role="radiogroup" aria-label="Account">{accounts()}</div>
                        {move || matches!(kind.get(), Some(Kind::Subscription | Kind::There)).then(|| view! { <span class="gst-hint">{LOOSE}</span> })}
                    </div>
                    <div class="gst-field">
                        <span class="t-label">"Allowed models"</span>
                        <div class="gst-models">{models}</div>
                    </div>
                    <Show when=move || !efforts.with(Vec::is_empty)>
                        <div class="gst-row slim">
                            <span class="gst-row-t">"Highest effort"</span>
                            {move || {
                                let options = efforts.get().into_iter().map(|(v, l)| SelectOption::new(v, l)).collect::<Vec<_>>();
                                view! { <Select options=options value=effort on_change=Callback::new(move |v: String| set(&|p| p.effort = v.clone())) chip=true /> }
                            }}
                        </div>
                    </Show>
                </div>
            </Show>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Vec<Offer> {
        let level = |id: &str| json!({ "id": id, "label": id });
        let entry = |p: &str, models: Value| json!({ "provider": p, "enabled": true, "status": "ready", "models": models });
        offers(
            &json!({ "entries": [
                entry("antigravity", json!([{ "id": "g", "label": "G" }])),
                entry("opencode", json!([{ "id": "o/x", "label": "X" }])),
                entry("pi", json!([{ "id": "p/x", "label": "X" }])),
                entry("copilot", json!([{ "id": "z", "label": "Z" }])),
                entry("claude", json!([{ "id": "opus", "label": "Opus" }])),
                entry("codex", json!([
                    { "id": "a", "label": "A", "thinkingOptions": [level("low"), level("medium")] },
                    { "id": "b", "label": "B", "isDefault": true, "thinkingOptions": [level("low"), level("xhigh")] },
                    { "id": "c", "label": "C" },
                ])),
            ]}),
            &json!({ "accounts": [
                { "provider": "claude", "id": "c0", "name": "old", "authenticated": false, "isActive": true, "authKind": "subscription" },
                { "provider": "claude", "id": "key:claude", "name": "Key", "authenticated": true, "isActive": false, "authKind": "apiKey" },
                { "provider": "codex", "id": "x0", "name": "other", "authenticated": true, "authKind": "subscription", "allowedModels": ["c"] },
                { "provider": "codex", "id": "x1", "name": "mine", "authenticated": true, "isActive": true, "authKind": "subscription" },
            ]}),
        )
    }

    #[test]
    fn offers_are_the_providers_a_sandbox_runs() {
        let h = host();
        let ids: Vec<_> = h.iter().map(|o| o.provider.as_str()).collect();
        assert_eq!(ids, ["claude", "codex", "antigravity", "pi"]);
        // Signing in there comes last; with no account on the host that is all there is.
        assert!(h[..3]
            .iter()
            .all(|o| o.accounts.last().unwrap().id == "guest"));
        // Pi has no sign-in that works there, and nothing on this host.
        assert!(h[3].preferred().is_none() && h[3].start().is_none());
        assert_eq!(h[2].start().unwrap().account, "guest");
        assert!(!h[2].ready());
    }

    #[test]
    fn the_active_account_is_preselected_with_everything_it_has() {
        let h = host();
        let codex = h[1].start().unwrap();
        assert_eq!(codex.account, "x1");
        assert_eq!(codex.models.len(), 3);
        // A signed-out active account gives way to one that works.
        assert_eq!(h[0].start().unwrap().account, "key:claude");
    }

    #[test]
    fn the_sessions_provider_is_on() {
        let h = host();
        let on = |p: Option<&str>| first_picks(&h, p).into_keys().collect::<Vec<_>>();
        assert_eq!(on(Some("codex")), ["codex"]);
        assert_eq!(on(None), ["claude"]);
        // One with no account on the host isn't turned on by itself.
        assert_eq!(on(Some("antigravity")), ["claude"]);
    }

    #[test]
    fn a_grant_has_the_effort_its_models_allow() {
        let h = host();
        let mut picks = first_picks(&h, Some("codex"));
        picks.insert("claude".into(), h[0].start().unwrap());
        let g = grants(&h, &picks);
        assert_eq!(
            serde_json::to_value(&g[0]).unwrap(),
            json!({ "provider": "claude", "account": "key:claude", "models": ["opus"] })
        );
        assert_eq!(g[1].max_effort.as_deref(), Some("xhigh"));
        // Medium was asked for, but B has only low and xhigh.
        let p = picks.get_mut("codex").unwrap();
        p.effort = "medium".into();
        p.models = ["b".to_owned()].into();
        assert_eq!(grants(&h, &picks)[1].max_effort.as_deref(), Some("low"));
        // An account's own model list holds here too.
        picks.get_mut("codex").unwrap().account = "x0".into();
        assert!(grants(&h, &picks)[1].models.is_empty());
    }
}

//! Settings › Profile (user-profiles phases 1 and 2). This device's name on the host, its level,
//! the user it belongs to and its signing key; with profiles, an editable display name and email
//! (verified by a one-time code when the host can send mail) and linked identities such as
//! Discord. Saving the profile the first time creates the user. Nothing here is required.

use leptos::prelude::*;
use serde_json::{json, Map, Value};

use crate::components::{Button, ButtonKind, Ico};
use crate::state::config::{self, need, ns, s, Action};
use crate::state::profile;
use crate::views::settings::kit::*;
use crate::views::settings::pages::devices::{level_label, list_rpc};

/// The `current` device out of a `device.list` answer.
pub fn this_device(data: &Value) -> Option<Value> {
    data.get("devices")?
        .as_array()?
        .iter()
        .find(|d| d.get("current") == Some(&Value::Bool(true)))
        .cloned()
}

/// A profile identifier (email, discord, …).
#[derive(Clone, Debug, PartialEq)]
pub struct Ident {
    pub id: String,
    pub kind: String,
    pub value: String,
    pub display: Option<String>,
    pub state: String,
    pub link_code: Option<String>,
    pub attempts_left: Option<u64>,
}

impl Ident {
    fn of(v: &Value) -> Option<Self> {
        let opt = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .filter(|x| !x.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            id: opt("id")?,
            kind: opt("kind")?,
            value: s(v, "value"),
            display: opt("display"),
            state: s(v, "state"),
            link_code: opt("linkCode"),
            attempts_left: v.get("attemptsLeft").and_then(Value::as_u64),
        })
    }

    pub fn verified(&self) -> bool {
        self.state == "verified"
    }

    /// What the row shows: the display name, else the value, else "Waiting for link".
    pub fn label(&self) -> String {
        self.display
            .clone()
            .or_else(|| (!self.value.is_empty()).then(|| self.value.clone()))
            .unwrap_or_else(|| "Waiting for link".to_owned())
    }
}

pub fn identifiers(data: &Value) -> Vec<Ident> {
    data.get("identifiers")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Ident::of).collect())
        .unwrap_or_default()
}

/// The email identifier, if any: the one still to be confirmed comes first.
pub fn email_ident(data: &Value) -> Option<Ident> {
    identifiers(data).into_iter().find(|i| i.kind == "email")
}

/// Whether a plugin can verify `kind` on this host (`verifiers[].kinds`).
pub fn can_verify(data: &Value, kind: &str) -> bool {
    data.get("verifiers")
        .and_then(Value::as_array)
        .is_some_and(|vs| {
            vs.iter().any(|v| {
                v.get("kinds")
                    .and_then(Value::as_array)
                    .is_some_and(|k| k.iter().any(|k| k.as_str() == Some(kind)))
            })
        })
}

/// The `profile.update` fields that differ from the saved profile.
pub fn changed_fields(data: &Value, name: &str, email: &str, device: &str) -> Map<String, Value> {
    let mut out = Map::new();
    let saved_email = email_ident(data).map(|i| i.value).unwrap_or_default();
    for (key, now, was) in [
        ("displayName", name, s(data, "displayName")),
        ("email", email, saved_email),
        ("deviceName", device, s(data, "deviceName")),
    ] {
        if now.trim() != was {
            out.insert(key.to_owned(), Value::String(now.trim().to_owned()));
        }
    }
    out
}

/// The confirmed address a new one is about to replace.
pub fn email_in_use(data: &Value) -> Option<String> {
    let mut emails = identifiers(data).into_iter().filter(|i| i.kind == "email");
    let first = emails.next()?;
    emails
        .find(|e| e.verified() && !first.verified())
        .map(|e| e.value)
}

/// The line after saving, from `emailVerification`.
pub fn verification_note(v: &str) -> Option<&'static str> {
    match v {
        "sent" => Some("We sent a 6-digit code to your email."),
        "no_mailer" => Some("No mailer on this host: email stays unverified."),
        "rate_limited" => Some("Too many codes sent. Try again later."),
        "failed" => Some("Could not send the code. Ask the host owner to check Settings › Email."),
        _ => None,
    }
}

fn kind_label(kind: &str) -> String {
    match kind {
        "discord" => "Discord".to_owned(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

fn state_pill(verified: bool) -> impl IntoView {
    if verified {
        view! { <Pill text="Verified" tint="mint" /> }
    } else {
        view! { <Pill text="Unverified" tint="amber" /> }
    }
}

#[component]
pub fn Profile() -> impl IntoView {
    let key = crate::state::connection::signing_key()
        .map(|k| k.fingerprint())
        .unwrap_or_else(|| "—".to_owned());
    let supported = config::feature_untracked("userProfilesV2") == Some(true);
    if !supported {
        return Fallback(key).into_any();
    }
    let store = profile::get();
    store.refresh();
    let data = store.data;
    let devices = list_rpc();
    let form = FormState::new();
    view! {
        <Lede>"Sent to this host when you save. Each host gets it from your app; hosts never share it with each other. Everything here is optional."</Lede>
        {move || match data.get() {
            None => view! {
                <Section title="You">
                    {move || match store.error.get() {
                        Some(e) => view! {
                            <div class="set-status">
                                <span class="set-status-err">{format!("Couldn’t load your profile: {e}")}</span>
                                <Button label="Retry" on_press=Callback::new(move |_| {
                                    store.error.set(None);
                                    store.refresh();
                                }) />
                            </div>
                        }.into_any(),
                        None => view! { <Block><span class="set-row-hint">"Loading your profile…"</span></Block> }.into_any(),
                    }}
                </Section>
            }.into_any(),
            Some(d) => view! { <ProfileForm data=d form=form /> }.into_any(),
        }}
        <Section title="This device">
            <Item ico=Ico::KeyRound title="Signing key" sub="Created on this device; each host pins it the first time you connect" mono=true>
                <span class="set-row-hint t-mono">{key}</span>
            </Item>
            {move || data.get().map(|d| {
                let level = s(&d, "level");
                let user = s(&d, "displayName");
                let assigned = profile::user_id_of(&d).is_some();
                view! {
                    <Row label="Level" hint="What this device may do on this host">
                        <Pill text=level_label(&level).to_owned() />
                    </Row>
                    <Row label="User" hint="Devices start unassigned and work as before">
                        <span class="set-row-hint">{if assigned && !user.is_empty() { user } else if assigned { "Assigned".to_owned() } else { "Unassigned".to_owned() }}</span>
                    </Row>
                }
            })}
            <RpcStatus rpc=devices what="this device">
                {move || devices.data.get().as_ref().and_then(this_device).is_none().then(|| view! {
                    <Block><span class="set-row-hint">"This connection is not bound to a paired device."</span></Block>
                })}
            </RpcStatus>
        </Section>
    }
    .into_any()
}

/// Phase-1 page for hosts without profiles.
#[allow(non_snake_case)]
fn Fallback(key: String) -> impl IntoView {
    let local_name = crate::native::device_label();
    view! {
        <Lede>"Sent to this host when you pair or edit. Each host gets it from your app; hosts never share it with each other. Everything here is optional."</Lede>
        <Section title="You">
            <Row label="Display name" hint="Shown on your messages and in @mentions. Editing arrives with profiles; until then your device name is used">
                <span class="set-row-hint">{local_name}</span>
            </Row>
            <Row label="Email" hint="Optional. Verification arrives with profiles">
                <span class="set-row-hint">"Not set"</span>
            </Row>
        </Section>
        <Section title="This device">
            <Item ico=Ico::KeyRound title="Signing key" sub="Created on this device; each host pins it the first time you connect" mono=true>
                <span class="set-row-hint t-mono">{key}</span>
            </Item>
            <Block><span class="set-row-hint">"This host does not support user profiles yet. Update it to see your device here."</span></Block>
        </Section>
    }
}

/// Form state that outlives `ProfileForm` remounts.
#[derive(Clone, Copy)]
struct FormState {
    name: RwSignal<String>,
    mail: RwSignal<String>,
    device: RwSignal<String>,
    note: RwSignal<Option<String>>,
    base: StoredValue<Option<Value>>,
}

impl FormState {
    fn new() -> Self {
        FormState {
            name: RwSignal::new(String::new()),
            mail: RwSignal::new(String::new()),
            device: RwSignal::new(String::new()),
            note: RwSignal::new(None),
            base: StoredValue::new(None),
        }
    }
}

#[component]
fn ProfileForm(data: Value, form: FormState) -> impl IntoView {
    let store = profile::get();
    let saved = StoredValue::new(data.clone());
    let can_edit = s(&data, "level") != "viewer";
    let email = email_ident(&data);
    let FormState {
        name,
        mail,
        device,
        note,
        base,
    } = form;
    // The form is remounted on every profile push; keep the user's unsaved edits and the
    // last note, and only take the new values when nothing was being edited.
    let editing = base.with_value(|b| {
        b.as_ref().is_some_and(|b| {
            !changed_fields(
                b,
                &name.get_untracked(),
                &mail.get_untracked(),
                &device.get_untracked(),
            )
            .is_empty()
        })
    });
    if !editing {
        name.set(s(&data, "displayName"));
        mail.set(email.as_ref().map(|e| e.value.clone()).unwrap_or_default());
        device.set(s(&data, "deviceName"));
    }
    base.set_value(Some(data.clone()));
    let act = Action::new();
    let dirty = Memo::new(move |_| {
        !saved
            .with_value(|d| changed_fields(d, &name.get(), &mail.get(), &device.get()))
            .is_empty()
    });
    let save = Callback::new(move |_| {
        let fields = saved.with_value(|d| {
            changed_fields(
                d,
                &name.get_untracked(),
                &mail.get_untracked(),
                &device.get_untracked(),
            )
        });
        if fields.is_empty() {
            return;
        }
        act.run(
            "save",
            async move { ns(&need()?, "profile.update.request", Value::Object(fields)).await },
            move |v| {
                note.set(verification_note(&s(&v, "emailVerification")).map(str::to_owned));
                store.set(v);
            },
        );
    });
    let delivery = data.get("emailDelivery") == Some(&Value::Bool(true));
    let in_use = email_in_use(&data);
    let email_hint = match &email {
        Some(e) if e.verified() => "Verified. Used for one-time codes and notifications".to_owned(),
        Some(_) if in_use.is_some() => format!(
            "Unverified. {} stays in use until you confirm it",
            in_use.unwrap_or_default()
        ),
        Some(_) if !delivery => "No mailer on this host: email stays unverified".to_owned(),
        Some(_) => "Unverified. Send a code to confirm it".to_owned(),
        None => "Optional. Lets this host send you codes and notifications".to_owned(),
    };
    let pill = email
        .as_ref()
        .filter(|e| !e.value.is_empty())
        .map(|e| state_pill(e.verified()));
    let code_row = email
        .filter(|e| !e.verified() && delivery && !e.value.is_empty())
        .map(|e| view! { <EmailCode ident=e /> });
    view! {
        <Section title="You">
            <Row label="Display name" hint="Shown on your messages and in @mentions">
                <Input value=name placeholder="Your name" />
            </Row>
            <Row label="Email" hint=email_hint>
                {pill}
                <Input value=mail placeholder="you@example.com" />
            </Row>
            {code_row}
            <Row label="This device's name" hint="Shown on the device chip under your messages">
                <Input value=device placeholder=crate::native::device_label() />
            </Row>
            <Block>
                <div class="set-acts">
                    {move || note.get().map(|n| view! { <span class="set-row-hint">{n}</span> })}
                    <ErrorLine text=act.error />
                    <Button
                        kind=ButtonKind::Primary
                        label="Save"
                        disabled=Signal::derive(move || !can_edit || !dirty.get())
                        busy=Signal::derive(move || act.busy())
                        on_press=save
                    />
                </div>
            </Block>
            {(!can_edit).then(|| view! { <Note>"Viewer devices can't edit the profile. Ask an owner to raise this device."</Note> })}
        </Section>
        <Identities data=data />
    }
}

/// "Send code" and the 6-digit entry for an unverified email.
#[component]
fn EmailCode(ident: Ident) -> impl IntoView {
    let store = profile::get();
    let id = StoredValue::new(ident.id.clone());
    let code = RwSignal::new(String::new());
    let act = Action::new();
    let note = RwSignal::new(ident.attempts_left.map(|n| format!("{n} tries left")));
    let send = Callback::new(move |_| {
        act.run(
            "send",
            async move {
                ns(
                    &need()?,
                    "identifier.send_otp.request",
                    json!({ "identifierId": id.get_value() }),
                )
                .await
            },
            move |v| {
                note.set(Some(if v.get("sent") == Some(&Value::Bool(true)) {
                    "Code sent. It is valid for 10 minutes.".to_owned()
                } else {
                    "The host could not send a code.".to_owned()
                }))
            },
        );
    });
    let verify = Callback::new(move |_| {
        let c: String = code
            .get_untracked()
            .chars()
            .filter(char::is_ascii_digit)
            .collect();
        if c.len() != 6 {
            note.set(Some("Enter the 6-digit code.".to_owned()));
            return;
        }
        act.run(
            "verify",
            async move {
                ns(
                    &need()?,
                    "identifier.verify_otp.request",
                    json!({ "identifierId": id.get_value(), "code": c }),
                )
                .await
            },
            move |v| {
                if v.get("verified") == Some(&Value::Bool(true)) {
                    note.set(None);
                    store.refresh();
                } else {
                    let left = v.get("attemptsLeft").and_then(Value::as_u64).unwrap_or(0);
                    code.set(String::new());
                    note.set(Some(format!("Wrong code. {left} tries left.")));
                }
            },
        );
    });
    view! {
        <Row label="Verify email" hint=Signal::derive(move || note.get().unwrap_or_else(|| "We email a 6-digit code".to_owned()))>
            <Button label="Send code" busy=Signal::derive(move || act.pending.get() == Some("send")) on_press=send />
            <Input value=code placeholder="123456" mono=true on_enter=verify />
            <Button kind=ButtonKind::Primary label="Verify" busy=Signal::derive(move || act.pending.get() == Some("verify")) on_press=verify />
        </Row>
        <Block><ErrorLine text=act.error /></Block>
    }
}

/// Non-email identifiers, with Unlink and "Link Discord".
#[component]
fn Identities(data: Value) -> impl IntoView {
    let store = profile::get();
    let list: Vec<Ident> = identifiers(&data)
        .into_iter()
        .filter(|i| i.kind != "email")
        .collect();
    let discord = can_verify(&data, "discord");
    let has_discord = list.iter().any(|i| i.kind == "discord");
    let can_edit = s(&data, "level") != "viewer";
    let act = Action::new();
    let instruction = RwSignal::new(None::<String>);
    let link = Callback::new(move |_| {
        act.run(
            "link",
            async move {
                ns(
                    &need()?,
                    "identifier.add.request",
                    json!({ "kind": "discord" }),
                )
                .await
            },
            move |v| {
                instruction.set(
                    v.get("instruction")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                );
                store.refresh();
            },
        );
    });
    let empty = list.is_empty();
    view! {
        <Section title="Linked identities">
            {list.into_iter().map(|i| view! { <IdentLine ident=i can_edit=can_edit instruction=instruction /> }).collect_view()}
            {(empty && !discord).then(|| view! {
                <Block><span class="set-row-hint">"Nothing linked. Plugins that can verify an identity (Discord) add a Link button here."</span></Block>
            })}
            {(discord && !has_discord).then(|| view! {
                <Row label="Discord" hint="Lets the Frogg bot attribute your Discord messages to you">
                    <Button label="Link Discord" icon=Ico::Link2 disabled=!can_edit busy=Signal::derive(move || act.busy()) on_press=link />
                </Row>
            })}
            <Block><ErrorLine text=act.error /></Block>
        </Section>
    }
}

#[component]
fn IdentLine(ident: Ident, can_edit: bool, instruction: RwSignal<Option<String>>) -> impl IntoView {
    let store = profile::get();
    let act = Action::new();
    let id = StoredValue::new(ident.id.clone());
    let unlink = Callback::new(move |_| {
        act.run(
            "unlink",
            async move {
                ns(
                    &need()?,
                    "identifier.remove.request",
                    json!({ "identifierId": id.get_value() }),
                )
                .await
            },
            move |_| {
                instruction.set(None);
                store.refresh();
            },
        );
    });
    let pending = ident.link_code.clone().filter(|_| !ident.verified());
    let sub = match &pending {
        Some(code) => instruction.get_untracked().unwrap_or_else(|| {
            format!("Send !frogg link {code} in a channel of the Frogg Discord server (not a DM) to finish linking")
        }),
        None => kind_label(&ident.kind),
    };
    let ico = if ident.kind == "discord" {
        Ico::MessageSquare
    } else {
        Ico::Link2
    };
    view! {
        <Item ico=ico title=format!("{} · {}", kind_label(&ident.kind), ident.label()) sub=Signal::derive(move || act.error.get().unwrap_or_else(|| sub.clone()))>
            {pending.map(|c| view! { <span class="set-value t-mono">{c}</span> })}
            {state_pill(ident.verified())}
            {can_edit.then(|| view! {
                <Confirm label="Unlink" confirm="Unlink" on_confirm=unlink pending=Signal::derive(move || act.busy()) />
            })}
        </Item>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_current_device() {
        let data = json!({ "devices": [{ "id": "a" }, { "id": "b", "current": true }] });
        assert_eq!(this_device(&data).unwrap()["id"], "b");
        assert!(this_device(&json!({ "devices": [] })).is_none());
    }

    fn profile() -> Value {
        json!({
            "userId": "u_ada", "displayName": "Ada", "deviceName": "Desk", "level": "owner",
            "emailDelivery": false,
            "verifiers": [{ "pluginId": "frogg.discord", "kinds": ["discord"] }],
            "identifiers": [
                { "id": "i1", "kind": "email", "value": "ada@x.io", "display": null,
                  "state": "unverified", "attemptsLeft": 5 },
                { "id": "i2", "kind": "discord", "value": "", "display": null,
                  "state": "pending", "linkCode": "AB12" }
            ]
        })
    }

    #[test]
    fn reads_identifiers_and_verifiers() {
        let p = profile();
        let e = email_ident(&p).unwrap();
        assert_eq!(e.value, "ada@x.io");
        assert!(!e.verified());
        let d = &identifiers(&p)[1];
        assert_eq!(d.label(), "Waiting for link");
        assert_eq!(d.link_code.as_deref(), Some("AB12"));
        assert!(can_verify(&p, "discord"));
        assert!(!can_verify(&p, "github"));
        assert!(!can_verify(&json!({}), "discord"));
    }

    #[test]
    fn a_confirmed_email_is_named_while_its_replacement_waits() {
        let mut p = profile();
        assert_eq!(email_in_use(&p), None);
        p["identifiers"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "id": "i3", "kind": "email", "value": "old@x.io", "state": "verified" }));
        assert_eq!(email_ident(&p).unwrap().value, "ada@x.io");
        assert_eq!(email_in_use(&p).as_deref(), Some("old@x.io"));
    }

    #[test]
    fn sends_only_changed_fields() {
        let p = profile();
        assert!(changed_fields(&p, "Ada", "ada@x.io", "Desk").is_empty());
        let f = changed_fields(&p, " Ada L ", "ada@x.io", "Desk");
        assert_eq!(f.len(), 1);
        assert_eq!(f["displayName"], "Ada L");
        let f = changed_fields(&json!({}), "", "a@b.c", "");
        assert_eq!(f.len(), 1);
        assert_eq!(f["email"], "a@b.c");
    }

    #[test]
    fn verification_notes() {
        assert!(verification_note("no_mailer")
            .unwrap()
            .contains("No mailer"));
        assert!(verification_note("sent").is_some());
        assert!(verification_note("").is_none());
    }
}

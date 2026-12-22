//! Settings › Email (user-profiles phase 2, owners only): the SMTP server this host sends
//! one-time email codes and notifications through. The password is write-only: leave it blank to
//! keep the saved one, which the host does only for the same server, port, security and username.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Select, SelectOption};
use crate::state::config::{self, need, ns, s, Action};
use crate::views::settings::kit::*;

pub const SECURITY: &[(&str, &str)] = &[("tls", "TLS"), ("starttls", "STARTTLS"), ("none", "None")];

/// The `email.config.set` request from the form; an empty password is omitted (keep).
pub fn set_fields(
    host: &str,
    port: &str,
    security: &str,
    username: &str,
    password: &str,
    from: &str,
) -> Result<Value, String> {
    let port: u16 = port
        .trim()
        .parse()
        .map_err(|_| "Port must be a number from 1 to 65535.".to_owned())?;
    if host.trim().is_empty() {
        return Err("Enter the SMTP host.".to_owned());
    }
    let mut v = json!({
        "host": host.trim(), "port": port, "security": security,
        "username": username.trim(), "from": from.trim(),
    });
    if !password.is_empty() {
        v["password"] = Value::String(password.to_owned());
    }
    Ok(v)
}

/// Owners on a host with profiles.
pub fn available() -> bool {
    config::feature_untracked("userProfilesV2") == Some(true) && config::is_owner()
}

#[component]
pub fn Email() -> impl IntoView {
    if !available() {
        return view! { <Note>"Only host owners can set up email, on a host with user profiles."</Note> }.into_any();
    }
    let rpc = config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "email.config.get.request", json!({})).await },
        Signal::derive(|| true),
        None,
    );
    view! {
        <Lede>"The mail server this host sends one-time codes and notifications through. Without it, emails stay unverified."</Lede>
        <RpcStatus rpc=rpc what="email settings">
            {move || rpc.data.get().map(|d| view! { <EmailForm data=d on_saved=Callback::new(move |v: Value| rpc.data.set(Some(v))) /> })}
        </RpcStatus>
    }
    .into_any()
}

#[component]
fn EmailForm(data: Value, on_saved: Callback<Value>) -> impl IntoView {
    let host = RwSignal::new(s(&data, "host"));
    let port = RwSignal::new(
        data.get("port")
            .and_then(Value::as_u64)
            .map(|p| p.to_string())
            .unwrap_or_else(|| "587".to_owned()),
    );
    let sec = {
        let v = s(&data, "security");
        RwSignal::new(if v.is_empty() {
            "starttls".to_owned()
        } else {
            v
        })
    };
    let user = RwSignal::new(s(&data, "username"));
    let pass = RwSignal::new(String::new());
    let from = RwSignal::new(s(&data, "from"));
    let to = RwSignal::new(String::new());
    let has_password = data.get("hasPassword") == Some(&Value::Bool(true));
    let configured = data.get("configured") == Some(&Value::Bool(true));
    let act = Action::new();
    let saving = Action::new();
    let note = RwSignal::new(None::<String>);
    let save = Callback::new(move |_| {
        let fields = set_fields(
            &host.get_untracked(),
            &port.get_untracked(),
            &sec.get_untracked(),
            &user.get_untracked(),
            &pass.get_untracked(),
            &from.get_untracked(),
        );
        let fields = match fields {
            Ok(f) => f,
            Err(e) => return saving.error.set(Some(e)),
        };
        saving.run(
            "save",
            async move { ns(&need()?, "email.config.set.request", fields).await },
            move |v| {
                pass.set(String::new());
                note.set(Some("Saved.".to_owned()));
                on_saved.run(v);
            },
        );
    });
    let test = Callback::new(move |_| {
        let addr = to.get_untracked().trim().to_owned();
        if addr.is_empty() {
            return act
                .error
                .set(Some("Enter an address to send the test to.".to_owned()));
        }
        act.run(
            "test",
            async move { ns(&need()?, "email.config.test.request", json!({ "to": addr })).await },
            move |v| {
                note.set(Some(if v.get("sent") == Some(&Value::Bool(true)) {
                    "Test email sent.".to_owned()
                } else {
                    "The host could not send the test email.".to_owned()
                }))
            },
        );
    });
    let options: Vec<SelectOption> = SECURITY
        .iter()
        .map(|(v, l)| SelectOption::new(*v, *l))
        .collect();
    view! {
        <Section title="SMTP server">
            <Row label="Status">
                {if configured { view! { <Pill text="Configured" tint="mint" /> } } else { view! { <Pill text="Not set up" tint="amber" /> } }}
            </Row>
            <Row label="Host" hint="For example smtp.example.com">
                <Input value=host placeholder="smtp.example.com" mono=true />
            </Row>
            <Row label="Port" hint="587 for STARTTLS, 465 for TLS">
                <Input value=port placeholder="587" mono=true />
            </Row>
            <Row label="Security">
                <Select options=options value=sec on_change=Callback::new(move |v: String| sec.set(v)) chip=true />
            </Row>
            <Row label="Username">
                <Input value=user placeholder="Optional" mono=true />
            </Row>
            <Row label="Password" hint=if has_password { "Saved. Leave blank to keep it. Enter it again when you change the server or username" } else { "Not set" }>
                <Input value=pass password=true placeholder=if has_password { "••••••••" } else { "" } />
            </Row>
            <Row label="From" hint="The sender address on codes and notifications">
                <Input value=from placeholder="Frogg <frogg@example.com>" />
            </Row>
            <Block>
                <div class="set-acts">
                    <Button kind=ButtonKind::Primary label="Save" busy=Signal::derive(move || saving.busy()) on_press=save />
                    <ErrorLine text=saving.error />
                </div>
            </Block>
        </Section>
        <Section title="Test">
            <Row label="Send a test email" hint="Uses the saved settings">
                <Input value=to placeholder="you@example.com" on_enter=test />
                <Button label="Send test" busy=Signal::derive(move || act.pending.get() == Some("test")) on_press=test />
            </Row>
            <Block>
                {move || note.get().map(|n| view! { <span class="set-row-hint">{n}</span> })}
                <ErrorLine text=act.error />
            </Block>
        </Section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_set_request() {
        let v = set_fields(" smtp.x ", "465", "tls", "u", "", "a@x").unwrap();
        assert_eq!(v["port"], 465);
        assert_eq!(v["host"], "smtp.x");
        assert!(v.get("password").is_none());
        let v = set_fields("h", "25", "none", "", "pw", "").unwrap();
        assert_eq!(v["password"], "pw");
        assert!(set_fields("h", "x", "tls", "", "", "").is_err());
        assert!(set_fields("", "25", "tls", "", "", "").is_err());
    }
}

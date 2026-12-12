//! "Claude connector": let Claude (claude.ai, Claude Desktop, Claude Duet) reach this host as a
//! remote MCP server. Switch it on, copy the URL, approve connection requests by their code, and
//! revoke connected clients. Approving here is the OAuth consent step (`daemon.connector.*`).

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Ico};
use crate::state::config::{self, need, ns, s, Action};
use crate::views::settings::kit::*;

fn scopes(v: &Value) -> Vec<String> {
    v.get("scopes")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// "Read only" or "Read and operate" for a scope list.
pub fn scope_label(scopes: &[String]) -> &'static str {
    if scopes.iter().any(|s| s == "operate") {
        "Read and operate"
    } else {
        "Read only"
    }
}

#[component]
pub fn ClaudeConnector() -> impl IntoView {
    let supported = config::feature_untracked("claudeConnector");
    // Polls so a connection request started in the browser shows up without a reload.
    let rpc = config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "daemon.connector.get_status.request", json!({})).await },
        Signal::derive(move || supported == Some(true)),
        Some(3000),
    );
    if supported != Some(true) {
        return view! {
            <span class="set-muted">"This daemon does not have the Claude connector yet. Update it first."</span>
        }
        .into_any();
    }
    let status = Memo::new(move |_| {
        rpc.data
            .get()
            .and_then(|d| d.get("status").cloned())
            .filter(Value::is_object)
    });
    let act = Action::new();
    let update = move |key: &'static str, change: Value| {
        act.run(
            key,
            async move {
                ns(
                    &need()?,
                    "daemon.connector.update.request",
                    json!({ "change": change }),
                )
                .await
            },
            move |_| rpc.reload(),
        );
    };
    let busy = Signal::derive(move || act.busy());
    let enabled = Signal::derive(move || {
        status
            .get()
            .is_some_and(|st| st.get("enabled") == Some(&Value::Bool(true)))
    });
    let url = Signal::derive(move || {
        status
            .get()
            .map(|st| s(&st, "url"))
            .filter(|u| !u.is_empty())
            .unwrap_or_else(|| "Turn on the relay to get a public URL".to_owned())
    });
    view! {
        <Lede>
            "Add Frogg to Claude as a custom connector. Claude can then see your agents, approvals and to-dos, and with operate access start agents and answer approvals."
        </Lede>
        <Section title="Connector">
            <RpcStatus rpc=rpc what="connector status">
                <Row label="Allow Claude to connect" hint="Turning it off disconnects every client">
                    <Toggle
                        value=enabled
                        disabled=busy
                        on_change=Callback::new(move |v: bool| update("enable", json!({ "action": "set_enabled", "enabled": v })))
                        label="Allow Claude to connect"
                    />
                </Row>
                <Row label="Connector URL" hint="Paste into Claude: Settings → Connectors → Add custom connector">
                    <Value text=url />
                </Row>
                <ErrorLine text=act.error />
            </RpcStatus>
        </Section>
        <Section title="Connection requests">
            {move || {
                let pending = status
                    .get()
                    .and_then(|st| st.get("pendingConsents").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                if pending.is_empty() {
                    return view! { <Note>"None waiting. Requests appear here when you add the connector in Claude."</Note> }.into_any();
                }
                pending
                    .into_iter()
                    .map(|c| {
                        let id = StoredValue::new(s(&c, "consentId"));
                        let sc = scopes(&c);
                        let operate = sc.iter().any(|x| x == "operate");
                        let sub = format!("Code {} · asks for {}", s(&c, "userCode"), scope_label(&sc).to_lowercase());
                        view! {
                            <Item ico=Ico::Link2 title=s(&c, "clientName") sub=sub>
                                <Button label="Deny" disabled=busy on_press=Callback::new(move |_| update("consent", json!({ "action": "respond_consent", "consentId": id.get_value(), "approve": false }))) />
                                {operate.then(|| view! {
                                    <Button label="Read only" disabled=busy on_press=Callback::new(move |_| update("consent", json!({ "action": "respond_consent", "consentId": id.get_value(), "approve": true, "scopes": ["read"] }))) />
                                })}
                                <Button kind=ButtonKind::Primary label="Approve" disabled=busy on_press=Callback::new(move |_| update("consent", json!({ "action": "respond_consent", "consentId": id.get_value(), "approve": true }))) />
                            </Item>
                        }
                    })
                    .collect_view()
                    .into_any()
            }}
            <Note>"Only approve a code you can see in your own browser."</Note>
        </Section>
        <Section title="Connected clients">
            {move || {
                let clients = status
                    .get()
                    .and_then(|st| st.get("clients").and_then(Value::as_array).cloned())
                    .unwrap_or_default();
                if clients.is_empty() {
                    return view! { <Note>"No clients connected."</Note> }.into_any();
                }
                clients
                    .into_iter()
                    .map(|c| {
                        let id = StoredValue::new(s(&c, "grantId"));
                        let sub = scope_label(&scopes(&c)).to_owned();
                        view! {
                            <Item ico=Ico::Link2 title=s(&c, "clientName") sub=sub>
                                <Button kind=ButtonKind::Danger label="Revoke" disabled=busy on_press=Callback::new(move |_| update("revoke", json!({ "action": "revoke_client", "grantId": id.get_value() }))) />
                            </Item>
                        }
                    })
                    .collect_view()
                    .into_any()
            }}
        </Section>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_scopes() {
        assert_eq!(scope_label(&["read".into()]), "Read only");
        assert_eq!(
            scope_label(&["read".into(), "operate".into()]),
            "Read and operate"
        );
        assert_eq!(
            scopes(&json!({ "scopes": ["read"] })),
            vec!["read".to_owned()]
        );
    }
}

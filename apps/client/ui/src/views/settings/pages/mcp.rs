//! Agents › Connectors: the MCP servers attached to each provider account (`provider.mcp.*`).
//! Claude accounts only for now; the daemon reads and writes each account's `.claude.json`.

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Button, ButtonKind, Seg};
use crate::state::config::{self, need, ns, s, Action};
use crate::views::settings::kit::*;

/// Well-known remote MCP servers offered under "Add a connector": (name, title, blurb, url).
pub const KNOWN: &[(&str, &str, &str, &str)] = &[
    (
        "github",
        "GitHub",
        "Issues, PRs, repos",
        "https://api.githubcopilot.com/mcp/",
    ),
    (
        "linear",
        "Linear",
        "Issues, projects, cycles",
        "https://mcp.linear.app/mcp",
    ),
    (
        "notion",
        "Notion",
        "Pages, databases, search",
        "https://mcp.notion.com/mcp",
    ),
    (
        "sentry",
        "Sentry",
        "Errors, issues, releases",
        "https://mcp.sentry.dev/mcp",
    ),
];

/// Two-letter tile text: the capitals of a CamelCase name (`GitHub` → `Gh`), else its first two
/// letters (`shopify` → `Sh`).
pub fn tile(name: &str) -> String {
    let caps: Vec<char> = name.chars().filter(char::is_ascii_uppercase).collect();
    let src: Vec<char> = if caps.len() >= 2 {
        caps
    } else {
        name.chars().filter(|c| c.is_alphanumeric()).collect()
    };
    let mut c = src.into_iter();
    match (c.next(), c.next()) {
        (Some(a), Some(b)) => format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_lowercase()),
        (Some(a), None) => a.to_ascii_uppercase().to_string(),
        _ => "+".into(),
    }
}

/// The pill text and tint for a server status.
pub fn status_pill(status: &str) -> (&'static str, &'static str) {
    match status {
        "connected" => ("connected", "mint"),
        "needs_auth" => ("sign in", "amber"),
        _ => ("configured", "muted"),
    }
}

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

#[component]
pub fn Connectors() -> impl IntoView {
    let supported = config::feature_untracked("providerMcpServers");
    let rpc = config::use_rpc(
        |c: DaemonClient| async move { ns(&c, "provider.mcp.list.request", json!({})).await },
        Signal::derive(move || supported == Some(true)),
        None,
    );
    if supported != Some(true) {
        return view! { <Note>"This daemon can't manage connectors yet. Update it first."</Note> }
            .into_any();
    }
    // Mutations answer with the fresh list; keep it rather than refetching.
    let latest = RwSignal::new(None::<Value>);
    let data = Memo::new(move |_| latest.get().or_else(|| rpc.data.get()));
    let accounts = Memo::new(move |_| data.get().map(|d| arr(&d, "accounts")).unwrap_or_default());
    let picked = RwSignal::new(String::new());
    let current = Memo::new(move |_| {
        let list = accounts.get();
        let id = picked.get();
        list.iter()
            .find(|a| s(a, "accountId") == id)
            .or(list.first())
            .cloned()
    });
    let act = Action::new();
    let busy = Signal::derive(move || act.busy());
    let send = move |key: &'static str, req: &'static str, mut fields: Value| {
        let account = current
            .get_untracked()
            .map(|a| s(&a, "accountId"))
            .unwrap_or_default();
        fields["accountId"] = json!(account);
        act.run(
            key,
            async move { ns(&need()?, req, fields).await },
            move |v| latest.set(Some(v)),
        );
    };
    let add = move |name: String, server: Value| {
        send(
            "add",
            "provider.mcp.add.request",
            json!({ "name": name, "server": server }),
        )
    };
    let title = move || {
        current
            .get()
            .map(|a| format!("Connected to {} · {}", s(&a, "provider"), s(&a, "name")))
            .unwrap_or_else(|| "Connected".into())
    };
    view! {
        <Lede>"MCP servers each account's agents can use. Changes apply to new sessions."</Lede>
        <RpcStatus rpc=rpc what="connectors">
            <div class="chips mk-tabs">
                {move || accounts.get().into_iter().map(|a| {
                    let id = s(&a, "accountId");
                    let on_id = id.clone();
                    view! {
                        <button
                            class="choice t-mono"
                            class:on=move || current.get().is_some_and(|c| s(&c, "accountId") == on_id)
                            on:click=move |_| picked.set(id.clone())
                        >
                            {format!("{} · {}", s(&a, "provider"), s(&a, "name"))}
                        </button>
                    }
                }).collect_view()}
            </div>
            {move || view! { <Section title=title()>
                {move || {
                    let servers = current.get().map(|a| arr(&a, "servers")).unwrap_or_default();
                    if servers.is_empty() {
                        return view! { <Note>"No connectors on this account yet."</Note> }.into_any();
                    }
                    servers.into_iter().map(|sv| {
                        let name = s(&sv, "name");
                        let target = if s(&sv, "transport") == "stdio" {
                            let args: Vec<String> = arr(&sv, "args").iter().filter_map(|a| a.as_str().map(str::to_owned)).collect();
                            format!("{} {}", s(&sv, "command"), args.join(" "))
                        } else {
                            s(&sv, "url")
                        };
                        let (label, tint) = status_pill(&s(&sv, "status"));
                        let n = StoredValue::new(name.clone());
                        view! {
                            <div class="set-item">
                                <span class="mk-tile t-mono">{tile(&name)}</span>
                                <div class="set-item-text">
                                    <span class="set-item-t">{name.clone()}</span>
                                    <span class="set-item-sub t-mono">{format!("{} · {}", s(&sv, "transport"), target.trim())}</span>
                                </div>
                                <div class="set-acts">
                                    <Pill text=label.to_owned() tint=tint.to_owned() />
                                    <Confirm label="Remove" confirm="Remove" disabled=busy
                                        on_confirm=Callback::new(move |_| send("remove", "provider.mcp.remove.request", json!({ "name": n.get_value() }))) />
                                </div>
                            </div>
                        }
                    }).collect_view().into_any()
                }}
            </Section> }}
            <Section title="Add a connector">
                {move || {
                    let have: Vec<String> = current.get().map(|a| arr(&a, "servers").iter().map(|x| s(x, "name")).collect()).unwrap_or_default();
                    KNOWN.iter().filter(|k| !have.iter().any(|h| h == k.0)).map(|(id, title, blurb, url)| {
                        let (id, url) = (*id, *url);
                        view! {
                            <div class="set-item">
                                <span class="mk-tile t-mono">{tile(title)}</span>
                                <div class="set-item-text">
                                    <span class="set-item-t">{*title}</span>
                                    <span class="set-item-sub">{*blurb}</span>
                                </div>
                                <div class="set-acts">
                                    <Button kind=ButtonKind::Primary label="Connect" disabled=busy
                                        on_press=Callback::new(move |_| add(id.into(), json!({ "type": "http", "url": url }))) />
                                </div>
                            </div>
                        }
                    }).collect_view()
                }}
                <CustomServer busy=busy on_add=Callback::new(move |(n, v): (String, Value)| add(n, v)) />
                <ErrorLine text=act.error />
            </Section>
            <Note>"Remote servers that need a sign-in finish it the first time an agent uses them (/mcp in Claude)."</Note>
        </RpcStatus>
    }
    .into_any()
}

/// The server config for the custom form: a URL, or a command line split as a shell would.
pub fn custom_server(kind: &str, target: &str) -> Value {
    if kind == "stdio" {
        let mut parts = crate::views::chat::origin::shell_words(target).into_iter();
        let command = parts.next().unwrap_or_default();
        json!({ "type": "stdio", "command": command, "args": parts.collect::<Vec<_>>() })
    } else {
        json!({ "type": kind, "url": target.trim() })
    }
}

#[component]
fn CustomServer(busy: Signal<bool>, on_add: Callback<(String, Value)>) -> impl IntoView {
    let open = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let kind = RwSignal::new("http".to_owned());
    let target = RwSignal::new(String::new());
    let submit = move || {
        on_add.run((
            name.get_untracked(),
            custom_server(&kind.get_untracked(), &target.get_untracked()),
        ));
        open.set(false);
        name.set(String::new());
        target.set(String::new());
    };
    view! {
        <div class="set-item">
            <span class="mk-tile t-mono">"+"</span>
            <div class="set-item-text">
                <span class="set-item-t">"Custom MCP server"</span>
                <span class="set-item-sub">"URL or command, per account"</span>
            </div>
            <div class="set-acts">
                <Show when=move || !open.get()>
                    <Button label="Add…" disabled=busy on_press=Callback::new(move |_| open.set(true)) />
                </Show>
            </div>
        </div>
        <Show when=move || open.get()>
            <Block>
                <Seg
                    options=opts(&[("http", "HTTP"), ("sse", "SSE"), ("stdio", "Command")])
                    value=kind
                    on_change=Callback::new(move |v: String| kind.set(v))
                />
                <Input value=name placeholder="name, e.g. my-server" mono=true />
                <Input
                    value=target
                    mono=true
                    grow=true
                    placeholder="https://example.com/mcp  or  npx -y @scope/server"
                    on_enter=Callback::new(move |_| submit())
                />
                <Acts>
                    <Button label="Cancel" on_press=Callback::new(move |_| open.set(false)) />
                    <Button kind=ButtonKind::Primary label="Add" disabled=busy on_press=Callback::new(move |_| submit()) />
                </Acts>
            </Block>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_and_custom_configs() {
        assert_eq!(tile("GitHub"), "Gh");
        assert_eq!(tile("shopify"), "Sh");
        assert_eq!(tile("s"), "S");
        assert_eq!(
            custom_server("stdio", "npx -y fs")["args"],
            json!(["-y", "fs"])
        );
        assert_eq!(
            custom_server("stdio", r#"C:\tools\fs.exe --root "/my docs" 'a b'"#),
            json!({ "type": "stdio", "command": r"C:\tools\fs.exe", "args": ["--root", "/my docs", "a b"] })
        );
        assert_eq!(
            custom_server("http", " https://x/mcp ")["url"],
            "https://x/mcp"
        );
        assert_eq!(status_pill("needs_auth").1, "amber");
    }
}

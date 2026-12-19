//! Project › Marketplace: Claude Code plugin marketplaces for the picked project, their plugins,
//! agents and skills, and which are installed here (`project.marketplace.*`, written to the
//! project's `.claude/settings.json`).

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use serde_json::{json, Value};

use super::mcp::tile;
use super::project::current_project;
use crate::components::{Button, ButtonKind};
use crate::state::config::{self, need, ns, s, Action};
use crate::views::settings::kit::*;

fn arr(v: &Value, k: &str) -> Vec<Value> {
    v.get(k)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Whether a plugin matches the marketplace filter ("" = all) and the search text.
pub fn matches(p: &Value, market: &str, query: &str) -> bool {
    if !market.is_empty() && s(p, "marketplace") != market {
        return false;
    }
    let q = query.trim().to_lowercase();
    q.is_empty()
        || ["name", "description", "kind"]
            .iter()
            .any(|k| s(p, k).to_lowercase().contains(&q))
}

#[component]
pub fn Marketplace() -> impl IntoView {
    let supported = config::feature_untracked("projectMarketplace");
    let root = Memo::new(move |_| current_project().map(|p| p.2).unwrap_or_default());
    let rpc = config::use_rpc(
        move |c: DaemonClient| {
            let cwd = root.get_untracked();
            async move {
                ns(
                    &c,
                    "project.marketplace.list.request",
                    json!({ "cwd": cwd }),
                )
                .await
            }
        },
        Signal::derive(move || supported == Some(true) && !root.get().is_empty()),
        None,
    );
    if supported != Some(true) {
        return view! { <Note>"This daemon has no marketplace support yet. Update it first."</Note> }
            .into_any();
    }
    let latest = RwSignal::new(None::<Value>);
    Effect::new(move |prev: Option<String>| {
        let r = root.get();
        if prev.is_some_and(|p| p != r) {
            latest.set(None);
            rpc.reload();
        }
        r
    });
    let data = Memo::new(move |_| latest.get().or_else(|| rpc.data.get()));
    let market = RwSignal::new(String::new());
    let query = RwSignal::new(String::new());
    let adding = RwSignal::new(false);
    let source = RwSignal::new(String::new());
    let act = Action::new();
    let busy = Signal::derive(move || act.busy());
    let send = move |key: &'static str, req: &'static str, mut fields: Value| {
        fields["cwd"] = json!(root.get_untracked());
        act.run(
            key,
            async move { ns(&need()?, req, fields).await },
            move |v| latest.set(Some(v)),
        );
    };
    let set = move |id: String, installed: bool| {
        send(
            "set",
            "project.marketplace.set_installed.request",
            json!({ "pluginId": id, "installed": installed }),
        )
    };
    let add = move || {
        send(
            "add",
            "project.marketplace.add.request",
            json!({ "source": source.get_untracked() }),
        );
        adding.set(false);
        source.set(String::new());
    };
    let shown = move |installed: bool| {
        let (m, q) = (market.get(), query.get());
        data.get()
            .map(|d| arr(&d, "plugins"))
            .unwrap_or_default()
            .into_iter()
            .filter(|p| (p["installed"] == true) == installed && matches(p, &m, &q))
            .collect::<Vec<_>>()
    };
    let grid = move |installed: bool| {
        let list = shown(installed);
        if list.is_empty() {
            let msg = if installed {
                "Nothing installed in this project."
            } else {
                "No plugins match."
            };
            return view! { <Note>{msg}</Note> }.into_any();
        }
        view! {
            <div class="mk-grid">
                {list.into_iter().map(|p| {
                    let id = StoredValue::new(s(&p, "id"));
                    let foot = match p["version"].as_str() {
                        Some(v) => format!("{} · v{v}", s(&p, "marketplace")),
                        None => s(&p, "marketplace"),
                    };
                    view! {
                        <div class="mk-card">
                            <div class="mk-card-head">
                                <span class="mk-tile t-mono">{tile(&s(&p, "name"))}</span>
                                <span class="mk-card-t">{s(&p, "name")}</span>
                                <Pill text=s(&p, "kind") />
                            </div>
                            <span class="mk-card-d">{p["description"].as_str().unwrap_or("").to_owned()}</span>
                            <div class="mk-card-foot">
                                <span class="t-mono set-muted">{foot}</span>
                                {if installed {
                                    view! { <Button label="Remove" disabled=busy on_press=Callback::new(move |_| set(id.get_value(), false)) /> }.into_any()
                                } else {
                                    view! { <Button kind=ButtonKind::Primary label="Install" disabled=busy on_press=Callback::new(move |_| set(id.get_value(), true)) /> }.into_any()
                                }}
                            </div>
                        </div>
                    }
                }).collect_view()}
            </div>
        }
        .into_any()
    };
    view! {
        <Lede>"Claude Code plugins, agents and skills for this project. Installing writes the project's .claude/settings.json; Claude fetches it on the next session."</Lede>
        <RpcStatus rpc=rpc what="marketplaces">
            <div class="mk-bar">
                <div class="chips mk-tabs">
                    <button class="choice t-mono" class:on=move || market.get().is_empty() on:click=move |_| market.set(String::new())>"All"</button>
                    {move || data.get().map(|d| arr(&d, "marketplaces")).unwrap_or_default().into_iter().map(|m| {
                        let name = s(&m, "name");
                        let on_name = name.clone();
                        let label = if m["available"] == true { name.clone() } else { format!("{name} (not fetched)") };
                        view! {
                            <button class="choice t-mono" class:on=move || market.get() == on_name
                                title=s(&m, "source") on:click=move |_| market.set(name.clone())>{label}</button>
                        }
                    }).collect_view()}
                    <button class="choice t-mono" on:click=move |_| adding.update(|a| *a = !*a)>"+ Add marketplace"</button>
                </div>
                <Input value=query placeholder="Search plugins, agents, skills" />
            </div>
            <Show when=move || adding.get()>
                <Block>
                    <Input value=source mono=true grow=true placeholder="owner/repo, git URL or ./path"
                        on_enter=Callback::new(move |_| add()) />
                    <Acts>
                        <Button label="Cancel" on_press=Callback::new(move |_| adding.set(false)) />
                        <Button kind=ButtonKind::Primary label="Add" disabled=busy on_press=Callback::new(move |_| add()) />
                    </Acts>
                </Block>
            </Show>
            <ErrorLine text=act.error />
            <Section title="Installed in this project">{move || grid(true)}</Section>
            <Section title="Available">{move || grid(false)}</Section>
        </RpcStatus>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_by_market_and_text() {
        let p = json!({ "name": "pr-triage", "marketplace": "claude", "description": "Labels PRs", "kind": "agent" });
        assert!(matches(&p, "", ""));
        assert!(matches(&p, "claude", "labels"));
        assert!(!matches(&p, "acme", ""));
        assert!(!matches(&p, "", "figma"));
    }
}

//! Settings › Usage by user (user-profiles phase 4).
//!
//! Usage goes to whoever sent the last message, from the moment it lands. Sessions
//! with input from several people book into a shared bucket, drawn hatched in a
//! different colour. Owners also set each person's monthly quota and default account,
//! and may restrict a provider account to chosen people (white-label deployments).
//! Everyone else sees their own row and may pick their own default account.

use leptos::prelude::*;
use serde_json::{json, Value};

use crate::components::{Select, SelectOption};
use crate::state::config::{self, need, ns, s, Action};
use crate::views::settings::kit::*;

pub fn usd(v: f64) -> String {
    if v >= 100.0 {
        format!("${v:.0}")
    } else {
        format!("${v:.2}")
    }
}

pub fn f(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0)
}

/// Bar widths in percent of the largest total: (own, shared).
pub fn bar_widths(row: &Value, max: f64) -> (f64, f64) {
    if max <= 0.0 {
        return (0.0, 0.0);
    }
    (
        f(row, "ownUsd") / max * 100.0,
        f(row, "sharedUsd") / max * 100.0,
    )
}

/// "42k tokens without a price": spend a quota cannot count.
pub fn unpriced(row: &Value) -> Option<String> {
    let n = f(row, "unpricedTokens");
    let short = match n {
        n if n >= 1e6 => format!("{:.1}M", n / 1e6),
        n if n >= 1e3 => format!("{:.0}k", n / 1e3),
        n => format!("{n:.0}"),
    };
    (n > 0.0).then(|| format!("{short} tokens without a price"))
}

/// The line under a person's name: shared spend, quota and what has no price.
pub fn usage_sub(row: &Value) -> String {
    let mut parts = Vec::new();
    let shared = f(row, "sharedUsd");
    if shared > 0.0 {
        parts.push(format!("{} shared", usd(shared)));
    }
    if let Some(q) = row.get("quotaUsd").and_then(Value::as_f64) {
        let spent = f(row, "ownUsd") + shared;
        if q > 0.0 {
            parts.push(format!("{}% of {}", ((spent / q) * 100.0).round(), usd(q)));
        } else {
            parts.push("quota $0".into());
        }
    }
    parts.extend(unpriced(row));
    if row.get("userId").is_none_or(Value::is_null) {
        parts.push("unassigned device".into());
    }
    parts.join(" · ")
}

/// The providers that get a default-account picker: every one with an account or a saved default,
/// in the order the accounts are listed.
pub fn default_providers(accounts: &[Value], defaults: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let saved = defaults
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys().cloned());
    for p in accounts.iter().map(|a| s(a, "provider")).chain(saved) {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

/// The `defaultAccounts` patch for one provider; the host leaves the others as they are.
pub fn default_patch(provider: &str, account: &str) -> Value {
    let v = if account.is_empty() {
        Value::Null
    } else {
        json!(account)
    };
    json!({ provider: v })
}

#[component]
pub fn PeopleUsage() -> impl IntoView {
    if config::feature_untracked("userProfilesV4") != Some(true) {
        return view! { <Note>"This daemon does not track usage per person yet. Update it to see this page."</Note> }.into_any();
    }
    let owner = config::is_owner();
    let usage = config::use_rpc(
        |c| async move { ns(&c, "usage.by_user.request", json!({})).await },
        Signal::derive(|| true),
        Some(60_000),
    );
    let policies = config::use_rpc(
        |c| async move { ns(&c, "user.policy.list.request", json!({})).await },
        Signal::derive(|| true),
        None,
    );
    let accounts = config::use_rpc(
        |c| async move { ns(&c, "provider.account.list.request", json!({})).await },
        Signal::derive(|| true),
        None,
    );
    let access = config::use_rpc(
        move |c| async move {
            if owner {
                ns(&c, "account.access.list.request", json!({})).await
            } else {
                Ok(json!({ "access": {} }))
            }
        },
        Signal::derive(|| true),
        None,
    );
    let act = Action::new();
    let account_list = move || -> Vec<Value> {
        accounts
            .data
            .get()
            .and_then(|d| d.get("accounts").and_then(Value::as_array).cloned())
            .unwrap_or_default()
    };
    view! {
        <Lede>"Usage goes to whoever sent the last message, from the moment it lands. Sessions where several people sent input count as shared."</Lede>
        <Section title="This month">
            <RpcStatus rpc=usage what="usage">
                {move || {
                    let d = usage.data.get().unwrap_or_default();
                    let rows = d.get("users").and_then(Value::as_array).cloned().unwrap_or_default();
                    if rows.is_empty() {
                        return view! { <Note>"No usage booked to anyone yet this month. Devices with no person show under their own name."</Note> }.into_any();
                    }
                    let max = rows.iter().map(|r| f(r, "ownUsd") + f(r, "sharedUsd")).fold(0.0, f64::max);
                    view! {
                        <div class="uu-legend t-label">
                            <span class="uu-key uu-own"></span>"Own sessions"
                            <span class="uu-key uu-shared"></span>"Shared sessions"
                        </div>
                        {rows.into_iter().map(|r| {
                            let (own, shared) = bar_widths(&r, max);
                            let total = usd(f(&r, "ownUsd") + f(&r, "sharedUsd"));
                            view! {
                                <Item title=s(&r, "name") sub=usage_sub(&r)>
                                    <span class="uu-bar" title=total.clone()>
                                        <span class="uu-own" style=format!("width:{own}%")></span>
                                        <span class="uu-shared" style=format!("width:{shared}%")></span>
                                    </span>
                                    <span class="t-mono">{total}</span>
                                </Item>
                            }
                        }).collect_view()}
                    }.into_any()
                }}
            </RpcStatus>
        </Section>
        <Section title=if owner { "Quotas and default accounts" } else { "Your default account" }>
            {owner.then(|| view! { <Note>"A quota is one amount for a person, over all their devices. A device that belongs to nobody has no quota."</Note> })}
            <RpcStatus rpc=policies what="people">
                {move || {
                    let list = policies.data.get().and_then(|d| d.get("policies").and_then(Value::as_array).cloned()).unwrap_or_default();
                    if list.is_empty() {
                        return view! { <Note>"Nobody has a profile yet. Quotas and default accounts apply once people are set up in Settings › Profile."</Note> }.into_any();
                    }
                    let accts = account_list();
                    list.into_iter().map(|p| {
                        let user = StoredValue::new(s(&p, "userId"));
                        let quota = p.get("quotaUsd").and_then(Value::as_f64);
                        let spent = f(&p, "spentUsd");
                        let defaults = p.get("defaultAccounts").cloned().unwrap_or_default();
                        let pickers = default_providers(&accts, &defaults).into_iter().map(|prov| {
                            let mut options = vec![SelectOption::new("", format!("{prov} · Host default"))];
                            options.extend(accts.iter().filter(|a| s(a, "provider") == prov).map(|a| {
                                SelectOption::new(s(a, "id"), format!("{prov} · {}", s(a, "name")))
                            }));
                            let current = s(&defaults, &prov);
                            // A saved default whose account is gone still shows, so it can be cleared.
                            if !current.is_empty() && !options.iter().any(|o| o.value == current) {
                                options.push(SelectOption::new(current.clone(), format!("{prov} · {current}")));
                            }
                            let sel = RwSignal::new(current);
                            let set_default = Callback::new(move |v: String| {
                                let map = default_patch(&prov, &v);
                                sel.set(v);
                                act.run("default", async move {
                                    ns(&need()?, "user.policy.set.request", json!({ "userId": user.get_value(), "defaultAccounts": map })).await
                                }, move |_| policies.reload());
                            });
                            view! { <Select options=options value=sel on_change=set_default chip=true /> }
                        }).collect_view();
                        let set_quota = Callback::new(move |q: Option<f64>| {
                            act.run("quota", async move {
                                ns(&need()?, "user.policy.set.request", json!({ "userId": user.get_value(), "quotaUsd": q })).await
                            }, move |_| { policies.reload(); usage.reload(); });
                        });
                        let sub = match unpriced(&p) {
                            Some(u) => format!("{} this month · {u}, not counted", usd(spent)),
                            None => format!("{} this month", usd(spent)),
                        };
                        let pct = quota.filter(|q| *q > 0.0).map(|q| spent / q * 100.0);
                        view! {
                            <Item title=s(&p, "displayName") sub=sub>
                                {pickers}
                                {owner.then(|| view! {
                                    <NumField value=Signal::derive(move || quota) on_change=set_quota unit="$/mo" placeholder="no cap" />
                                })}
                                {pct.map(|p| view! { <Meter pct=Signal::derive(move || Some(p)) /> })}
                            </Item>
                        }
                    }).collect_view().into_any()
                }}
            </RpcStatus>
            <ErrorLine text=act.error />
        </Section>
        {owner.then(|| view! {
            <Section title="Restrict accounts">
                <Note>"Optional. A restricted account is only offered to the people ticked here; owners keep access. Unrestricted accounts stay open to everyone."</Note>
                {move || {
                    let people = policies.data.get().and_then(|d| d.get("policies").and_then(Value::as_array).cloned()).unwrap_or_default();
                    let map = access.data.get().and_then(|d| d.get("access").cloned()).unwrap_or_default();
                    account_list().into_iter().map(|a| {
                        let people = people.clone();
                        let account = StoredValue::new(s(&a, "id"));
                        let allowed: Vec<String> = map.get(s(&a, "id")).and_then(Value::as_array).map(|l| l.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect()).unwrap_or_default();
                        let sub = if allowed.is_empty() { "Open to everyone".to_owned() } else { format!("Limited to {}", allowed.len()) };
                        view! {
                            <Item title=format!("{} · {}", s(&a, "provider"), s(&a, "name")) sub=sub>
                                {people.into_iter().map(|p| {
                                    let uid = s(&p, "userId");
                                    let on = allowed.contains(&uid);
                                    let allowed = allowed.clone();
                                    view! {
                                        <label class="uu-person t-label">
                                            <Toggle value=Signal::derive(move || on) on_change=Callback::new(move |v: bool| {
                                                let mut next = allowed.clone();
                                                next.retain(|u| *u != uid);
                                                if v { next.push(uid.clone()); }
                                                act.run("access", async move {
                                                    ns(&need()?, "account.access.set.request", json!({ "accountId": account.get_value(), "userIds": next })).await
                                                }, move |_| access.reload());
                                            }) />
                                            {s(&p, "displayName")}
                                        </label>
                                    }
                                }).collect_view()}
                            </Item>
                        }
                    }).collect_view()
                }}
            </Section>
        })}
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_default_is_set_per_provider() {
        let accounts = [
            json!({ "provider": "claude", "id": "a" }),
            json!({ "provider": "codex", "id": "b" }),
            json!({ "provider": "claude", "id": "c" }),
        ];
        let saved = json!({ "codex": "b", "gone": "x" });
        assert_eq!(
            default_providers(&accounts, &saved),
            ["claude", "codex", "gone"]
        );
        assert_eq!(default_patch("claude", "c"), json!({ "claude": "c" }));
        assert_eq!(default_patch("codex", ""), json!({ "codex": null }));
    }

    #[test]
    fn bars_scale_to_the_largest_total() {
        let r = json!({ "ownUsd": 30.0, "sharedUsd": 10.0 });
        assert_eq!(bar_widths(&r, 80.0), (37.5, 12.5));
        assert_eq!(bar_widths(&r, 0.0), (0.0, 0.0));
    }

    #[test]
    fn sub_line_names_shared_and_quota() {
        let r = json!({ "userId": "u", "ownUsd": 136.0, "sharedUsd": 10.0, "quotaUsd": 160.0 });
        assert_eq!(usage_sub(&r), "$10.00 shared · 91% of $160");
        let d = json!({ "userId": null, "ownUsd": 1.0, "sharedUsd": 0.0 });
        assert_eq!(usage_sub(&d), "unassigned device");
        let u = json!({ "userId": "u", "unpricedTokens": 41_800 });
        assert_eq!(usage_sub(&u), "42k tokens without a price");
    }
}

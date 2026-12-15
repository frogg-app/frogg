//! Per-account preferences in Settings > Accounts (#131): identity colour, default model and
//! thinking, model access, a prompt appended to every agent launched as the account, and default
//! launch flags. Stored with the account on its host through `provider.account.set_preferences`
//! and `provider.account.set_allowed_models`.

use std::collections::BTreeSet;

use leptos::prelude::*;
use serde_json::{json, Map, Value};

use crate::components::{Button, ButtonKind, Select, SelectOption};
use crate::state::config::{s, Action};
use crate::views::new_session::launch::{flags_text, tokenize};
use crate::views::new_session::{parse_flags, Choice, ModelInfo};
use crate::views::settings::kit::*;

/// Identity colours an account can take; theme custom properties (`--cyan`, ...).
pub const ACCOUNT_COLORS: [&str; 5] = ["cyan", "violet", "mint", "amber", "coral"];

/// The editable preference fields. Empty strings / lists mean "unset".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PrefEdits {
    pub color: String,
    pub system_prompt: String,
    pub default_model_id: String,
    pub default_thinking_option_id: String,
    pub launch_args: Vec<String>,
}

impl PrefEdits {
    pub fn from_prefs(p: &Value) -> Self {
        let st = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_owned();
        Self {
            color: st("color"),
            system_prompt: st("systemPrompt"),
            default_model_id: st("defaultModelId"),
            default_thinking_option_id: st("defaultThinkingOptionId"),
            launch_args: p
                .get("launchArgs")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|t| t.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        }
    }
}

/// The wholesale preferences to send: `base` (so fields this client does not know survive) with
/// the edited fields replaced; unset fields are removed. `Null` when nothing is left, which
/// clears the account's preferences.
pub fn merge_prefs(base: &Value, e: &PrefEdits) -> Value {
    let mut m: Map<String, Value> = base.as_object().cloned().unwrap_or_default();
    let mut put = |k: &str, v: &str| {
        let v = v.trim();
        if v.is_empty() {
            m.remove(k);
        } else {
            m.insert(k.into(), json!(v));
        }
    };
    put("color", &e.color);
    put("defaultModelId", &e.default_model_id);
    put("defaultThinkingOptionId", &e.default_thinking_option_id);
    // The prompt keeps its inner whitespace; only an all-blank prompt is unset.
    if e.system_prompt.trim().is_empty() {
        m.remove("systemPrompt");
    } else {
        m.insert("systemPrompt".into(), json!(e.system_prompt));
    }
    if e.launch_args.is_empty() {
        m.remove("launchArgs");
    } else {
        m.insert("launchArgs".into(), json!(e.launch_args));
    }
    if m.is_empty() {
        Value::Null
    } else {
        Value::Object(m)
    }
}

/// Thinking options for a model id; empty when the model has none or is unknown.
pub fn thinking_for(models: &[ModelInfo], model_id: &str) -> Vec<Choice> {
    models
        .iter()
        .find(|m| m.id == model_id)
        .and_then(|m| m.thinking_options.clone())
        .unwrap_or_default()
}

/// The `allowedModels` value for a selection: `null` (unrestricted) when every known model is
/// picked, else the picked ids in catalogue order.
pub fn allowed_value(picked: &BTreeSet<String>, models: &[ModelInfo]) -> Value {
    if !models.is_empty() && models.iter().all(|m| picked.contains(&m.id)) {
        return Value::Null;
    }
    json!(models
        .iter()
        .filter(|m| picked.contains(&m.id))
        .map(|m| m.id.clone())
        .collect::<Vec<_>>())
}

/// The picked set an account starts with: its `allowedModels`, or every model when unrestricted.
pub fn initial_allowed(account: &Value, models: &[ModelInfo]) -> BTreeSet<String> {
    match account.get("allowedModels").and_then(Value::as_array) {
        Some(a) => a
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        None => models.iter().map(|m| m.id.clone()).collect(),
    }
}

/// The swatch colour for an account row: its own colour when set to a known one, else `fallback`.
pub fn account_tint(account: &Value, fallback: &'static str) -> &'static str {
    let c = account
        .pointer("/preferences/color")
        .and_then(Value::as_str);
    ACCOUNT_COLORS
        .iter()
        .find(|k| Some(**k) == c)
        .copied()
        .unwrap_or(fallback)
}

fn has(host_id: &str, feature: &str) -> bool {
    crate::state::get()
        .conn
        .client_of(host_id)
        .is_some_and(|c| c.has_feature(feature))
}

#[component]
pub fn AccountPrefs(
    host_id: String,
    account: Value,
    models: Vec<ModelInfo>,
    reload: Callback<()>,
) -> impl IntoView {
    let id = s(&account, "id");
    let base = account.get("preferences").cloned().unwrap_or(Value::Null);
    let saved = PrefEdits::from_prefs(&base);
    let prefs_on = has(&host_id, "providerAccountPreferences");
    let flags_on = has(&host_id, "providerAccountLaunchArgs");
    let models_on = has(&host_id, "providerAccountAllowedModels");

    let color = RwSignal::new(saved.color.clone());
    let prompt = RwSignal::new(saved.system_prompt.clone());
    let model = RwSignal::new(saved.default_model_id.clone());
    let thinking = RwSignal::new(saved.default_thinking_option_id.clone());
    let flags = RwSignal::new(flags_text(&saved.launch_args));
    let picked = RwSignal::new(initial_allowed(&account, &models));
    let picked_saved = picked.get_untracked();

    let act = Action::new();
    let ctx = StoredValue::new((host_id, id, base, saved));
    let models = StoredValue::new(models);

    let edits = move || PrefEdits {
        color: color.get(),
        system_prompt: prompt.get(),
        default_model_id: model.get(),
        default_thinking_option_id: thinking.get(),
        launch_args: if flags_on {
            tokenize(&flags.get())
        } else {
            ctx.with_value(|c| c.3.launch_args.clone())
        },
    };
    let flags_err = Memo::new(move |_| parse_flags(&flags.get()).err());
    let dirty = Memo::new(move |_| ctx.with_value(|c| edits() != c.3));
    let save = Callback::new(move |_| {
        let e = edits();
        let (h, id, base, _) = ctx.get_value();
        let prefs = merge_prefs(&base, &e);
        act.run(
            "prefs",
            async move {
                let c = super::agents::client_of(&h)?;
                let prefs = (!prefs.is_null()).then_some(prefs);
                let r = c
                    .set_provider_account_preferences(&id, prefs)
                    .await
                    .map_err(|e| e.to_string())?;
                r.error.map_or(Ok(Value::Null), Err)
            },
            move |_| reload.run(()),
        );
    });
    let save_models = Callback::new(move |_| {
        let (h, id, _, _) = ctx.get_value();
        let v = models.with_value(|m| allowed_value(&picked.get_untracked(), m));
        act.run(
            "models",
            async move {
                let c = super::agents::client_of(&h)?;
                let list: Option<Vec<String>> = serde_json::from_value(v).ok();
                let r = c
                    .set_provider_account_allowed_models(&id, list.as_deref())
                    .await
                    .map_err(|e| e.to_string())?;
                r.error.map_or(Ok(Value::Null), Err)
            },
            move |_| reload.run(()),
        );
    });

    if !prefs_on {
        return view! { <p class="set-note">"Update this host’s daemon to set account colour, defaults and prompt here."</p> }.into_any();
    }

    let model_opts = move || {
        let mut o = vec![SelectOption::new("", "Provider default")];
        models.with_value(|m| {
            o.extend(
                m.iter()
                    .map(|x| SelectOption::new(x.id.clone(), x.label.clone())),
            )
        });
        o
    };
    let has_models = models.with_value(|m| !m.is_empty());
    view! {
        <div class="acct-prefs">
            <ErrorLine text=act.error />
            <div class="acct-pref">
                <span class="acct-pref-l">"Colour"</span>
                <div class="acct-colors" role="radiogroup" aria-label="Account colour">
                    <button
                        class="acct-color none"
                        class:on=move || color.get().is_empty()
                        title="No colour"
                        aria-label="No colour"
                        on:click=move |_| color.set(String::new())
                    ></button>
                    {ACCOUNT_COLORS.iter().map(|k| {
                        let k = *k;
                        view! {
                            <button
                                class="acct-color"
                                class:on=move || color.get() == k
                                style=format!("background:var(--{k})")
                                title=k
                                aria-label=k
                                on:click=move |_| color.set(k.to_owned())
                            ></button>
                        }
                    }).collect_view()}
                </div>
            </div>
            {has_models.then(|| view! {
                <div class="acct-pref">
                    <span class="acct-pref-l">"Default model"</span>
                    {move || view! {
                        <Select
                            options=model_opts()
                            value=Signal::derive(move || model.get())
                            on_change=Callback::new(move |v: String| {
                                model.set(v);
                                thinking.set(String::new());
                            })
                        />
                    }}
                </div>
                {move || {
                    let th = models.with_value(|m| thinking_for(m, &model.get()));
                    (!th.is_empty()).then(|| {
                        let mut o = vec![SelectOption::new("", "Model default")];
                        o.extend(th.into_iter().map(|c| SelectOption::new(c.id, c.label)));
                        view! {
                            <div class="acct-pref">
                                <span class="acct-pref-l">"Thinking"</span>
                                <Select options=o value=Signal::derive(move || thinking.get()) on_change=Callback::new(move |v| thinking.set(v)) />
                            </div>
                        }
                    })
                }}
            })}
            <div class="acct-pref top">
                <span class="acct-pref-l">"Account prompt"</span>
                <textarea
                    class="set-area"
                    rows="3"
                    placeholder="Appended to the system prompt of every agent started on this account"
                    prop:value=move || prompt.get()
                    on:input=move |ev| prompt.set(event_target_value(&ev))
                ></textarea>
            </div>
            {flags_on.then(|| view! {
                <div class="acct-pref">
                    <span class="acct-pref-l">"Launch flags"</span>
                    <Input value=flags mono=true grow=true placeholder="--chrome --remote-control" />
                </div>
                {move || flags_err.get().map(|e| view! { <span class="set-status-err">{e}</span> })}
            })}
            <div class="set-acts">
                <Button
                    kind=ButtonKind::Primary
                    label=Signal::derive(move || if act.pending.get() == Some("prefs") { "Saving…".to_owned() } else { "Save preferences".to_owned() })
                    disabled=Signal::derive(move || act.busy() || !dirty.get() || flags_err.get().is_some())
                    on_press=save
                />
            </div>
            {(models_on && has_models).then(|| view! {
                <div class="acct-pref top">
                    <span class="acct-pref-l">"Model access"</span>
                    <div class="acct-models">
                        {models.get_value().into_iter().map(|m| {
                            let mid = StoredValue::new(m.id.clone());
                            view! {
                                <button
                                    class="acct-model"
                                    class:on=move || picked.with(|p| p.contains(&mid.get_value()))
                                    on:click=move |_| picked.update(|p| {
                                        let k = mid.get_value();
                                        if !p.remove(&k) { p.insert(k); }
                                    })
                                >{m.label.clone()}</button>
                            }
                        }).collect_view()}
                    </div>
                </div>
                <div class="set-acts">
                    <Button
                        label=Signal::derive(move || if act.pending.get() == Some("models") { "Saving…".to_owned() } else { "Save model access".to_owned() })
                        disabled=Signal::derive(move || act.busy() || picked.get() == picked_saved)
                        on_press=save_models
                    />
                </div>
            })}
        </div>
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(id: &str, thinking: &[&str]) -> ModelInfo {
        ModelInfo {
            id: id.into(),
            label: id.into(),
            thinking_options: (!thinking.is_empty()).then(|| {
                thinking
                    .iter()
                    .map(|t| Choice {
                        id: (*t).into(),
                        label: (*t).into(),
                        ..Default::default()
                    })
                    .collect()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn merge_keeps_unknown_and_drops_unset() {
        let base = json!({ "color": "cyan", "future": 1, "launchArgs": ["--x"] });
        let e = PrefEdits {
            system_prompt: "  be terse ".into(),
            default_model_id: "opus".into(),
            ..Default::default()
        };
        let v = merge_prefs(&base, &e);
        assert_eq!(
            v,
            json!({ "future": 1, "systemPrompt": "  be terse ", "defaultModelId": "opus" })
        );
    }

    #[test]
    fn merge_empty_clears() {
        assert_eq!(
            merge_prefs(&json!({ "color": "mint" }), &PrefEdits::default()),
            Value::Null
        );
    }

    #[test]
    fn roundtrip_from_prefs() {
        let p = json!({ "color": "mint", "systemPrompt": "hi", "defaultModelId": "a", "defaultThinkingOptionId": "high", "launchArgs": ["--chrome"] });
        let e = PrefEdits::from_prefs(&p);
        assert_eq!(e.launch_args, vec!["--chrome".to_string()]);
        assert_eq!(merge_prefs(&Value::Null, &e), p);
    }

    #[test]
    fn allowed_all_is_null_else_ordered_list() {
        let models = vec![m("a", &[]), m("b", &[]), m("c", &[])];
        let all: BTreeSet<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        assert_eq!(allowed_value(&all, &models), Value::Null);
        let some: BTreeSet<String> = ["c", "a"].iter().map(|s| s.to_string()).collect();
        assert_eq!(allowed_value(&some, &models), json!(["a", "c"]));
        assert_eq!(allowed_value(&BTreeSet::new(), &models), json!([]));
    }

    #[test]
    fn initial_allowed_defaults_to_all() {
        let models = vec![m("a", &[]), m("b", &[])];
        assert_eq!(initial_allowed(&json!({}), &models).len(), 2);
        let r = initial_allowed(&json!({ "allowedModels": ["b"] }), &models);
        assert!(r.contains("b") && r.len() == 1);
    }

    #[test]
    fn thinking_and_tint() {
        let models = vec![m("a", &["low", "high"]), m("b", &[])];
        assert_eq!(thinking_for(&models, "a").len(), 2);
        assert!(thinking_for(&models, "b").is_empty());
        assert!(thinking_for(&models, "zz").is_empty());
        assert_eq!(
            account_tint(&json!({ "preferences": { "color": "coral" } }), "cyan"),
            "coral"
        );
        assert_eq!(
            account_tint(&json!({ "preferences": { "color": "bogus" } }), "cyan"),
            "cyan"
        );
        assert_eq!(account_tint(&json!({}), "violet"), "violet");
    }
}

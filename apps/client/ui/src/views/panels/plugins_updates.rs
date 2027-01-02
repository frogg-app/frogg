//! Plugin updates in the hub: what is due, the bar that says so and updates everything at once, and
//! the move from a linked folder to the published version of its plugin.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::plugins::{consent_perms, s, strings, val, Lists};
use super::plugins_client::{client_updates, needs_consent, ClientCat};
use super::plugins_hub::{api_of, is_dev, rc_allowed};
use super::util::{ago, Ask};
use crate::components::{Button, ButtonKind};
use crate::i18n::{t, t_with};
use crate::shell::toast::{toast, ToastKind};
use crate::state;

/// The newer version a host plugin can have: an update, or the published version of a dev link.
pub(super) fn due(p: &Value) -> Option<String> {
    let v = if is_dev(p) {
        &p["published"]["version"]
    } else {
        &p["updateAvailable"]
    };
    v.as_str().map(str::to_owned)
}

/// Why the last update to the version on offer failed.
pub(super) fn failure(p: &Value) -> Option<String> {
    let e = &p["updateError"];
    (e.is_object() && e["version"].as_str() == due(p).as_deref())
        .then(|| t_with("plg.update.failed", &[("error", &s(e, "message"))]))
}

pub(super) fn updated_toast(name: &str, version: &str) {
    toast(
        ToastKind::Ok,
        t_with("plg.update.done", &[("name", name), ("version", version)]),
    );
}

/// Asks, then replaces a dev link with the version a source publishes.
pub(super) fn use_published(l: Lists, ask: RwSignal<Option<Ask>>, p: &Value) {
    let to = &p["published"];
    let (id, name) = (s(p, "id"), s(p, "name"));
    let (repo, version) = (s(to, "repoUrl"), s(to, "version"));
    let (caps, api) = (strings(&to["capabilities"]), api_of(to));
    let allowed = l.policy.with_untracked(rc_allowed);
    let shown = caps.clone();
    ask.set(Some(
        Ask::new(
            t_with("plg.published.title", &[("name", &name)]),
            t_with(
                "plg.published.body",
                &[("version", &version), ("source", &s(to, "repoName"))],
            ),
            t("plg.published.confirm"),
            move || {
                let (id, name, repo) = (id.clone(), name.clone(), repo.clone());
                let (version, caps) = (version.clone(), caps.clone());
                l.act(id.clone(), move |c| async move {
                    let r = val(c
                        .plugins_replace_dev_link(&id, &repo, &caps, &version)
                        .await);
                    if r.is_ok() {
                        updated_toast(&name, &version);
                    }
                    r
                })
            },
        )
        .detail(move || consent_perms(&shown, api, allowed)),
    ));
}

/// Updates everything that needs no answer, one at a time. What asks for new permissions stays in
/// the list with its own button.
fn update_all(l: Lists, cat: ClientCat, running: RwSignal<bool>) {
    let Some(c) = state::get().conn.client() else {
        return;
    };
    let host: Vec<Value> = l
        .installed
        .get_untracked()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| !is_dev(p) && due(p).is_some())
        .collect();
    let client = untrack(|| client_updates(cat));
    running.set(true);
    l.error.set(None);
    spawn_local(async move {
        let (mut done, mut waiting, mut failed) = (0, 0, Vec::new());
        for p in host {
            let id = s(&p, "id");
            let _ = l.busy.try_set(Some(id.clone()));
            match c.plugins_update(&id, None, None, None).await {
                Err(frogg_client_core::Error::Rpc {
                    code: Some(code), ..
                }) if code == "consent_required" => waiting += 1,
                r => match val(r) {
                    Ok(_) => done += 1,
                    Err(e) => failed.push(format!("{}: {e}", s(&p, "name"))),
                },
            }
        }
        let _ = l.busy.try_set(None);
        for e in client {
            if needs_consent(&e) {
                waiting += 1;
                continue;
            }
            match cat.install_now(&e).await {
                Ok(()) => done += 1,
                Err(e) => failed.push(e),
            }
        }
        if done > 0 {
            toast(
                ToastKind::Ok,
                t_with("plg.update.all_done", &[("n", &done.to_string())]),
            );
        }
        if waiting > 0 {
            toast(
                ToastKind::Needs,
                t_with("plg.update.all_waiting", &[("n", &waiting.to_string())]),
            );
        }
        if !failed.is_empty() {
            let _ = l.error.try_set(Some(failed.join("\n")));
        }
        let _ = running.try_set(false);
        l.load_installed();
    });
}

/// Says what is due, when the sources were read and who updates, with the buttons for it. With
/// `review` (on the other tabs) it shows only when something is due.
#[component]
pub(super) fn UpdateBar(
    l: Lists,
    cat: ClientCat,
    #[prop(into)] checking: Signal<bool>,
    refresh: Callback<()>,
    #[prop(optional)] review: Option<Callback<()>>,
) -> impl IntoView {
    let running = RwSignal::new(false);
    // (everything due, what Update all would take)
    let counts = Memo::new(move |_| {
        let client = client_updates(cat).len();
        l.installed.with(|i| {
            let i = i.as_deref().unwrap_or_default();
            let due = |dev: bool| {
                i.iter()
                    .filter(|p| is_dev(p) == dev && due(p).is_some())
                    .count()
            };
            let own = due(false) + client;
            (own + due(true), own)
        })
    });
    let failed = move || {
        l.sources.with(|r| {
            r.iter()
                .filter_map(|r| {
                    let error = r["error"].as_str()?;
                    Some(t_with(
                        "plg.source_failed",
                        &[("name", &s(r, "name")), ("error", error)],
                    ))
                })
                .collect::<Vec<_>>()
        })
    };
    let title = move || {
        let n = counts.get().0;
        match n {
            _ if checking.get() => t("plg.checking").to_owned(),
            0 if l
                .sources
                .with(|r| r.is_empty() || r.iter().any(|r| r["error"].is_string())) =>
            {
                t("plg.updates.unknown").to_owned()
            }
            0 => t("plg.no_updates").to_owned(),
            1 => t("plg.updates.one").to_owned(),
            n => t_with("plg.updates.many", &[("n", &n.to_string())]),
        }
    };
    let detail = move || {
        let mut out = Vec::new();
        // The oldest read: every source was checked at least that recently.
        let read = l.sources.with(|r| {
            r.iter()
                .filter_map(|r| r["lastFetchedAt"].as_str().map(str::to_owned))
                .min()
        });
        if let Some(at) = read {
            out.push(t_with("plg.updates.checked", &[("ago", &ago(&at))]));
        }
        l.policy.with(|p| {
            if p["updateCheckMinutes"].is_number() {
                out.push(t("plg.updates.hourly").to_owned());
            }
            out.push(
                t(match p["autoUpdate"].as_str() {
                    Some("off") => "plg.updates.mode_off",
                    Some("all") => "plg.updates.mode_all",
                    _ => "plg.updates.mode_brand",
                })
                .to_owned(),
            );
        });
        out.join(" · ")
    };
    let show = move || review.is_none() || counts.get().0 > 0;
    move || {
        show().then(|| {
            view! {
                <div class="pl-banner pl-updates" class:ok=move || { counts.get().0 > 0 } role="status">
                    <div class="pl-updates-text">
                        <span>{title}</span>
                        <span class="faint pn-small">{detail}</span>
                    </div>
                    <span class="pn-grow"></span>
                    <div class="pl-updates-acts">
                        {match review {
                            Some(review) => view! {
                                <Button label=Signal::derive(|| t("plg.updates.review").to_owned()) on_press=review />
                            }.into_any(),
                            None => view! {
                                <Button label=Signal::derive(|| t("plg.updates.auto").to_owned()) on_press=Callback::new(|_| crate::views::settings::index::jump("plugins", None)) />
                                <Button label=Signal::derive(|| t("plg.updates.check").to_owned()) disabled=checking on_press=refresh />
                            }.into_any(),
                        }}
                        {move || (counts.get().1 > 0).then(|| view! {
                            <Button
                                kind=ButtonKind::Primary
                                label=Signal::derive(move || t(if running.get() { "plg.updating" } else { "plg.updates.all" }).to_owned())
                                disabled=Signal::derive(move || running.get() || l.busy.with(Option::is_some) || cat.busy.with(Option::is_some))
                                on_press=Callback::new(move |_| update_all(l, cat, running))
                            />
                        })}
                    </div>
                </div>
                {move || review.is_none().then(|| failed().into_iter().map(|e| view! { <span class="pn-error-inline t-mono">{e}</span> }).collect_view())}
            }
        })
    }
}

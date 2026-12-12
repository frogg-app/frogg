//! Feedback Loop settings, self-contained: General, Agents, GitHub and people, Archive, Public
//! page, Session list. Host values go through `feedback_loop.config.set`; the session-list
//! toggle is this device's list pref.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::super::kit::{ErrorLine, Lede, Note, NumField, Row, Section, TextField, Toggle};
use crate::components::{Button, ButtonKind};
use crate::state::feedback_loop::{self as fl, store, Person};

fn get_str(c: &Value, path: &[&str]) -> String {
    let mut v = c;
    for p in path {
        v = &v[*p];
    }
    v.as_str().unwrap_or_default().to_owned()
}

fn get_bool(c: &Value, path: &[&str], d: bool) -> bool {
    let mut v = c;
    for p in path {
        v = &v[*p];
    }
    v.as_bool().unwrap_or(d)
}

/// `{a: {b: v}}` for a path.
fn patch(path: &[&str], v: Value) -> Value {
    path.iter().rev().fold(v, |acc, k| json!({ *k: acc }))
}

#[component]
pub fn FeedbackLoop() -> impl IntoView {
    let f = store();
    let err = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        if fl::supported() && !f.loaded.get_untracked() {
            f.load();
        }
    });
    let set = move |path: &'static [&'static str], v: Value| {
        err.set(None);
        spawn_local(async move {
            if let Err(e) = f.set_config(patch(path, v)).await {
                err.set(Some(e));
            }
        });
    };
    let text = move |path: &'static [&'static str]| {
        Signal::derive(move || f.config.with(|c| get_str(c, path)))
    };
    let flag = move |path: &'static [&'static str], d: bool| {
        Signal::derive(move || f.config.with(|c| get_bool(c, path, d)))
    };
    let on_text =
        move |path: &'static [&'static str]| Callback::new(move |v: String| set(path, json!(v)));
    let on_flag =
        move |path: &'static [&'static str]| Callback::new(move |v: bool| set(path, json!(v)));
    let list = crate::state::sessions::get();
    move || {
        if !fl::supported() {
            return view! { <Note>"This host's daemon doesn't run the Feedback Loop plugin. Update it to use the review board."</Note> }.into_any();
        }
        view! {
            <Lede>"Reviewers comment on tickets with before/after renders; each thread gets its own agent forked from a warm base session. Everything here applies to this host."</Lede>
            <ErrorLine text=Signal::derive(move || err.get()) />
            <Section title="General">
                <Row label="Enabled" hint="Run the review board, worker and agents on this host">
                    <Toggle value=flag(&["enabled"], true) on_change=on_flag(&["enabled"]) />
                </Row>
                <Row label="App name" hint="Shown in the board's header">
                    <TextField value=text(&["appName"]) on_change=on_text(&["appName"]) width=200.0 />
                </Row>
                <Row label="Subtitle">
                    <TextField value=text(&["subtitle"]) on_change=on_text(&["subtitle"]) width=200.0 />
                </Row>
                <Row label="Site folder" hint="Holds items, feedback, renders and uploads (adopts an existing page's site/)">
                    <TextField value=text(&["siteDir"]) on_change=on_text(&["siteDir"]) width=260.0 mono=true />
                </Row>
                <Row label="Live activity" hint="One-line agent steps in each chat">
                    <Toggle value=flag(&["activity"], true) on_change=on_flag(&["activity"]) />
                </Row>
            </Section>
            <Section title="Agents">
                <Row label="Repository" hint="Where ticket agents work">
                    <TextField value=text(&["repoCwd"]) on_change=on_text(&["repoCwd"]) width=260.0 mono=true />
                </Row>
                <Row label="Base branch" hint="Agents branch their worktrees from it; never main or stable">
                    <TextField value=text(&["baseBranch"]) on_change=on_text(&["baseBranch"]) width=160.0 mono=true />
                </Row>
                <Row label="Provider">
                    <TextField value=text(&["agent", "provider"]) on_change=on_text(&["agent", "provider"]) width=160.0 mono=true />
                </Row>
                <Row label="Model" hint="Model for ticket agents">
                    <TextField value=text(&["agent", "model"]) on_change=on_text(&["agent", "model"]) width=200.0 mono=true />
                </Row>
                <Row label="Mode">
                    <TextField value=text(&["agent", "modeId"]) on_change=on_text(&["agent", "modeId"]) width=160.0 mono=true />
                </Row>
                <Row label="Thinking">
                    <TextField value=text(&["agent", "thinkingOptionId"]) on_change=on_text(&["agent", "thinkingOptionId"]) width=120.0 mono=true />
                </Row>
                <Row label="Account" hint="Provider account agents run on">
                    <TextField value=text(&["agent", "providerAccountId"]) on_change=on_text(&["agent", "providerAccountId"]) width=200.0 mono=true />
                </Row>
                <Row label="Worker" hint="Forks an agent per thread and routes follow-ups">
                    <crate::components::Seg
                        options=vec![("native".into(), "On".into()), ("off".into(), "Off".into())]
                        value=Signal::derive(move || { let v = f.config.with(|c| get_str(c, &["worker"])); if v.is_empty() { "native".into() } else { v } })
                        on_change=Callback::new(move |v: String| set(&["worker"], json!(v)))
                    />
                </Row>
                <WorkerRow />
            </Section>
            <Section title="GitHub and people">
                <Row label="Repository on GitHub" hint="Open issues become tickets (owner/name)">
                    <TextField value=text(&["ghRepo"]) on_change=on_text(&["ghRepo"]) width=220.0 mono=true />
                </Row>
                <Row label="Sync issues" hint="New issues land in Backlog; titles, state and assignees refresh">
                    <Toggle value=flag(&["ghSync"], true) on_change=on_flag(&["ghSync"]) />
                </Row>
                <Row label="Sync every">
                    <NumField
                        value=Signal::derive(move || f.config.with(|c| c["ghEveryMs"].as_f64().map(|m| m / 60_000.0)))
                        on_change=Callback::new(move |v: Option<f64>| set(&["ghEveryMs"], json!(v.unwrap_or(5.0) * 60_000.0)))
                        unit="min" min=1.0 max=1440.0
                    />
                </Row>
                <People />
            </Section>
            <Section title="Archive">
                <Row label="Auto-archive after" hint="Done tickets move to the Archive; 0 keeps them">
                    <NumField
                        value=Signal::derive(move || f.config.with(|c| c["archiveDays"].as_f64()))
                        on_change=Callback::new(move |v: Option<f64>| set(&["archiveDays"], json!(v.unwrap_or(0.0))))
                        unit="days" min=0.0 max=365.0
                    />
                </Row>
                <Row label="Archive done tickets now">
                    <Button label="Archive all done" on_press=Callback::new(move |_| f.archive_done()) />
                </Row>
            </Section>
            <Section title="Public page">
                <Row label="Public review page" hint="Serve the reviewer page for people without Frogg">
                    <Toggle value=flag(&["publicPage", "enabled"], false) on_change=on_flag(&["publicPage", "enabled"]) />
                </Row>
                <Row label="Listen on" hint="host:port">
                    <TextField value=text(&["publicPage", "listen"]) on_change=on_text(&["publicPage", "listen"]) width=180.0 mono=true placeholder="127.0.0.1:7943" />
                </Row>
                <Row label="Open to anyone" hint="Off asks for the passphrase">
                    <Toggle value=flag(&["publicPage", "open"], false) on_change=on_flag(&["publicPage", "open"]) />
                </Row>
                <Passphrase />
            </Section>
            <Section title="Session list">
                <Row label="Hide Feedback Loop sessions" hint="Ticket agents stay out of the session list (this device); rows that show carry a #N chip">
                    <Toggle
                        value=Signal::derive(move || list.prefs.with(|p| p.hide_fl))
                        on_change=Callback::new(move |v| list.prefs.update(|p| p.hide_fl = v))
                    />
                </Row>
            </Section>
        }
        .into_any()
    }
}

#[component]
fn WorkerRow() -> impl IntoView {
    let f = store();
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        spawn_local(async move { f.worker_status().await });
    });
    let status = move || {
        f.worker.with(|w| {
            let st = w["state"]
                .as_str()
                .or(w["status"].as_str())
                .unwrap_or("unknown")
                .to_owned();
            let beat = w["heartbeatAt"]
                .as_str()
                .map(|h| format!(" · heartbeat {}", fl::ago(h)))
                .unwrap_or_default();
            format!("{st}{beat}")
        })
    };
    view! {
        <Row label="Worker status" hint=Signal::derive(status)>
            <Button
                label="Restart worker"
                disabled=Signal::derive(move || busy.get())
                on_press=Callback::new(move |_| {
                    busy.set(true);
                    spawn_local(async move {
                        if let Err(e) = f.worker_restart().await {
                            f.toast(format!("Could not restart the worker: {e}"), false);
                        }
                        f.worker_status().await;
                        busy.set(false);
                    });
                })
            />
        </Row>
    }
}

/// `people.json`: names, GitHub logins and emails the Assign popover offers.
#[component]
fn People() -> impl IntoView {
    let f = store();
    let name = RwSignal::new(String::new());
    let gh = RwSignal::new(String::new());
    let err = RwSignal::new(None::<String>);
    let save = move |list: Vec<Person>| {
        spawn_local(async move {
            match fl::call("people", json!({ "people": list.clone() })).await {
                Ok(_) => f.people.set(list),
                Err(e) => err.set(Some(e)),
            }
        });
    };
    view! {
        <div class="set-row fl-people">
            <div class="set-row-text">
                <span class="set-row-label">"People"</span>
                <span class="set-row-hint">"Who tickets can be assigned to; GitHub logins sync both ways"</span>
            </div>
        </div>
        {move || f.people.get().into_iter().map(|p| {
            let n = p.name.clone();
            let hint = [p.github.clone().map(|g| format!("@{g}")), p.email.clone()].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            view! {
                <Row label=p.name.clone() hint=hint>
                    <Button label="Remove" kind=ButtonKind::Ghost on_press=Callback::new(move |_| {
                        let list: Vec<Person> = f.people.get_untracked().into_iter().filter(|x| x.name != n).collect();
                        save(list);
                    }) />
                </Row>
            }
        }).collect_view()}
        <div class="set-row fl-people-add">
            <super::super::kit::Input value=name placeholder="Name" />
            <super::super::kit::Input value=gh placeholder="GitHub login" mono=true />
            <Button label="Add" kind=ButtonKind::Primary on_press=Callback::new(move |_| {
                let n = name.get_untracked().trim().to_owned();
                if n.is_empty() { return; }
                let g = gh.get_untracked().trim().trim_start_matches('@').to_owned();
                let mut list = f.people.get_untracked();
                list.retain(|x| x.name != n);
                list.push(Person { name: n, github: (!g.is_empty()).then_some(g), ..Default::default() });
                name.set(String::new());
                gh.set(String::new());
                save(list);
            }) />
        </div>
        <ErrorLine text=Signal::derive(move || err.get()) />
    }
}

/// The page passphrase is write-only: set or clear, never shown.
#[component]
fn Passphrase() -> impl IntoView {
    let f = store();
    let draft = RwSignal::new(String::new());
    let note = RwSignal::new(None::<String>);
    view! {
        <Row label="Passphrase" hint=Signal::derive(move || note.get().unwrap_or_else(|| {
            if f.config.with(|c| c["hasPassphrase"].as_bool().unwrap_or(false)) { "Set. Type a new one to replace it.".into() } else { "Not set".into() }
        }))>
            <super::super::kit::Input value=draft password=true placeholder="New passphrase" />
            <Button label="Save" on_press=Callback::new(move |_| {
                let p = draft.get_untracked();
                spawn_local(async move {
                    match fl::call("config.set", json!({ "config": {}, "passphrase": p })).await {
                        Ok(_) => { draft.set(String::new()); note.set(Some("Saved".into())); }
                        Err(e) => note.set(Some(e)),
                    }
                });
            }) />
        </Row>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_nest() {
        assert_eq!(
            patch(&["agent", "model"], json!("x")),
            json!({"agent": {"model": "x"}})
        );
        assert_eq!(get_str(&json!({"a": {"b": "c"}}), &["a", "b"]), "c");
    }
}

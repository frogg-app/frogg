//! What someone signed in to a sandbox sees (`state::guest`): its chats in the one project, a new
//! chat, and sign out.
//! No rail, tools, terminals, settings, palette or hosts are mounted, so no shortcut or link leads to them.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;

use crate::components::{Button, ButtonKind, Ico, Icon, Menu, MenuItem};
use crate::state::guest_gone::{self, Gone};
use crate::state::sessions::PARENT_AGENT_ID_LABEL as PARENT_LABEL;
use crate::state::{config, guest, signin, Conn, Session, Tool};

/// The chats a person started, newest first: not the subagents an agent started.
fn chats(all: Vec<Session>) -> Vec<Session> {
    all.into_iter()
        .filter(|s| {
            let parent = s
                .agent
                .raw
                .get("labels")
                .and_then(|l| l.get(PARENT_LABEL))
                .is_some();
            !parent && s.agent.archived_at.is_none()
        })
        .collect()
}

#[component]
pub fn GuestShell() -> impl IntoView {
    let app = crate::state::get();
    let ui = app.ui;
    guest_gone::watch();
    // Anything a link, a shortcut or the back button asked for that isn't here is dropped.
    Effect::new(move |_| {
        if ui.tool.get() != Tool::Sessions {
            ui.tool.set(Tool::Sessions);
        }
        for s in [ui.palette_open, ui.host_sheet_open] {
            if s.get() {
                s.set(false);
            }
        }
        for s in [ui.pair_link, ui.backup_link] {
            if s.with(Option::is_some) {
                s.set(None);
            }
        }
    });
    let list = Memo::new(move |_| {
        chats(app.sessions())
            .into_iter()
            .map(|s| (s.agent.id.clone(), s.agent.title_or_untitled()))
            .collect::<Vec<_>>()
    });
    // Always in a chat while there is one.
    Effect::new(move |_| {
        let known = ui.selected.get().is_some_and(|id| {
            app.active_host()
                .is_some_and(|h| app.agents.get(&h, &id).is_some())
        });
        if !known {
            if let Some((id, _)) = list.with(|l| l.first().cloned()) {
                ui.select(Some(id));
            }
        }
    });
    let shown = Memo::new(move |_| app.selected_session().map(|s| s.agent.id));
    let project = Memo::new(move |_| {
        app.selected_session()
            .and_then(|s| s.project.as_ref().map(|p| p.project_name.clone()))
            .unwrap_or_else(|| "Chats".to_owned())
    });
    let user = Memo::new(move |_| {
        guest::me()
            .map(|m| m.username)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "Guest".to_owned())
    });
    let link = Memo::new(move |_| app.conn.active_link());
    let online = Memo::new(move |_| link.with(|l| l.conn == Conn::Online));
    let loaded = Memo::new(move |_| {
        app.active_host()
            .is_some_and(|h| app.agents.by_host.with(|m| m.contains_key(&h)))
    });
    // The device was removed, or its password changed: only signing in again helps.
    let refused = Memo::new(move |_| {
        link.with(|l| {
            l.conn == Conn::Offline
                && l.error
                    .as_deref()
                    .is_some_and(|e| e.starts_with("pairing required"))
        })
    });
    let picking = RwSignal::new(false);
    let account = RwSignal::new(false);
    let leaving = RwSignal::new(false);
    let leave = move || {
        if !leaving.get_untracked() {
            leaving.set(true);
            spawn_local(guest::sign_out());
        }
    };
    let chat_items = move || {
        let open = shown.get_untracked();
        list.get_untracked()
            .into_iter()
            .map(|(id, title)| {
                let ico = if open.as_ref() == Some(&id) {
                    Ico::Check
                } else {
                    Ico::MessageSquare
                };
                MenuItem::new(title, move || ui.select(Some(id.clone()))).icon(ico)
            })
            .collect::<Vec<_>>()
    };
    view! {
        <div class="root guest" class:phone=move || app.viewport.phone()>
            <header class="guest-bar">
                <div class="guest-pick">
                    <button
                        class="guest-chats"
                        aria-haspopup="menu"
                        aria-expanded=move || picking.get().to_string()
                        title="Chats"
                        disabled=move || list.with(Vec::is_empty)
                        on:click=move |_| picking.update(|o| *o = !*o)
                    >
                        <span class="guest-project">{move || project.get()}</span>
                        <Icon ico=Ico::ChevronDown size=13.0 />
                    </button>
                    {move || picking.get().then(|| view! {
                        <Menu open=picking on_close=Callback::new(move |_| picking.set(false)) items=chat_items() min_width=240.0 />
                    })}
                </div>
                <span class="spacer"></span>
                <Button
                    icon=Ico::Plus
                    label="New chat"
                    disabled=Signal::derive(move || !online.get())
                    on_press=Callback::new(move |_| guest::new_chat())
                />
                <div class="guest-pick">
                    <button
                        class="guest-user"
                        aria-haspopup="menu"
                        aria-expanded=move || account.get().to_string()
                        aria-label=move || format!("Signed in as {}", user.get())
                        on:click=move |_| account.update(|o| *o = !*o)
                    >
                        <span class="tl-avatar" aria-hidden="true">
                            {move || user.get().chars().next().map(|c| c.to_uppercase().to_string())}
                        </span>
                        <span class="guest-user-t">{move || user.get()}</span>
                    </button>
                    {move || account.get().then(|| view! {
                        <Menu
                            open=account
                            on_close=Callback::new(move |_| account.set(false))
                            align_right=true
                            items=vec![MenuItem::new("Sign out", leave)
                                .icon(Ico::Unlink)
                                .hint(format!("Signed in as {}", user.get_untracked()))]
                        />
                    })}
                </div>
            </header>
            <GoneStrip />
            <SignIns />
            <div class="fill main">
                {move || {
                    if refused.get() {
                        return view! {
                            <GuestNote ico=Ico::Lock title="You’ve been signed out" note="Sign in again to carry on.">
                                <Button label="Sign in" kind=ButtonKind::Primary on_press=Callback::new(move |_| leave()) />
                            </GuestNote>
                        }
                        .into_any();
                    }
                    if let Some(id) = shown.get() {
                        return view! { <crate::views::chat::Chat agent_id=id /> }.into_any();
                    }
                    if !loaded.get() {
                        let offline = link.with(|l| l.conn == Conn::Offline);
                        return if guest_gone::gone().is_some() {
                            // The strip says it.
                            ().into_any()
                        } else if offline {
                            view! { <GuestNote ico=Ico::WifiOff title="Can’t reach the host" note="It may be stopped. This page reconnects by itself." /> }.into_any()
                        } else {
                            view! { <GuestNote ico=Ico::MessageSquare title="Opening your chats…" note="" /> }.into_any()
                        };
                    }
                    view! {
                        <GuestNote ico=Ico::MessageSquare title="No chats yet" note="Start one to work on the project with an agent.">
                            <Button
                                label="New chat"
                                kind=ButtonKind::Primary
                                disabled=Signal::derive(move || !online.get())
                                on_press=Callback::new(move |_| guest::new_chat())
                            />
                        </GuestNote>
                    }
                    .into_any()
                }}
            </div>
        </div>
    }
}

/// The sandbox stopped, or its link is gone.
#[component]
fn GoneStrip() -> impl IntoView {
    let quick = web_sys::window()
        .and_then(|w| w.location().host().ok())
        .is_some_and(|h| guest_gone::quick_link(&h));
    move || {
        guest_gone::gone().map(|gone| {
            let why = if quick {
                "This sandbox isn’t running. It gets a new link when it starts again: its owner has it."
            } else {
                "This sandbox isn’t running. Its owner can start it again."
            };
            let then = match gone {
                Gone::Watching if quick => "",
                Gone::Watching => " This page carries on by itself.",
                Gone::Resting => " Check again when it has been started.",
            };
            view! {
                <div class="guest-signin" role="alert">
                    <Icon ico=Ico::WifiOff size=14.0 />
                    <span class="guest-signin-t">{why}{then}</span>
                    <Button label="Check now" on_press=Callback::new(|_| guest_gone::look_again()) />
                </div>
            }
        })
    }
}

/// A strip for each provider its owner left to be signed in to here, until it is.
#[component]
fn SignIns() -> impl IntoView {
    let app = crate::state::get();
    let left = Memo::new(|_| {
        guest::me()
            .map(|m| {
                m.grants
                    .iter()
                    .map(|g| g.provider.clone())
                    .filter(|p| m.signs_in(p))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
    let accounts = config::use_rpc(
        |c| async move { config::ns(&c, "provider.account.list.request", json!({})).await },
        Signal::derive(move || left.with(|l| !l.is_empty())),
        None,
    );
    // A copied sign-in that ended: the daemon says so on the provider.
    let cfg = config::get();
    Effect::new(move |_| {
        let online = app.conn.active_link().conn == Conn::Online;
        if online && cfg.providers.with(Option::is_none) {
            cfg.load_providers();
        }
    });
    let ended = Memo::new(move |_| {
        let me = guest::me().unwrap_or_default();
        cfg.providers
            .with(|p| p.as_ref().map(|p| copied_ended(p, &me)).unwrap_or_default())
    });
    // Asked again once a sign-in ends.
    let signing_in = signin::get().target;
    Effect::new(move |was: Option<bool>| {
        let open = signing_in.with(Option::is_some);
        if was == Some(true) && !open {
            accounts.reload();
        }
        open
    });
    let missing = Memo::new(move |_| {
        accounts.data.with(|d| match d {
            Some(d) => signed_out(d, &left.get()),
            None => Vec::new(),
        })
    });
    view! {
        {move || ended.get().into_iter().map(|why| view! {
            <div class="guest-signin" role="alert">
                <Icon ico=Ico::AlertTriangle size=14.0 />
                <span class="guest-signin-t">{why}</span>
            </div>
        }).collect_view()}
        {move || missing.get().into_iter().map(|p| {
            let name = config::provider_label(&p);
            view! {
                <div class="guest-signin">
                    <Icon ico=Ico::KeyRound size=14.0 />
                    <span class="guest-signin-t">{format!("{name} isn’t signed in here yet.")}</span>
                    <Button label="Sign in" on_press=Callback::new(move |_| {
                        signin::open_sign_in(signin::SignInTarget {
                            host_id: app.hosts.active_id.get_untracked(),
                            provider: p.clone(),
                            ..Default::default()
                        });
                    }) />
                </div>
            }
        }).collect_view()}
    }
}

/// What the daemon says about each copied sign-in that no longer works.
fn copied_ended(snapshot: &serde_json::Value, me: &guest::Me) -> Vec<String> {
    let copied = |p: &serde_json::Value| {
        me.grants
            .iter()
            .any(|g| *p == *g.provider && g.login.as_deref() == Some("copied"))
    };
    snapshot["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["status"] == "error" && copied(&e["provider"]))
        .filter_map(|e| e["error"].as_str().map(str::to_owned))
        .collect()
}

/// Which of `providers` have no signed-in account in a `provider.account.list` answer.
fn signed_out(list: &serde_json::Value, providers: &[String]) -> Vec<String> {
    let on = |p: &str| {
        list["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|a| a["provider"] == *p && a["authenticated"] == true)
    };
    providers.iter().filter(|p| !on(p)).cloned().collect()
}

#[component]
fn GuestNote(
    ico: Ico,
    #[prop(into)] title: String,
    #[prop(into)] note: String,
    #[prop(optional)] children: Option<Children>,
) -> impl IntoView {
    view! {
        <div class="guest-note m-enter">
            <Icon ico=ico size=26.0 stroke=1.4 class="faint" />
            <span class="t-display detail-title">{title}</span>
            <span class="detail-note">{note}</span>
            {children.map(|c| c())}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copied_sign_in_that_ended_says_so() {
        let snap = json!({ "entries": [
            { "provider": "claude", "status": "error", "error": "Expired. Make another." },
            { "provider": "codex", "status": "error", "error": "Not signed in" },
        ] });
        let me = guest::from_info(&json!({ "guest": { "grants": [
            { "provider": "claude", "login": "copied" },
            { "provider": "codex", "login": "guest" },
        ] } }))
        .unwrap();
        assert_eq!(copied_ended(&snap, &me), ["Expired. Make another."]);
    }

    #[test]
    fn only_the_signed_out_ones_ask() {
        let list = json!({ "accounts": [
            { "provider": "codex", "authenticated": false },
            { "provider": "claude", "authenticated": true },
        ] });
        let all = ["claude", "codex", "antigravity"].map(str::to_owned);
        assert_eq!(signed_out(&list, &all), ["codex", "antigravity"]);
    }

    #[test]
    fn subagents_and_archived_chats_are_left_out() {
        let s = |id: &str, extra: serde_json::Value| {
            let mut a = json!({ "id": id, "provider": "claude", "cwd": "/x", "status": "idle",
                "createdAt": "t", "updatedAt": "t", "pendingPermissions": [], "capabilities": {} });
            for (k, v) in extra.as_object().unwrap() {
                a[k] = v.clone();
            }
            Session::from_entry(&a, None).unwrap()
        };
        let list = chats(vec![
            s("mine", json!({})),
            s("child", json!({ "labels": { PARENT_LABEL: "mine" } })),
            s("old", json!({ "archivedAt": "2026-12-01T00:00:00Z" })),
        ]);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].agent.id, "mine");
    }
}

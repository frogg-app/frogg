//! The open session's chat (ui-next `components/Chat.tsx`): header, sub-work strip, the timeline
//! (windowed, bottom-anchored, with load-earlier), pending permissions, the live activity line
//! and the composer.

mod attention;
mod chips;
mod ci_cards;
pub mod composer;
mod composer_fit;
mod composer_size;
mod cwd;
mod devserver;
mod dictation;
mod discord;
pub mod item;
mod lightbox;
pub mod mentions;
mod notices;
pub(crate) mod origin;
pub mod people;
mod permission;
pub mod place;
mod plugin_message;
mod queued;
mod quote;
mod quote_editor;
mod relay;
pub(crate) mod reveal;
mod scroll_lock;
pub(crate) mod sender;
pub mod session_menu;
pub mod session_state;
pub(crate) mod subwork;
mod sync_strip;
pub mod tool;
pub mod usage_slot;

use frogg_client_core::DaemonClient;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::components::{Ico, Icon, StatusGlyph};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::timeline::{self, Entry};
use crate::state::{bucket_of, waiting_on, Bucket, Conn};

pub use composer::Composer;
// For the composer's agent controls (slice 7b places them).
#[allow(unused_imports)]
pub use chips::{AccountChip, ProviderChip};
pub use item::TimelineItem;
pub use lightbox::Lightbox;
pub use notices::{ComposerNotices, Viewers};
pub use permission::{request_body, PermissionCard};

/// Rows rendered at first; "Show earlier" widens the window before asking the host for more.
const WINDOW: usize = 120;
const WINDOW_STEP: usize = 100;
const PARENT_LABEL: &str = "frogg.parent-agent-id";

pub(crate) fn toast_err(title: &str, e: impl std::fmt::Display) {
    crate::state::get()
        .toasts
        .push(Toast::new(ToastKind::Error, title).detail(e.to_string()));
}

/// The active host's client, or a toast saying there is none.
pub(crate) fn client_or_toast() -> Option<DaemonClient> {
    let c = crate::state::get().conn.client();
    if c.is_none() {
        toast_err("Not connected", "Not connected to a host");
    }
    c
}

pub fn provider_label(p: &str) -> String {
    match p {
        "claude" => "Claude".into(),
        "codex" => "Codex".into(),
        "gemini" => "Gemini".into(),
        "antigravity" => "Antigravity".into(),
        "opencode" => "OpenCode".into(),
        "copilot" => "Copilot".into(),
        "cursor" => "Cursor".into(),
        "amp" => "Amp".into(),
        other => {
            let mut c = other.chars();
            c.next()
                .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                .unwrap_or_default()
        }
    }
}

fn bucket_text(b: Bucket) -> &'static str {
    match b {
        Bucket::Needs => "Needs you",
        Bucket::Failed => "Failed",
        Bucket::Review => "Done",
        Bucket::Working => "Working",
        Bucket::Idle => "Idle",
    }
}

/// What the agent is doing now, from the last timeline row.
fn activity(last: Option<&Entry>, waiting: bool) -> String {
    if waiting {
        return "Waiting for you".into();
    }
    match last {
        Some(e) if e.kind() == "tool_call" && e.str("status") == Some("running") => {
            let d = e
                .item
                .get("detail")
                .and_then(|d| d.get("type"))
                .and_then(Value::as_str);
            match d {
                Some("shell") => "Running a command".into(),
                Some("read") => "Reading files".into(),
                Some("edit") => "Editing".into(),
                Some("write") => "Writing".into(),
                Some("search") => "Searching".into(),
                Some("fetch") => "Fetching".into(),
                Some("sub_agent") => "Running a subagent".into(),
                _ => format!("Using {}", e.str("name").unwrap_or("a tool")),
            }
        }
        Some(e) if e.kind() == "assistant_message" => "Writing".into(),
        Some(e) if e.is_compacting() => "Compacting".into(),
        _ => "Thinking".into(),
    }
}

/// The open session's chat. `agent_id` is on the active host.
#[component]
pub fn Chat(
    agent_id: String,
    #[prop(optional_no_strip)] on_back: Option<Callback<()>>,
    /// In a side chat's window: only the conversation and the composer.
    #[prop(optional)]
    side: bool,
) -> impl IntoView {
    let app = crate::state::get();
    let host = app.hosts.active_id.get_untracked().unwrap_or_default();
    let tl = timeline::get(&host, &agent_id);
    let id = StoredValue::new(agent_id.clone());

    let session = {
        let h = host.clone();
        Memo::new(move |_| app.agents.get(&h, &id.get_value()))
    };
    tool::provide_image_root(
        host.clone(),
        Signal::derive(move || session.with(|s| s.as_ref().map(|s| s.agent.cwd.clone()))),
    );
    let online = Memo::new(move |_| app.conn.active_link().conn == Conn::Online);
    let provider = Memo::new(move |_| {
        session
            .get()
            .map(|s| provider_label(&s.agent.provider))
            .unwrap_or_default()
    });
    let running = Memo::new(move |_| session.get().is_some_and(|s| s.agent.status == "running"));
    let perms = Memo::new(move |_| {
        session
            .get()
            .map(|s| s.agent.pending_permissions)
            .unwrap_or_default()
    });
    provide_context(tool::OutputSource {
        host: StoredValue::new(host.clone()),
        agent: id,
        tl: StoredValue::new(tl.clone()),
    });
    let work = subwork::SubWork::new();
    // A subagent row in the session list opens its details here.
    Effect::new(move |_| {
        let Some((parent, sub)) = app.ui.open_sub.get() else {
            return;
        };
        if parent == id.get_value() {
            work.detail.set(Some(sub));
            app.ui.open_sub.set(None);
        }
    });
    if !side {
        Effect::new(move |_| subwork::open_detail().set(work.detail.get()));
        on_cleanup(|| subwork::open_detail().set(None));
    }
    // Tool rows settle calls the timeline left "running" once the agent is no longer working.
    provide_context(subwork::TurnLive(Signal::derive(move || {
        session.with(|s| {
            s.as_ref()
                .map(|s| matches!(s.agent.status.as_str(), "running" | "initializing"))
        })
    })));

    // Subscribe and fetch the tail whenever the host is (back) online; drop the listeners on
    // close or before the next connection's.
    let listeners = StoredValue::new_local(None::<(DaemonClient, String, u64, u64)>);
    let drop_listeners = move || {
        if let Some((c, agent, a, b)) = listeners.try_update_value(Option::take).flatten() {
            timeline::unlisten(&c, a, &agent);
            c.unsubscribe(b);
        }
    };
    {
        let tl = tl.clone();
        let host = host.clone();
        Effect::new(move |_| {
            let on = online.get();
            // A host switch or a new route swaps the client: listen on the new one.
            app.hosts.active_id.track();
            let _ = app.conn.active_link().server_id;
            drop_listeners();
            if !on {
                return;
            }
            let Some(client) = app.conn.client() else {
                return;
            };
            let agent = id.get_value();
            let a = timeline::listen(&client, tl.clone(), agent.clone());
            let b = subwork::listen(&client, host.clone(), agent.clone(), work);
            listeners.set_value(Some((client.clone(), agent.clone(), a, b)));
            work.load(&client, &agent);
            spawn_local(timeline::open(client, tl.clone(), agent));
        });
    }
    on_cleanup(drop_listeners);
    // Seen = open in a visible, focused window (ui-next `daemon/attention.ts`): clears "Ready to
    // review" on open, on returning to the window and on a finish in front of the user; typing
    // clears it too (below). Permission requests are answered, never marked read. One request per
    // raised flag (agent + attentionTimestamp) while it is in flight.
    let window_active = RwSignal::new(attention::window_active());
    {
        let update = move || window_active.set(attention::window_active());
        let a = window_event_listener(leptos::ev::focus, move |_| update());
        let b = window_event_listener(leptos::ev::blur, move |_| update());
        let c = window_event_listener(leptos::ev::visibilitychange, move |_| update());
        on_cleanup(move || {
            a.remove();
            b.remove();
            c.remove();
        });
    }
    let mark_seen = move || {
        let Some(s) = session.get_untracked() else {
            return;
        };
        if !online.get_untracked() {
            return;
        }
        attention::clear(&s.agent);
    };
    Effect::new(move |_| {
        session.track();
        if online.get() && window_active.get() {
            mark_seen();
        }
    });

    // Windowing: the newest `window` rows render; older ones wait behind "Show earlier".
    let window = RwSignal::new(WINDOW);
    let rows = tl.rows.clone();
    let visible = Signal::derive(move || {
        let w = window.get();
        rows.with(|r| r[r.len().saturating_sub(w)..].to_vec())
    });
    cwd::provide(
        visible,
        Signal::derive(move || session.with(|s| s.as_ref().map(|s| s.agent.cwd.clone()))),
    );
    let rows = tl.rows.clone();
    let hidden = move || rows.with(Vec::len).saturating_sub(window.get());
    let rows = tl.rows.clone();
    let last_key = Memo::new(move |_| rows.with(|r| r.last().map(|x| x.uid)));
    let rows = tl.rows.clone();
    provide_context(queued::QueuedRows(Memo::new(move |_| {
        let run = running.get();
        rows.with(|r| queued::queued_uids(r, run))
    })));
    let viewer = sender::viewer_memo();
    let all_rows = tl.rows.clone();
    sender::provide_today();
    provide_context(sender::SenderCtx {
        viewer,
        runs: Memo::new(move |_| visible.with(|r| sender::row_runs(r))),
        shared: Memo::new(move |_| {
            let v = viewer.get();
            all_rows.with(|r| sender::has_others(r, v.as_ref()))
        }),
    });
    // Copy and Fork under each turn's reply; Retry and Clean cut under the last one while idle.
    {
        let rows = tl.rows.clone();
        let turns = Memo::new(move |_| {
            rows.with(|r| {
                timeline::with_settled(r, |entries| {
                    item::reply_turns(
                        r.iter()
                            .zip(entries)
                            .map(|(x, e)| (x.uid, e.kind(), e.text())),
                    )
                })
            })
        });
        provide_context(item::ReplyActs {
            agent_id: id,
            session,
            turns,
            idle: Signal::derive(move || {
                !side
                    && session.with(|s| {
                        s.as_ref().is_some_and(|s| {
                            !matches!(s.agent.status.as_str(), "running" | "initializing")
                        })
                    })
            }),
        });
    }

    // Bottom anchoring: follow new content while pinned; scrolled up, keep what is on screen
    // still while content changes (rows added above, streaming, images).
    let lock = scroll_lock::ScrollLock::new();
    let scroller = lock.scroller;
    // Back from a file one of its links opened: the same rows at the same offset.
    if let Some(back) = place::take(&id.get_value()) {
        if back.detail.is_some() {
            work.detail.set(back.detail);
        }
        if let Some((first, top)) = back.scroll {
            let older = tl
                .rows
                .with_untracked(|r| r.iter().position(|x| x.uid == first).map(|i| r.len() - i));
            if let Some(n) = older {
                window.set(n.max(WINDOW));
                lock.start_at(top);
            }
        }
    }
    {
        let rows = tl.rows.clone();
        on_cleanup(move || {
            let first = rows.with_untracked(|r| {
                let w = window.try_get_untracked().unwrap_or(WINDOW);
                r.get(r.len().saturating_sub(w)).map(|x| x.uid)
            });
            place::save(place::Place {
                agent: id.try_get_value().unwrap_or_default(),
                detail: work.detail.try_get_untracked().flatten(),
                scroll: first.zip(lock.place()),
            });
        });
    }
    let on_scroll = move |_| lock.on_scroll();
    let keep_place = move || lock.keep_place();
    {
        let tick = tl.tick.clone();
        Effect::new(move |_| {
            tick.track();
            window.track();
            perms.track();
            running.track();
            lock.settle();
        });
    }
    // Scrolled up, the button back to the end says when messages came in meanwhile.
    let unseen = RwSignal::new(false);
    Effect::new(move |prev: Option<Option<u64>>| {
        let last = last_key.get();
        if prev.is_some_and(|p| p != last) && lock.away.get_untracked() {
            unseen.set(true);
        }
        last
    });
    Effect::new(move |_| {
        if !lock.away.get() {
            unseen.set(false);
        }
    });
    let show_earlier = {
        let tl = tl.clone();
        move || {
            keep_place();
            let total = tl.rows.with_untracked(Vec::len);
            if total > window.get_untracked() {
                window.update(|w| *w += WINDOW_STEP);
            } else if let Some(c) = app.conn.client() {
                window.update(|w| *w += timeline::PAGE_LIMIT as usize);
                timeline::load_older(c, tl.clone(), id.get_value());
            }
        }
    };
    let has_older = tl.has_older.clone();
    let loading_older = tl.loading_older.clone();
    let can_show_earlier = move || hidden() > 0 || has_older.get();

    let loaded = tl.loaded.clone();
    let rows = tl.rows.clone();
    let error = tl.error.clone();
    let failed = tl.error.clone();
    let empty_note = move || {
        (loaded.get() && failed.with(Option::is_none) && rows.with(Vec::is_empty) && !running.get())
            .then(|| {
                let note = if side {
                    "ask about the session · closing deletes this chat"
                } else {
                    "no messages yet · say what to do below"
                };
                view! { <div class="tl-empty t-label">{note}</div> }
            })
    };
    let loaded = tl.loaded.clone();
    let loading = move || {
        (!loaded.get()).then(|| {
            let text = if online.get() {
                "loading the conversation"
            } else {
                "connecting to the host"
            };
            view! {
                // Shaped like a conversation: a prompt on the right, a reply's lines on the left.
                <div class="tl-loading" aria-busy="true">
                    <span class="t-label m-shimmer-text">{text}</span>
                    <div class="tl-skel user"><div class="skel-bar sweep" style="width:46%"></div></div>
                    <div class="tl-skel">
                        <div class="skel-bar sweep" style="width:88%"></div>
                        <div class="skel-bar sweep" style="width:94%"></div>
                        <div class="skel-bar sweep" style="width:62%"></div>
                    </div>
                    <div class="tl-skel call"><div class="skel-bar sweep" style="width:38%"></div></div>
                    <div class="tl-skel">
                        <div class="skel-bar sweep" style="width:80%"></div>
                        <div class="skel-bar sweep" style="width:52%"></div>
                    </div>
                </div>
            }
        })
    };
    let rows = tl.rows.clone();
    // A memo: streamed text leaves the line, and its animations, alone.
    let doing = Memo::new(move |_| {
        (running.get() && online.get()).then(|| {
            let waiting = !perms.with(Vec::is_empty);
            let text = rows.with(|r| match r.last() {
                Some(x) => x.entry.with(|e| activity(Some(e), waiting)),
                None => activity(None, waiting),
            });
            (waiting, text)
        })
    });
    let thinking = move || {
        doing.get().map(|(waiting, text)| {
            view! {
                <div class="tl-thinking">
                    <StatusGlyph bucket=if waiting { Bucket::Needs } else { Bucket::Working } size=8.0 />
                    <span class=if waiting { "t-mono tl-waiting" } else { "t-mono m-shimmer-text" }>{text}</span>
                </div>
            }
        })
    };
    let loaded_for_state = tl.loaded.clone();
    let all_rows = Signal::from(tl.rows.clone());
    let phone = app.viewport.form_factor.get_untracked() == crate::theme::layout::FormFactor::Phone;
    let typing = RwSignal::new(false);
    Effect::new(move |_| {
        if typing.get() {
            mark_seen();
        }
    });
    // Stale while revalidate: cached rows show at once; a slim bar under the header says the
    // view is still catching up with the host and fades once it is in sync.
    let catching_up = {
        let (loaded, syncing) = (tl.loaded.clone(), tl.syncing.clone());
        Memo::new(move |_| loaded.get() && syncing.get() > 0)
    };
    // Rows that come in once the chat is up are new, and are revealed from their first word; those
    // it opens with, or catches up on, are history.
    let (live_loaded, live_syncing) = (tl.loaded.clone(), tl.syncing.clone());
    let opened = StoredValue::new(false);
    set_timeout(
        move || {
            opened.try_set_value(true);
        },
        std::time::Duration::from_millis(400),
    );
    let host_for_detail = host.clone();
    let strip_tl = tl.clone();
    let strip_host = host.clone();
    view! {
        <div class="chat" class:phone=phone>
            {(!side).then(|| view! { <ChatHead session=session on_back=on_back rows=all_rows work=work /> })}
            <div class="chat-sync" class:on=catching_up role="progressbar" aria-label="Updating the conversation" aria-hidden=move || (!catching_up.get()).to_string()></div>
            <sync_strip::SyncStrip host=strip_host tl=strip_tl agent_id=agent_id.clone() />
            {move || match work.detail.get() {
                Some(sub) => view! {
                    <subwork::SubWorkDetail
                        host=host_for_detail.clone()
                        parent=id.get_value()
                        id=sub
                        work=work
                        provider=provider
                    />
                }
                .into_any(),
                None => ().into_any(),
            }}
            <div class="chat-main" class:hidden=move || work.detail.with(Option::is_some)>
                <subwork::SubWorkStrip work=work />
                <div class="chat-scroll-wrap">
                {(!phone).then(|| view! {
                    <crate::shell::sizer::Sizer pane=crate::theme::pane_sizes::Pane::Chat start=true />
                    <crate::shell::sizer::Sizer pane=crate::theme::pane_sizes::Pane::Chat />
                })}
                <div class="chat-scroll" node_ref=scroller on:scroll=on_scroll>
                    <div class="chat-body" on:click=lightbox::on_image_click>
                        <Show when=can_show_earlier.clone()>
                            <button class="tl-earlier t-mono" on:click={
                                let f = show_earlier.clone();
                                move |_| f()
                            }>
                                {
                                    let loading_older = loading_older.clone();
                                    move || if loading_older.get() { "Loading…".to_owned() } else { "Show earlier messages".to_owned() }
                                }
                            </button>
                        </Show>
                        {loading}
                        {move || error.get().map(|e| view! { <div class="tl-error t-mono">{format!("Could not load the conversation: {e}")}</div> })}
                        {empty_note}
                        <For
                            each=move || visible.get()
                            key=|r| r.uid
                            children=move |r| {
                                let uid = r.uid;
                                let streaming = Signal::derive(move || {
                                    running.get() && last_key.get() == Some(uid)
                                });
                                let fresh = opened.get_value()
                                    && live_loaded.get_untracked()
                                    && live_syncing.get_untracked() == 0
                                    && last_key.get_untracked() == Some(uid);
                                view! { <TimelineItem entry=r.entry provider=provider streaming=streaming uid=uid fresh=fresh /> }
                            }
                        />
                        // Keyed on the request id, so a live agent update keeps a half-typed reply.
                        <For
                            each=move || perms.get()
                            key=|p| p.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()
                            children=move |p| {
                                let mode = session.get_untracked().and_then(|s| {
                                    let cur = s.agent.raw.get("currentModeId")?.as_str()?.to_owned();
                                    s.agent.raw.get("availableModes")?.as_array()?.iter()
                                        .find(|m| m.get("id").and_then(Value::as_str) == Some(cur.as_str()))?
                                        .get("label")?.as_str().map(str::to_owned)
                                });
                                match mode {
                                    Some(m) => view! { <PermissionCard agent_id=id.get_value() p=p mode=m /> }.into_any(),
                                    None => view! { <PermissionCard agent_id=id.get_value() p=p /> }.into_any(),
                                }
                            }
                        />
                        {thinking}
                        <Show when=move || !running.get() && loaded_for_state.get()>
                            <session_state::SessionState session=session online=online rows=all_rows work=work />
                        </Show>
                    </div>
                </div>
                <Show when=move || lock.away.get()>
                    <button class="tl-latest m-enter" class:fresh=unseen on:click=move |_| lock.follow()>
                        <Icon ico=Ico::ArrowDown size=13.0 />
                        <span>{move || crate::i18n::t(if unseen.get() { "chat.new_messages" } else { "chat.to_latest" })}</span>
                    </button>
                </Show>
                {(!side).then(|| view! {
                    <item::SelectionChip session=session />
                    <ci_cards::FloatingCiCards cwd=Signal::derive(move || session.with(|s| s.as_ref().map(|s| s.agent.cwd.clone()))) />
                })}
                </div>
                <div class="chat-composer">
                    {(!side).then(|| view! {
                        <Viewers agent_id=agent_id.clone() online=online typing=typing />
                        <ComposerNotices session=session />
                    })}
                    <Composer
                        agent_id=agent_id.clone()
                        session=session
                        rows=all_rows
                        typing=typing
                        online=online
                        provider=provider
                        compact=phone || side
                        side=side
                    />
                </div>
            </div>
        </div>
    }
}

#[component]
fn ChatHead(
    session: Memo<Option<crate::state::Session>>,
    on_back: Option<Callback<()>>,
    rows: Signal<Vec<timeline::Row>>,
    work: subwork::SubWork,
) -> impl IntoView {
    // Between turns, with nothing left to do until a build is over.
    let awaits_build = Memo::new(move |_| {
        session.with(|s| s.as_ref().is_some_and(|s| s.agent.status != "running"))
            && work.items.with(|l| subwork::model::only_builds(l))
    });
    let waiting =
        Memo::new(move |_| session.with(|s| s.as_ref().and_then(|s| waiting_on(&s.agent))));
    // How long the oldest of them has run; from the timeline when the daemon does not say.
    let waited = move || {
        let since = waiting
            .get()?
            .since
            .as_deref()
            .and_then(subwork::model::iso_ms);
        let since = since.or_else(|| {
            work.items.with(|l| {
                l.iter()
                    .filter(|i| {
                        i.kind == subwork::model::Kind::BackgroundTask
                            && i.status == subwork::model::Status::Running
                    })
                    .filter_map(|i| i.started_at)
                    .min_by(f64::total_cmp)
            })
        })?;
        Some(subwork::model::elapsed(since, work.now.get()))
    };
    // The whole first prompt line when the title is the daemon's cut-off prefix of it.
    let first_prompt = Memo::new(move |_| {
        rows.with(|r| {
            r.iter()
                .find(|x| x.entry.with_untracked(|e| e.kind() == "user_message"))
                .map(|x| x.entry.with(|e| e.text().to_owned()))
        })
    });
    let header = Memo::new(move |_| {
        let title = session
            .get()
            .map(|s| s.agent.title_or_untitled())
            .unwrap_or_else(|| "Session".into());
        session_state::header_title(&title, first_prompt.get().as_deref())
    });
    let app = crate::state::get();
    let crumb = move || {
        session.get().map(|s| {
            let branch = s
                .project
                .as_ref()
                .filter(|p| p.checkout.get("isGit").and_then(Value::as_bool) == Some(true))
                .and_then(|p| p.checkout.get("currentBranch").and_then(Value::as_str))
                .map(str::to_owned);
            [s.project.as_ref().map(|p| p.project_name.clone()), branch]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" / ")
        })
    };
    let parent = move || {
        let s = session.get()?;
        let pid = s
            .agent
            .raw
            .get("labels")
            .and_then(|l| l.get(PARENT_LABEL))
            .and_then(Value::as_str)?
            .to_owned();
        let host = app.active_host()?;
        let title = app.agents.get(&host, &pid)?.agent.title_or_untitled();
        Some(view! {
            <button class="chat-parent" on:click=move |_| app.ui.select(Some(pid.clone()))>
                <Icon ico=Ico::CornerLeftUp size=11.0 />
                <span>{format!("Subagent of {title}")}</span>
            </button>
        })
    };
    let bucket = Memo::new(move |_| {
        session
            .get()
            .map(|s| bucket_of(&s.agent))
            .unwrap_or(Bucket::Idle)
    });
    view! {
        <div class="chat-head">
            <div class="chat-crumbs">
                <span class="t-mono chat-crumb">{crumb}</span>
                {parent}
            </div>
            <div class="chat-title-row">
                {on_back.map(|b| view! {
                    <button class="icon-btn" aria-label="Back" on:click=move |_| b.run(())>
                        <Icon ico=Ico::ArrowLeft size=18.0 />
                    </button>
                })}
                {move || {
                    // Rebuilt only when the text changes, so the reveal plays once per title.
                    let full = header.get();
                    let tip = full.clone();
                    view! { <span class="t-display chat-title chat-title-reveal" title=tip>{full}</span> }
                }}
                {(!crate::state::guest::on_untracked()).then(|| view! { <devserver::DevServerChip session=session /> })}
                <usage_slot::UsageSlot session=session host=usage_slot::UsageHost::Header />
                <session_menu::SessionMenu session=session rows=rows />
            </div>
            <div class="chat-sub">
                <StatusGlyph bucket=bucket size=7.0 />
                <span class=move || format!("chat-bucket b-{}", bucket.get().id())>{move || match bucket.get() {
                    Bucket::Working if awaits_build.get() => "Waiting for build".to_owned(),
                    b => waiting.get().map_or_else(|| bucket_text(b).to_owned(), |w| w.text()),
                }}</span>
                {move || waited().map(|t| view! { <span class="chat-sub-t t-mono">{t}</span> })}
                <span class="faint">"·"</span>
                <span class="chat-sub-t">{move || session.get().map(|s| provider_label(&s.agent.provider))}</span>
                {move || session.get().map(|s| s.agent.model_label()).filter(|m| m != "default").map(|m| view! {
                    <span class="faint">"·"</span>
                    <span class="chat-sub-t">{m}</span>
                })}
            </div>
        </div>
    }
}

/// What an archived chat's header shows, from its saved transcript.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ArchivedHead {
    pub title: String,
    pub project: String,
    pub branch: Option<String>,
    pub status: String,
    pub provider: String,
    pub model: Option<String>,
}

/// An archived chat's header: the way back, the title, and what it was. `children` are its
/// actions, at the end of the title row. Only the title shows until the rest is read.
#[component]
pub fn ArchivedHeader(
    #[prop(into)] head: Signal<ArchivedHead>,
    on_back: Callback<()>,
    children: Children,
) -> impl IntoView {
    let crumb = move || {
        let h = head.get();
        [Some(h.project), h.branch]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" / ")
    };
    let title = move || head.with(|h| h.title.clone());
    let sub = move || {
        let h = head.get();
        if h.provider.is_empty() {
            return view! { <span class="chat-sub-t">"read only"</span> }.into_any();
        }
        let bucket = match h.status.as_str() {
            "error" | "failed" => Bucket::Failed,
            "running" | "initializing" => Bucket::Working,
            _ => Bucket::Review,
        };
        let model = h.model.filter(|m| !m.is_empty() && m != "default");
        view! {
            <StatusGlyph bucket=bucket size=7.0 />
            <span class=format!("chat-bucket b-{}", bucket.id())>{bucket_text(bucket)}</span>
            <span class="faint">"·"</span>
            <span class="chat-sub-t">{provider_label(&h.provider)}</span>
            {model.map(|m| view! {
                <span class="faint">"·"</span>
                <span class="chat-sub-t">{m}</span>
            })}
            <span class="faint">"·"</span>
            <span class="chat-sub-t">"read only"</span>
        }
        .into_any()
    };
    view! {
        <div class="chat-head">
            <div class="chat-crumbs"><span class="t-mono chat-crumb">{crumb}</span></div>
            <div class="chat-title-row">
                <button class="icon-btn ac-back" aria-label="Back to the archive" title="Back to the archive · esc" on:click=move |_| on_back.run(())>
                    <Icon ico=Ico::ArrowLeft size=18.0 />
                </button>
                <span class="t-display chat-title" title=title>{title}</span>
                {children()}
            </div>
            <div class="chat-sub">{sub}</div>
        </div>
    }
}

/// An archived session's saved timeline (`entries`: `{seq, timestamp, item}` in conversation
/// order), read only, through the same rows as the live [`Chat`]: user cards with their
/// sender, tool rows, and clean cuts in place, expandable to their summary.
#[component]
pub fn ArchivedTimeline(
    tl: timeline::Timeline,
    /// The provider's id.
    provider: String,
    /// Loads the page before the first row (`Timeline::prepend`).
    on_earlier: Callback<()>,
) -> impl IntoView {
    let provider = provider_label(&provider);
    let rows = tl.rows.clone();
    let rows_all = tl.rows.clone();
    let shared = Memo::new(move |_| {
        rows_all.with(|r| {
            r.iter()
                .any(|x| x.entry.with_untracked(|e| e.item.get("sender").is_some()))
        })
    });
    let runs_src = tl.rows.clone();
    sender::provide_today();
    provide_context(sender::SenderCtx {
        // No viewer: every sender is "someone", shown with their name like the live view does
        // for other people's messages.
        viewer: Memo::new(move |_| Some(sender::Viewer::default())),
        runs: Memo::new(move |_| runs_src.with(|r| sender::row_runs(r))),
        shared,
    });
    let lock = scroll_lock::ScrollLock::new();
    let scroller = lock.scroller;
    let on_scroll = move |_| lock.on_scroll();
    {
        let tick = tl.tick.clone();
        Effect::new(move |_| {
            tick.track();
            lock.settle();
        });
    }
    let has_older = tl.has_older.clone();
    let loading_older = tl.loading_older.clone();
    let provider_sig = Signal::derive({
        let p = provider.clone();
        move || p.clone()
    });
    view! {
        <div class="chat-main">
            <div class="chat-scroll-wrap">
                <div class="chat-scroll" node_ref=scroller on:scroll=on_scroll>
                    <div class="chat-body" on:click=lightbox::on_image_click>
                        <Show when=move || has_older.get()>
                            <button class="tl-earlier t-mono" on:click=move |_| {
                                lock.keep_place();
                                on_earlier.run(());
                            }>
                                {
                                    let loading_older = loading_older.clone();
                                    move || if loading_older.get() { "Loading…" } else { "Show earlier messages" }
                                }
                            </button>
                        </Show>
                        <For
                            each=move || rows.get()
                            key=|r| r.uid
                            children=move |r| {
                                view! { <TimelineItem entry=r.entry provider=provider_sig streaming=false uid=r.uid /> }
                            }
                        />
                    </div>
                </div>
            </div>
        </div>
    }
}

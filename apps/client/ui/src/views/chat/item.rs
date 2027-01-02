//! One timeline row (ui-next `chat/TimelineItem.tsx`, `chat/UserMessage.tsx`): a user bubble, an
//! assistant reply in markdown, reasoning, a tool call, a todo list, an error or a compaction.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use super::discord::{DiscordBubbles, RelayItem};
use super::mentions::{AgentText, SenderChip};
use super::origin::{self, Align, OutgoingSend};
use super::plugin_message::{MessagePlugin, PluginBubbles};
use super::queued::QueuedRows;
use super::quote::UserText;
use super::relay::{parse_peer_message, parse_relay, split_images, PeerMessage, Piece, Relay};
use super::reveal::RevealReply;
use super::sender::{MsgTime, RunPos, Sender, SenderCtx, SenderMessage, StepTime};
use super::tool::ToolCall;
use crate::components::{Ico, Icon};
use crate::state::timeline::{sent, Entry};
use frogg_render::markdown::{FilePath, HostImage};

/// Links in rendered markdown: service URLs (a local port) go through the Service URLs
/// choice, pull/merge request links follow "Pull requests open in", the rest open outside.
pub fn on_link() -> Callback<String> {
    Callback::new(|href: String| match classify_link(&href) {
        _ if crate::shell::agent_link::parse(&href).is_some() => {
            if let Some(t) = crate::shell::agent_link::parse(&href) {
                let known = super::mentions::known_sessions_untracked();
                let target = match known.into_iter().find(|k| k.id == t.agent_id) {
                    Some(k) => super::mentions::Target::Local(k),
                    None => super::mentions::Target::Link(t),
                };
                super::mentions::open(&target);
            }
        }
        // No tools and no service dialog in a sandbox.
        _ if crate::state::guest::on_untracked() => crate::native::open_external(&href),
        Link::Service(port) => {
            crate::views::panels::hosts::service_url::open_service_url(&href, None, port)
        }
        Link::Pr if crate::state::get().prefs.get_untracked::<String>("prLinks") == "tool" => {
            crate::state::get().ui.set_tool(crate::state::ui::Tool::Prs)
        }
        _ => crate::native::open_external(&href),
    })
}

/// File paths in rendered markdown open in the Files tool.
pub fn on_path() -> Callback<FilePath> {
    Callback::new(crate::views::panels::files::open_path)
}

/// The full path a reply's path points at, shown on hover.
pub fn path_title() -> Callback<String, String> {
    Callback::new(crate::views::panels::files::full_path)
}

#[derive(Debug, PartialEq)]
enum Link {
    Service(Option<u16>),
    Pr,
    Other,
}

fn classify_link(href: &str) -> Link {
    let Some(rest) = href
        .strip_prefix("http://")
        .or_else(|| href.strip_prefix("https://"))
    else {
        return Link::Other;
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.ends_with(']') || authority.starts_with('[') => {
            (h, p.parse::<u16>().ok())
        }
        _ => (authority, None),
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if matches!(host, "localhost" | "127.0.0.1" | "0.0.0.0" | "::1") || host.ends_with(".localhost")
    {
        return Link::Service(port);
    }
    let segs: Vec<&str> = path
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .split('/')
        .collect();
    let is_pr = segs
        .windows(2)
        .any(|w| matches!(w[0], "pull" | "merge_requests") && w[1].parse::<u64>().is_ok());
    if is_pr {
        Link::Pr
    } else {
        Link::Other
    }
}

#[cfg(test)]
mod link_tests {
    use super::{classify_link, Link};

    #[test]
    fn classifies_links() {
        assert_eq!(
            classify_link("http://localhost:3000/x"),
            Link::Service(Some(3000))
        );
        assert_eq!(classify_link("http://127.0.0.1/"), Link::Service(None));
        assert_eq!(classify_link("https://github.com/a/b/pull/12"), Link::Pr);
        assert_eq!(
            classify_link("https://gitlab.com/a/b/-/merge_requests/3#n"),
            Link::Pr
        );
        assert_eq!(classify_link("https://example.com/pull/x"), Link::Other);
        assert_eq!(classify_link("mailto:a@b.c"), Link::Other);
    }
}

/// Each turn's closing reply: `(reply uid, the prompt that started its turn)`, oldest first.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct ReplyTurns {
    pub ends: Vec<(u64, Option<String>)>,
}

impl ReplyTurns {
    fn find(&self, uid: u64) -> Option<&(u64, Option<String>)> {
        self.ends.iter().find(|(u, _)| *u == uid)
    }

    fn is_last(&self, uid: u64) -> bool {
        self.ends.last().is_some_and(|(u, _)| *u == uid)
    }
}

/// The closing reply of each turn from `(uid, kind, text)` rows: the last assistant message
/// before the next user message, with that turn's prompt.
pub fn reply_turns<'a>(rows: impl Iterator<Item = (u64, &'a str, &'a str)>) -> ReplyTurns {
    let mut ends = Vec::new();
    let mut prompt: Option<String> = None;
    let mut last: Option<u64> = None;
    for (uid, kind, text) in rows {
        match kind {
            "user_message" => {
                if let Some(u) = last.take() {
                    ends.push((u, prompt.clone()));
                }
                prompt = Some(text)
                    .filter(|t| !t.trim().is_empty())
                    .map(str::to_owned);
            }
            "assistant_message" => last = Some(uid),
            _ => {}
        }
    }
    if let Some(u) = last {
        ends.push((u, prompt));
    }
    ReplyTurns { ends }
}

/// What the reply actions need from the chat (provided by `Chat`, absent in sub-work views).
#[derive(Clone, Copy)]
pub struct ReplyActs {
    pub agent_id: StoredValue<String>,
    pub session: Memo<Option<crate::state::Session>>,
    pub turns: Memo<ReplyTurns>,
    pub idle: Signal<bool>,
}

/// The time, Copy and Fork under each turn's reply; Retry and Clean cut (which act on the conversation as it
/// stands) under the last one while the session is idle. The time always shows. Bracket themes show the buttons on hover; themes without the
/// author head (`data-author="none"`) always (CSS).
#[component]
fn ReplyActions(
    uid: u64,
    text: Signal<String>,
    message_id: Signal<Option<String>>,
    timestamp: Memo<Option<String>>,
    acts: ReplyActs,
) -> impl IntoView {
    let end = Memo::new(move |_| acts.turns.with(|t| t.find(uid).is_some()));
    let retry = Memo::new(move |_| {
        if !acts.idle.get() {
            return None;
        }
        acts.turns
            .with(|t| {
                t.is_last(uid)
                    .then(|| t.find(uid).and_then(|(_, p)| p.clone()))
            })
            .flatten()
    });
    let last = Memo::new(move |_| acts.turns.with(|t| t.is_last(uid)));
    // A reply without an id can only stand for the whole conversation, so only the last one may.
    let can_fork = Memo::new(move |_| {
        super::session_state::has_feature("agentForkContext")
            && (last.get() || message_id.with(Option::is_some))
    });
    let forking = RwSignal::new(false);
    let fork = move |_| {
        let Some(s) = acts.session.get_untracked() else {
            return;
        };
        fork_from(s, message_id.get_untracked(), forking, || {});
    };
    let can_cut = Memo::new(move |_| {
        last.get() && acts.idle.get() && super::session_state::has_feature("agentCleanCut")
    });
    let cutting =
        Memo::new(move |_| super::session_state::op_of(&acts.agent_id.get_value()).is_some());
    let cut = move |_| {
        use super::session_state as ops;
        let id = acts.agent_id.get_value();
        ops::run_session_op(
            &id.clone(),
            ops::cut_text(),
            ops::clean_cut(id, Default::default()),
        );
    };
    let copied = RwSignal::new(false);
    let copy = move |_| {
        let t = text.get_untracked();
        spawn_local(async move {
            match crate::native::clipboard_write(&t).await {
                Ok(()) => {
                    copied.set(true);
                    set_timeout(
                        move || {
                            let _ = copied.try_set(false);
                        },
                        std::time::Duration::from_millis(1400),
                    );
                }
                Err(e) => super::toast_err("Could not copy the reply", e),
            }
        });
    };
    let busy = RwSignal::new(false);
    let do_retry = move |_| {
        let Some(prompt) = retry.get_untracked() else {
            return;
        };
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        let agent = acts.agent_id.get_value();
        spawn_local(async move {
            if let Err(e) = super::composer::send(&agent, &prompt, &[], &[]).await {
                super::toast_err("Could not retry", e);
            }
            let _ = busy.try_set(false);
        });
    };
    view! {
        <Show when=move || end.get()>
            <div class="tl-reply-acts">
                <MsgTime iso=timestamp />
                <button
                    class="icon-btn tl-act"
                    aria-label="Copy reply"
                    title=move || if copied.get() { "Copied" } else { "Copy reply" }
                    on:click=copy
                >
                    <Icon ico=Signal::derive(move || if copied.get() { Ico::Check } else { Ico::Copy }) size=14.0 />
                </button>
                {move || retry.get().is_some().then(|| view! {
                    <button
                        class="icon-btn tl-act"
                        aria-label="Retry"
                        title="Retry"
                        disabled=move || busy.get()
                        on:click=do_retry
                    >
                        <Icon ico=Ico::RotateCcw size=14.0 />
                    </button>
                })}
                <Show when=move || can_fork.get()>
                    <button
                        class="icon-btn tl-act"
                        aria-label="Fork from here"
                        title="Fork from here"
                        disabled=move || forking.get()
                        on:click=fork
                    >
                        <Icon ico=Ico::Split size=14.0 />
                    </button>
                </Show>
                <Show when=move || can_cut.get()>
                    <button
                        class="icon-btn tl-act"
                        aria-label="Clean cut"
                        title="Clean cut: summarise, continue in a fresh context"
                        disabled=move || cutting.get()
                        on:click=cut
                    >
                        <Icon ico=Ico::Scissors size=14.0 />
                    </button>
                </Show>
            </div>
        </Show>
    }
}

#[cfg(test)]
mod reply_tests {
    use super::reply_turns;

    fn r(uid: u64, kind: &'static str, text: &'static str) -> (u64, &'static str, &'static str) {
        (uid, kind, text)
    }

    #[test]
    fn closing_reply_of_each_turn_with_its_prompt() {
        let t = reply_turns(
            vec![
                r(1, "user_message", "first"),
                r(2, "assistant_message", "a"),
                r(3, "tool_call", ""),
                r(4, "assistant_message", "b"),
                r(5, "user_message", "second"),
                r(6, "reasoning", ""),
                r(7, "assistant_message", "c"),
                r(8, "tool_call", ""),
            ]
            .into_iter(),
        );
        assert_eq!(
            t.ends,
            vec![(4, Some("first".into())), (7, Some("second".into()))]
        );
        assert!(t.is_last(7) && !t.is_last(4));
        let none = reply_turns(vec![r(1, "user_message", "x")].into_iter());
        assert!(none.ends.is_empty());
    }
}

/// Forks `session` up to `message_id` (all of it when `None`) and opens the new session.
fn fork_from(
    session: crate::state::Session,
    message_id: Option<String>,
    busy: RwSignal<bool>,
    done: impl FnOnce() + 'static,
) {
    if busy.get_untracked() {
        return;
    }
    busy.set(true);
    spawn_local(async move {
        match super::session_menu::fork(&session, message_id.as_deref()).await {
            Ok(id) => {
                done();
                crate::state::get().ui.select(Some(id));
            }
            Err(e) => super::toast_err("Fork failed", e),
        }
        let _ = busy.try_set(false);
    });
}

/// Where a timeline selection sits: its text, the message it lies in, and the chip's anchor.
#[derive(Clone, PartialEq)]
struct Picked {
    text: String,
    message_id: Option<String>,
    top: f64,
    left: f64,
}

/// The least distance of the chip's anchor from the window's top (chat header and chip height)
/// and left edge (half the chip's width).
const CHIP_TOP: f64 = 140.0;
const CHIP_SIDE: f64 = 90.0;

/// The nearest `[data-sel-msg]` element at or above `n`.
fn sel_message(n: Option<web_sys::Node>) -> Option<web_sys::Element> {
    use wasm_bindgen::JsCast;
    let mut n = n?;
    loop {
        if let Some(el) = n.dyn_ref::<web_sys::Element>() {
            return el.closest("[data-sel-msg]").ok().flatten();
        }
        n = n.parent_node()?;
    }
}

fn read_selection() -> Option<Picked> {
    let sel = web_sys::window()?.get_selection().ok()??;
    if sel.range_count() != 1 || sel.is_collapsed() {
        return None;
    }
    let text: String = sel.to_string().into();
    if text.trim().is_empty() {
        return None;
    }
    let range = sel.get_range_at(0).ok()?;
    let a = sel_message(range.start_container().ok())?;
    let b = sel_message(range.end_container().ok())?;
    if a != b {
        return None;
    }
    let r = range.get_bounding_client_rect();
    if r.width() == 0.0 && r.height() == 0.0 {
        return None;
    }
    let mid = a.get_attribute("data-sel-msg").filter(|m| !m.is_empty());
    Some(Picked {
        text,
        message_id: mid,
        // On screen even when the selection starts above the view or hugs a side.
        top: r.top().max(CHIP_TOP),
        left: (r.left() + r.width() / 2.0).max(CHIP_SIDE),
    })
}

/// Runs `f` on every `selectionchange` until the current owner is cleaned up. The event fires on
/// the document and does not bubble, so a window listener never hears it.
fn on_selection_change(f: impl Fn() + 'static) {
    use wasm_bindgen::{closure::Closure, JsCast};
    let doc = document();
    let cb = Closure::<dyn Fn()>::new(f);
    let _ = doc.add_event_listener_with_callback("selectionchange", cb.as_ref().unchecked_ref());
    let held = StoredValue::new_local(Some(cb));
    on_cleanup(move || {
        if let Some(cb) = held.try_update_value(Option::take).flatten() {
            let _ = document().remove_event_listener_with_callback(
                "selectionchange",
                cb.as_ref().unchecked_ref(),
            );
        }
    });
}

/// A Reply / Fork chip floating above a text selection inside one timeline message (ui-next
/// `assistant-selection-copy`). Reply quotes the text into the composer; Fork starts a new
/// session from that message.
#[component]
pub fn SelectionChip(session: Memo<Option<crate::state::Session>>) -> impl IntoView {
    let picked = RwSignal::new(None::<Picked>);
    on_selection_change(move || {
        match read_selection() {
            Some(p) => {
                let _ = picked.try_set(Some(p));
            }
            // A tap on the chip can collapse the selection before its click lands (touch):
            // let the chip linger briefly so the click still reaches it.
            None => set_timeout(
                move || {
                    if read_selection().is_none() {
                        let _ = picked.try_set(None);
                    }
                },
                std::time::Duration::from_millis(300),
            ),
        }
    });
    let clear = move || {
        if let Some(sel) = web_sys::window().and_then(|w| w.get_selection().ok().flatten()) {
            let _ = sel.remove_all_ranges();
        }
        picked.set(None);
    };
    let reply = move |_| {
        let Some(p) = picked.get_untracked() else {
            return;
        };
        if super::composer::insert_quote(&p.text) {
            clear();
        } else {
            super::toast_err("Could not reply", "No message box is open");
        }
    };
    let forking = RwSignal::new(false);
    let fork = move |_| {
        let (Some(p), Some(s)) = (picked.get_untracked(), session.get_untracked()) else {
            return;
        };
        fork_from(s, p.message_id, forking, move || {
            let _ = picked.try_set(None);
        });
    };
    let can_fork = move || super::session_state::has_feature("agentForkContext");
    // Keep the selection: pressing the chip must not collapse it before the click lands.
    let keep = |ev: web_sys::PointerEvent| ev.prevent_default();
    view! {
        {move || picked.get().map(|p| view! {
            <div
                class="sel-chip"
                role="toolbar"
                aria-label="Selection"
                style=format!("top:{}px;left:{}px", p.top, p.left)
                on:pointerdown=keep
                on:mousedown=|ev: web_sys::MouseEvent| ev.prevent_default()
            >
                <button class="sel-chip-btn" on:click=reply>
                    <Icon ico=Ico::CornerDownLeft size=13.0 />
                    <span>"Reply"</span>
                </button>
                <Show when=can_fork>
                    <button class="sel-chip-btn" on:click=fork disabled=move || forking.get()>
                        <Icon ico=Ico::Split size=13.0 />
                        <span>{move || if forking.get() { "Forking…" } else { "Fork" }}</span>
                    </button>
                </Show>
            </div>
        })}
    }
}

#[component]
pub fn TimelineItem(
    entry: ArcRwSignal<Entry>,
    #[prop(into)] provider: Signal<String>,
    /// The last row while the turn runs: the reply shows a live caret.
    #[prop(into)]
    streaming: Signal<bool>,
    /// The row's render id; with a [`SenderCtx`] in context, user messages show their sender.
    #[prop(optional)]
    uid: Option<u64>,
    /// It came in while the chat was open, rather than with its history.
    #[prop(optional)]
    fresh: bool,
) -> impl IntoView {
    // The row's kind never changes; its content does (streamed text, a tool call settling).
    let kind = entry.with_untracked(|e| e.kind().to_owned());
    let e = entry.clone();
    let text = Signal::derive(move || e.with(|e| e.text().to_owned()));
    match kind.as_str() {
        "user_message" => {
            let message_id = entry.with_untracked(|e| e.str("messageId").map(str::to_owned));
            let e = entry.clone();
            let images = Signal::derive(move || e.with(|e| prompt_images(&e.item)));
            let e = entry.clone();
            let files = Signal::derive(move || e.with(|e| prompt_files(&e.item)));
            let rows = use_context::<QueuedRows>();
            let queued = Signal::derive(move || {
                uid.zip(rows)
                    .is_some_and(|(uid, QueuedRows(q))| q.with(|q| q.contains(&uid)))
            });
            // Right only for what this device sent (see `origin`).
            let ctx = use_context::<SenderCtx>();
            let e = entry.clone();
            let left = Signal::derive(move || {
                let viewer = ctx.and_then(|c| c.viewer.get());
                e.with(|e| origin::align(&e.item, viewer.as_ref(), sent::is_local)) == Align::Left
            });
            let e = entry.clone();
            let legacy = Signal::derive(move || {
                let side = if left.get() {
                    Align::Left
                } else {
                    Align::Right
                };
                e.with(|e| origin::legacy_user(&e.item, side))
            });
            // Relayed from Discord with structured items: one Discord bubble per message, in
            // place of the agent-facing prompt text.
            let relayed = entry.with_untracked(|e| RelayItem::of(&e.item));
            if !relayed.is_empty() {
                // The same from any other plugin, under its own name and icon.
                if let Some(plugin) = entry.with_untracked(|e| MessagePlugin::of(&e.item)) {
                    return view! { <PluginBubbles items=relayed plugin=plugin /> }.into_any();
                }
                let name = entry
                    .with_untracked(|e| Sender::of(&e.item))
                    .map(|s| s.person())
                    .unwrap_or_default();
                return view! { <DiscordBubbles items=relayed fallback_name=name /> }.into_any();
            }
            let note = entry.with_untracked(|e| e.item.get("toPeople") == Some(&Value::Bool(true)));
            let sent_at = entry.with_untracked(|e| e.timestamp.clone());
            // Another agent's message keeps its own left-hand bubble, never the sender layout.
            let peer = text.with_untracked(|t| origin::from_agent(t));
            match (ctx.filter(|_| !peer), uid) {
                (Some(ctx), Some(uid)) => {
                    view! { <SentUserMessage entry=entry text=text images=images files=files message_id=message_id ctx=ctx uid=uid queued=queued note=note left=left legacy=legacy /> }
                        .into_any()
                }
                _ => view! { <UserMessage text=text images=images files=files message_id=message_id queued=queued note=note left=left legacy=legacy sent_at=sent_at /> }.into_any(),
            }
        }
        "assistant_message" => {
            let e = entry.clone();
            let timestamp = Memo::new(move |_| e.with(|e| e.timestamp.clone()));
            let message_id =
                Signal::derive(move || entry.with(|e| e.str("messageId").map(str::to_owned)));
            let acts = use_context::<ReplyActs>();
            let closing = Memo::new(move |_| {
                uid.zip(acts)
                    .is_some_and(|(uid, a)| a.turns.with(|t| t.find(uid).is_some()))
            });
            view! {
            <div class="tl-reply m-enter" data-sel-msg=move || message_id.get().unwrap_or_default()>
                <div class="tl-reply-head">
                    <span class="tl-diamond"></span>
                    <span class="tl-who">{move || provider.get()}</span>
                </div>
                <RevealReply text=text streaming=streaming on_link=on_link() fresh=fresh />
                // The turn's closing reply has its time under it.
                <Show when=move || !closing.get()><StepTime iso=timestamp /></Show>
                {uid.zip(acts).map(|(uid, acts)| view! {
                    <ReplyActions uid=uid text=text message_id=message_id timestamp=timestamp acts=acts />
                })}
            </div>
            }
            .into_any()
        }
        "reasoning" => {
            // The row gets the provider's display label; map it back to its id for the override.
            let label = provider.get_untracked();
            let id = crate::state::prefs::REASONING_PROVIDERS
                .iter()
                .find(|p| super::provider_label(p) == label)
                .copied()
                .unwrap_or("");
            let prefs = crate::state::get().prefs;
            let open = RwSignal::new(untrack(|| prefs.reasoning_open(id)));
            let timestamp = Memo::new(move |_| entry.with(|e| e.timestamp.clone()));
            view! {
                <div class="tl-think">
                <StepTime iso=timestamp />
                <button
                    class="tl-reasoning"
                    class:open=move || open.get()
                    aria-expanded=move || open.get().to_string()
                    on:click=move |_| open.update(|o| *o = !*o)
                >
                    {move || text.get()}
                </button>
                </div>
            }
            .into_any()
        }
        "tool_call" => {
            // This agent messaging another: its own centred element, not a tool row.
            let e = entry.clone();
            let send = Memo::new(move |_| {
                e.with(|e| {
                    origin::outgoing_send(
                        e.str("name").unwrap_or(""),
                        e.item.get("detail").unwrap_or(&Value::Null),
                    )
                })
            });
            let is_send = Memo::new(move |_| send.with(Option::is_some));
            (move || {
                if is_send.get() {
                    view! { <OutgoingMessage send=send /> }.into_any()
                } else {
                    view! { <ToolCall entry=entry.clone() uid=uid /> }.into_any()
                }
            })
            .into_any()
        }
        "todo" => {
            let items = Signal::derive(move || {
                entry.with(|e| {
                    e.item
                        .get("items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default()
                })
            });
            view! { <TodoList items=items /> }.into_any()
        }
        "error" => {
            let msg = move || entry.with(|e| e.str("message").unwrap_or("").to_owned());
            view! { <div class="tl-error t-mono">{msg}</div> }.into_any()
        }
        "compaction" => {
            let entry_for_summary = entry.clone();
            // An unfinished compaction shows only while it runs: one that was stopped or failed
            // never gets a finished state, and leaves no row.
            let e = entry.clone();
            let gone = move || !streaming.get() && e.with(Entry::is_compacting);
            let label = move || {
                entry.with(|e| {
                    let item = &e.item;
                    if let Some(cut) = item.get("cleanCut").filter(|c| !c.is_null()) {
                        let why = match cut.get("reason").and_then(Value::as_str) {
                            Some("context-limit") => "Clean cut at the context limit",
                            Some("cold-cache") => "Clean cut, cache expired",
                            _ => "Clean cut",
                        };
                        format!("{why} · a fresh conversation, primed with a summary")
                    } else if item.get("status").and_then(Value::as_str) == Some("loading") {
                        "Compacting the conversation…".to_owned()
                    } else {
                        let tokens = item
                            .get("preTokens")
                            .and_then(Value::as_f64)
                            .map(|t| format!(" · {}k tokens before", (t / 1000.0).round()))
                            .unwrap_or_default();
                        format!("Conversation compacted{tokens}")
                    }
                })
            };
            // A clean cut that kept its summary expands to show it.
            let summary = entry_for_summary.with_untracked(|e| {
                e.item
                    .get("cleanCut")
                    .and_then(|c| c.get("summary"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
            });
            match summary {
                Some(text) => view! {
                    <details class="ac-cut">
                        <summary class="tl-compaction">
                            <span class="tl-compaction-line"></span>
                            <span class="t-label">{label}</span>
                            <span class="tl-compaction-line"></span>
                        </summary>
                        <div class="ac-cut-body"><frogg_render::Markdown text=text /></div>
                    </details>
                }
                .into_any(),
                None => view! {
                    <div class="tl-compaction" class:hidden=gone>
                        <span class="tl-compaction-line"></span>
                        <span class="t-label">{label}</span>
                        <span class="tl-compaction-line"></span>
                    </div>
                }
                .into_any(),
            }
        }
        _ => ().into_any(),
    }
}

/// A user turn in a chat that knows senders: placed by who sent it when the daemon stamped a
/// sender, else the plain bubble (older daemons, provider history).
#[component]
fn SentUserMessage(
    entry: ArcRwSignal<Entry>,
    text: Signal<String>,
    images: Signal<Vec<String>>,
    /// Names of uploaded files the daemon recorded with the prompt.
    files: Signal<Vec<String>>,
    message_id: Option<String>,
    ctx: SenderCtx,
    uid: u64,
    queued: Signal<bool>,
    /// Written to a person: the agent read it with the prompt after it.
    note: bool,
    left: Signal<bool>,
    legacy: Signal<bool>,
) -> impl IntoView {
    let e = entry.clone();
    let sender = Memo::new(move |_| e.with(|e| Sender::of(&e.item)));
    let timestamp = Memo::new(move |_| entry.with(|e| e.timestamp.clone()));
    let pos = Signal::derive(move || {
        ctx.runs.with(|r| {
            r.get(&uid).copied().unwrap_or(RunPos {
                first: true,
                last: true,
            })
        })
    });
    let message_id = StoredValue::new(message_id);
    let prefs = crate::state::get().prefs;
    // Memoised so the view below rebuilds only when the placement really changes: the viewer,
    // `shared` and rows settle in several steps as a chat opens, and each rebuild disposes the
    // previous SenderMessage (and anything it had queued).
    let placed = Memo::new(move |_| {
        let show = ctx.shared.get() || prefs.get::<bool>("senderInSolo");
        sender
            .get()
            .filter(|_| show)
            .and_then(|s| ctx.viewer.get().map(|v| (v.side(&s), s)))
    });
    move || {
        match placed.get() {
        Some((side, s)) => view! {
            <SenderMessage sender=s side=side pos=pos timestamp=timestamp.get()>
                <UserMessage text=text images=images files=files message_id=message_id.get_value() queued=queued note=note left=left legacy=legacy />
            </SenderMessage>
        }
        .into_any(),
        None => view! { <UserMessage text=text images=images files=files message_id=message_id.get_value() queued=queued note=note left=left legacy=legacy sent_at=timestamp.get() /> }
            .into_any(),
    }
    }
}

/// A user turn: the user's own bubble, or a message relayed from another agent.
#[component]
fn UserMessage(
    #[prop(into)] text: Signal<String>,
    /// Host paths of the images the daemon saved with the prompt.
    images: Signal<Vec<String>>,
    /// Names of uploaded files the daemon recorded with the prompt.
    files: Signal<Vec<String>>,
    message_id: Option<String>,
    /// Steered into the running turn and not picked up yet (see `queued`).
    #[prop(into)]
    queued: Signal<bool>,
    /// Written to a person: the agent read it with the prompt after it.
    note: bool,
    /// Not sent from this device: the bubble sits on the left.
    left: Signal<bool>,
    /// On the left because nobody recorded the sender: a plain message, no bubble.
    legacy: Signal<bool>,
    /// Shown under the message; absent inside [`SenderMessage`], which shows its own.
    #[prop(optional_no_strip)]
    sent_at: Option<String>,
) -> impl IntoView {
    let relay = Memo::new(move |_| text.with(|t| parse_relay(t)));
    let peer = Memo::new(move |_| text.with(|t| parse_peer_message(t)));
    let message_id = StoredValue::new(message_id);
    move || {
        if let Some(m) = peer.get() {
            return view! { <PeerBubble msg=m sent_at=sent_at.clone() /> }.into_any();
        }
        match relay.get() {
        // The legacy "From the X agent (id): …" prefix reads as any other agent's message.
        Some(r) => view! { <PeerBubble msg=peer_of(r) sent_at=sent_at.clone() /> }.into_any(),
        None => view! {
            <UserBubble text=text images=images files=files message_id=message_id.get_value() queued=queued note=note left=left legacy=legacy />
            {sent_at.clone().map(|t| view! {
                <div class="tl-msg-meta tl-user-time" class:left=move || left.get()><MsgTime iso=Signal::stored(Some(t)) /></div>
            })}
        }
            .into_any(),
    }
    }
}

/// The user's own turn: plain text (line breaks kept), right-aligned, cyan edge (a dashed outline with a
/// "Steering…" tag, while it waits for the agent to pick it up). Images written
/// into the text as markdown render inline (host files through `HostImage`); what this device attached shows under the text,
/// pictures first, the rest (and pictures after a reload) as name chips.
#[component]
fn UserBubble(
    #[prop(into)] text: Signal<String>,
    images: Signal<Vec<String>>,
    /// Names of uploaded files the daemon recorded with the prompt.
    files: Signal<Vec<String>>,
    message_id: Option<String>,
    queued: Signal<bool>,
    /// Written to a person: the agent read it with the prompt after it.
    note: bool,
    left: Signal<bool>,
    legacy: Signal<bool>,
) -> impl IntoView {
    let message_id = StoredValue::new(message_id);
    // This device's record (with pictures) wins; else the file names the daemon stamped.
    let sent = Memo::new(move |_| {
        let local = message_id
            .get_value()
            .map(|id| sent::of(&id))
            .unwrap_or_default();
        if local.is_empty() {
            files
                .get()
                .into_iter()
                .enumerate()
                .map(|(i, name)| sent::SentAtt {
                    id: format!("stamped-{i}"),
                    kind: "file".to_owned(),
                    name,
                    uri: None,
                })
                .collect()
        } else {
            local
        }
    });
    let pieces = Memo::new(move |_| text.with(|t| split_images(t)));
    let wide = move || {
        pieces.with(|p| p.iter().any(|x| matches!(x, Piece::Img { .. })))
            || sent.with(|s| s.iter().any(|x| x.uri.is_some()))
            || images.with(|i| !i.is_empty())
    };
    view! {
        <div class="tl-user m-enter" class:wide=wide class:left=move || left.get() class:queued=move || queued.get() class:plain=move || legacy.get()>
            {note.then(|| view! {
                <span class="tl-user-queued t-mono" title="Written to a person. It did not start a turn; the agent reads it with the next message.">
                    "Not a prompt"
                </span>
            })}
            {move || queued.get().then(|| view! {
                <span class="tl-user-queued t-mono" title="Steered into the running turn; the agent reads it before its next tool call">
                    "Steering…"
                </span>
            })}
            {move || {
                let wide = wide();
                pieces
                    .get()
                    .into_iter()
                    .map(|p| match p {
                        Piece::Text(t) => {
                            let t = if wide { t.trim().to_owned() } else { t };
                            (!t.trim().is_empty())
                                .then(|| view! { <span class="tl-user-t"><UserText text=t /></span> })
                                .into_any()
                        }
                        // Host paths load through the chat's image root, as in replies.
                        Piece::Img { alt, src } => view! {
                            <span class="tl-user-img-wrap"><HostImage src=src alt=alt /></span>
                        }
                        .into_any(),
                    })
                    .collect_view()
            }}
            {move || {
                images
                    .get()
                    .into_iter()
                    .map(|src| view! {
                        <span class="tl-user-img-wrap"><HostImage src=src alt="Attached image" /></span>
                    })
                    .collect_view()
            }}
            {move || {
                // The daemon's saved copies (above) supersede this device's in-memory ones.
                let daemon = images.with(|i| !i.is_empty());
                sent.get()
                    .into_iter()
                    .filter(move |_| !daemon)
                    .filter_map(|x| x.uri.clone().map(|u| (u, x.name)))
                    .map(|(u, name)| view! { <img class="tl-user-img" src=u alt=name /> })
                    .collect_view()
            }}
            {move || {
                let daemon = images.with(|i| !i.is_empty());
                let chips: Vec<_> = sent
                    .get()
                    .into_iter()
                    .filter(|x| x.uri.is_none() && !(daemon && x.kind == "image"))
                    .collect();
                (!chips.is_empty()).then(|| view! {
                    <div class="tl-user-chips">
                        {chips
                            .into_iter()
                            .map(|x| view! {
                                <span class="tl-user-chip t-mono">
                                    <Icon ico=if x.kind == "image" { Ico::Image } else { Ico::Paperclip } size=12.0 />
                                    <span>{x.name}</span>
                                </span>
                            })
                            .collect_view()}
                    </div>
                })
            }}
        </div>
    }
}

/// Another agent talking to this one: sender chip (opens that session when it is known).
/// A message from another agent: a left-hand bubble (the other side from the user's own) under
/// its avatar and "{name} · agent" label (opens the sender's session), clamped to two lines.
#[component]
fn PeerBubble(msg: PeerMessage, sent_at: Option<String>) -> impl IntoView {
    // The label never shows a raw agent id: the sender's title, else the s_ session it gave.
    let name = msg
        .name
        .clone()
        .or_else(|| msg.session.clone())
        .unwrap_or_else(|| "Another agent".to_owned());
    let hue = super::sender::person_hue(msg.agent_id.as_deref().unwrap_or(&name));
    let expanded = RwSignal::new(false);
    let long = msg.body.lines().count() > 2 || msg.body.chars().count() > 160;
    view! {
        <div class="tl-msg theirs first last tl-peer m-enter" style=format!("--who:{hue}")>
            <div class="tl-msg-name">
                <SenderChip agent_id=msg.agent_id.clone() session=msg.session.clone() fallback=name.clone() />
                <span class="tl-peer-kind">" · agent"</span>
            </div>
            <div class="tl-msg-row">
                <span class="tl-avatar" aria-hidden="true">{super::sender::initial(&name)}</span>
                <div class="tl-user">
                    <div class="tl-peer-body" class:open=move || expanded.get()><AgentText text=msg.body.clone() /></div>
                    {long.then(|| view! {
                        <button class="tl-peer-more" on:click=move |_| expanded.update(|e| *e = !*e)>
                            {move || if expanded.get() { "less" } else { "more" }}
                        </button>
                    })}
                </div>
            </div>
            {sent_at.map(|t| view! { <div class="tl-msg-meta"><MsgTime iso=Signal::stored(Some(t)) /></div> })}
        </div>
    }
}

/// A legacy relayed message ("From the X agent (id): …") as a [`PeerMessage`].
fn peer_of(r: Relay) -> PeerMessage {
    PeerMessage {
        agent_id: Some(r.id),
        session: None,
        name: Some(r.name),
        body: r.body,
    }
}

/// This session's agent sending another agent a message: centred, outlined (not a bubble), with
/// the receiver as a chip.
#[component]
fn OutgoingMessage(send: Memo<Option<OutgoingSend>>) -> impl IntoView {
    let target = move || send.with(|s| s.as_ref().map(|s| s.target.clone()).unwrap_or_default());
    let body = move || send.with(|s| s.as_ref().map(|s| s.text.clone()).unwrap_or_default());
    view! {
        <div class="tl-out m-enter">
            <div class="tl-out-head">
                <Icon ico=Ico::ArrowUpRight size=13.0 />
                <span class="tl-out-label">"To"</span>
                {move || {
                    let t = target();
                    let session = t.starts_with("s_").then(|| t.clone());
                    let agent = session.is_none().then(|| t.clone());
                    view! { <SenderChip agent_id=agent session=session fallback=t /> }
                }}
            </div>
            <div class="tl-out-body">{move || view! { <AgentText text=body() /> }}</div>
        </div>
    }
}

#[component]
pub fn TodoList(#[prop(into)] items: Signal<Vec<Value>>) -> impl IntoView {
    view! {
        <div class="tl-todo">
            {move || {
                items
                    .get()
                    .into_iter()
                    .map(|t| {
                        let done = t.get("completed").and_then(Value::as_bool).unwrap_or(false)
                            || t.get("status").and_then(Value::as_str) == Some("completed");
                        let active = t.get("status").and_then(Value::as_str) == Some("in_progress");
                        let text = t
                            .get("text")
                            .or_else(|| t.get("content"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        view! {
                            <div class="tl-todo-row t-mono" class:done=done class:active=active>
                                <span class="tl-todo-box">
                                    {done.then(|| view! { <Icon ico=Ico::Check size=10.0 stroke=2.4 /> })}
                                </span>
                                <span>{text}</span>
                            </div>
                        }
                    })
                    .collect_view()
            }}
        </div>
    }
}

/// Names of a `user_message`'s uploaded files (`files: [{name}]`, daemon-stamped).
fn prompt_files(item: &serde_json::Value) -> Vec<String> {
    item.get("files")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|f| f.get("name").and_then(serde_json::Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Host paths of a `user_message`'s saved prompt images (`images: [{path, mimeType}]`).
fn prompt_images(item: &serde_json::Value) -> Vec<String> {
    item.get("images")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|i| i.get("path").and_then(serde_json::Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

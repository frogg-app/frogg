//! One timeline row (ui-next `chat/TimelineItem.tsx`, `chat/UserMessage.tsx`): a user bubble, an
//! assistant reply in markdown, reasoning, a tool call, a todo list, an error or a compaction.

use frogg_render::Markdown;
use leptos::prelude::*;
use serde_json::Value;

use super::queued::QueuedRows;
use super::relay::{parse_relay, resolve_sender, split_images, Piece, Relay};
use super::reveal::RevealReply;
use super::sender::{RunPos, Sender, SenderCtx, SenderMessage};
use super::tool::ToolCall;
use crate::components::{Ico, Icon};
use crate::state::timeline::{sent, sent::SentAtt, Entry};
use frogg_render::markdown::HostImage;

/// Links in rendered markdown: service URLs (a local port) go through the Service URLs
/// choice, pull/merge request links follow "Pull requests open in", the rest open outside.
pub fn on_link() -> Callback<String> {
    Callback::new(|href: String| match classify_link(&href) {
        Link::Service(port) => {
            crate::views::panels::hosts::service_url::open_service_url(&href, None, port)
        }
        Link::Pr if crate::state::get().prefs.get_untracked::<String>("prLinks") == "tool" => {
            crate::state::get().ui.set_tool(crate::state::ui::Tool::Prs)
        }
        _ => crate::native::open_external(&href),
    })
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
) -> impl IntoView {
    // The row's kind never changes; its content does (streamed text, a tool call settling).
    let kind = entry.with_untracked(|e| e.kind().to_owned());
    let e = entry.clone();
    let text = Signal::derive(move || e.with(|e| e.text().to_owned()));
    match kind.as_str() {
        "user_message" => {
            let message_id = entry.with_untracked(|e| e.str("messageId").map(str::to_owned));
            let stamped = entry.with_untracked(|e| sent::stamped(&e.item));
            let rows = use_context::<QueuedRows>();
            let queued = Signal::derive(move || {
                uid.zip(rows)
                    .is_some_and(|(uid, QueuedRows(q))| q.with(|q| q.contains(&uid)))
            });
            match (use_context::<SenderCtx>(), uid) {
                (Some(ctx), Some(uid)) => {
                    view! { <SentUserMessage entry=entry text=text message_id=message_id stamped=stamped ctx=ctx uid=uid queued=queued /> }
                        .into_any()
                }
                _ => view! { <UserMessage text=text message_id=message_id stamped=stamped queued=queued /> }.into_any(),
            }
        }
        "assistant_message" => view! {
            <div class="tl-reply m-enter">
                <div class="tl-reply-head">
                    <span class="tl-diamond"></span>
                    <span class="tl-who">{move || provider.get()}</span>
                </div>
                <RevealReply text=text streaming=streaming on_link=on_link() />
            </div>
        }
        .into_any(),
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
            view! {
                <button
                    class="tl-reasoning"
                    class:open=move || open.get()
                    aria-expanded=move || open.get().to_string()
                    on:click=move |_| open.update(|o| *o = !*o)
                >
                    {move || text.get()}
                </button>
            }
            .into_any()
        }
        "tool_call" => view! { <ToolCall entry=entry /> }.into_any(),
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
            let label = move || {
                entry.with(|e| {
                    let item = &e.item;
                    if item.get("cleanCut").is_some_and(|c| !c.is_null()) {
                        "Clean cut · a fresh conversation, primed with a summary".to_owned()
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
            view! {
                <div class="tl-compaction">
                    <span class="tl-compaction-line"></span>
                    <span class="t-label">{label}</span>
                    <span class="tl-compaction-line"></span>
                </div>
            }
            .into_any()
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
    message_id: Option<String>,
    stamped: Vec<SentAtt>,
    ctx: SenderCtx,
    uid: u64,
    queued: Signal<bool>,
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
    let stamped = StoredValue::new(stamped);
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
                <UserMessage text=text message_id=message_id.get_value() stamped=stamped.get_value() queued=queued />
            </SenderMessage>
        }
        .into_any(),
        None => view! { <UserMessage text=text message_id=message_id.get_value() stamped=stamped.get_value() queued=queued /> }
            .into_any(),
    }
    }
}

/// A user turn: the user's own bubble, or a message relayed from another agent.
#[component]
fn UserMessage(
    #[prop(into)] text: Signal<String>,
    message_id: Option<String>,
    /// What the daemon recorded as attached, for when this device has no record of the send.
    stamped: Vec<SentAtt>,
    /// Steered into the running turn and not picked up yet (see `queued`).
    #[prop(into)]
    queued: Signal<bool>,
) -> impl IntoView {
    let relay = Memo::new(move |_| text.with(|t| parse_relay(t)));
    let message_id = StoredValue::new(message_id);
    let stamped = StoredValue::new(stamped);
    move || {
        match relay.get() {
        Some(r) => view! { <RelayMessage relay=r /> }.into_any(),
        None => view! { <UserBubble text=text message_id=message_id.get_value() stamped=stamped.get_value() queued=queued /> }
            .into_any(),
    }
    }
}

/// The user's own turn: plain text (line breaks kept), right-aligned, cyan edge (a dashed outline with a
/// "Queued" tag, while it waits for the agent to pick it up). Images written
/// into the text as markdown render inline (host files through `HostImage`); what this device attached shows under the text,
/// pictures first, the rest (and pictures after a reload) as name chips.
#[component]
fn UserBubble(
    #[prop(into)] text: Signal<String>,
    message_id: Option<String>,
    stamped: Vec<SentAtt>,
    queued: Signal<bool>,
) -> impl IntoView {
    let message_id = StoredValue::new(message_id);
    let stamped = StoredValue::new(stamped);
    // This device's record (with pictures) wins; else the names the daemon stamped.
    let sent = Memo::new(move |_| {
        let local = message_id
            .get_value()
            .map(|id| sent::of(&id))
            .unwrap_or_default();
        if local.is_empty() {
            stamped.get_value()
        } else {
            local
        }
    });
    let pieces = Memo::new(move |_| text.with(|t| split_images(t)));
    let wide = move || {
        pieces.with(|p| p.iter().any(|x| matches!(x, Piece::Img { .. })))
            || sent.with(|s| s.iter().any(|x| x.uri.is_some()))
    };
    view! {
        <div class="tl-user m-enter" class:wide=wide class:queued=move || queued.get()>
            {move || queued.get().then(|| view! {
                <span class="tl-user-queued t-mono" title="Sent while the agent works; it reads this at its next step">
                    "Queued"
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
                                .then(|| view! { <span class="tl-user-t">{t}</span> })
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
                sent.get()
                    .into_iter()
                    .filter_map(|x| x.uri.clone().map(|u| (u, x.name)))
                    .map(|(u, name)| view! { <img class="tl-user-img" src=u alt=name /> })
                    .collect_view()
            }}
            {move || {
                let chips: Vec<_> = sent.get().into_iter().filter(|x| x.uri.is_none()).collect();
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
#[component]
fn RelayMessage(relay: Relay) -> impl IntoView {
    let app = crate::state::get();
    let short = relay.id.clone();
    let sender = Memo::new(move |_| {
        let ids: Vec<String> = app.sessions().into_iter().map(|s| s.agent.id).collect();
        resolve_sender(&short, ids.iter().map(String::as_str))
    });
    let open = move |_| {
        if let Some(id) = sender.get_untracked() {
            app.ui.select(Some(id));
        }
    };
    let label = format!("From the {} agent", relay.name);
    view! {
        <div class="tl-relay m-enter">
            <button
                class="tl-relay-from"
                class:link=move || sender.with(Option::is_some)
                disabled=move || sender.with(Option::is_none)
                aria-label=move || if sender.with(Option::is_some) { format!("{label}, open its session") } else { label.clone() }
                on:click=open
            >
                <Icon ico=Ico::Bot size=13.0 class="tl-relay-bot" />
                <span class="tl-relay-label">"From"</span>
                <span class="tl-relay-name">{relay.name.clone()}</span>
                <span class="tl-relay-id t-mono">{relay.id.clone()}</span>
                {relay.place.clone().map(|w| view! { <span class="tl-relay-where t-mono">{w}</span> })}
                {move || sender.with(Option::is_some).then(|| view! { <Icon ico=Ico::ArrowUpRight size=13.0 class="tl-relay-go" /> })}
            </button>
            <div class="tl-relay-body">
                <Markdown text=relay.body.clone() on_link=on_link() />
            </div>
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

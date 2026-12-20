//! Archive: an archived session's chat, read only, without unarchiving it. Reads the
//! daemon's minimal transcripts (user and assistant messages only).
//!
//! Data: `archive.chats.search` (debounced as you type) and `archive.chats.get_transcript`,
//! gated on `server_info.features.archivedChats`.

use frogg_render::Markdown;
use leptos::prelude::*;
use leptos::task::spawn_local;

use super::super::chat::mentions::AgentText;
use crate::components::{Ico, Icon};
use crate::state::{self};

/// What the Archive list hands the reader: the workspace to show and its heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub host: String,
    pub workspace_id: String,
    pub title: String,
    pub sub: String,
}

/// (role, text, timestamp) for every message of the workspace's chats, oldest first.
type Messages = Vec<(String, String, String)>;

/// An archived session's chat, read only, rendered like a live chat (your messages on the
/// right, replies on the left) and opened at the last message. A workspace with several
/// agents reads as one chat, merged by time.
#[component]
pub fn ArchivedChat(open: Open, on_back: Callback<()>) -> impl IntoView {
    let app = state::get();
    let messages = RwSignal::new(None::<Result<Messages, String>>);
    let body_ref = NodeRef::<leptos::html::Div>::new();
    let supported = app
        .conn
        .client_of(&open.host)
        .is_some_and(|c| c.has_feature("archivedChats"));
    if let Some(c) = app.conn.client_of(&open.host).filter(|_| supported) {
        let wid = open.workspace_id.clone();
        spawn_local(async move {
            let res = async {
                let chats = c
                    .archive_chats_search("", 10_000)
                    .await
                    .map_err(|e| e.to_string())?;
                let mut all: Messages = Vec::new();
                for chat in chats
                    .iter()
                    .filter(|v| v["workspaceId"].as_str() == Some(wid.as_str()))
                {
                    let Some(agent) = chat["agentId"].as_str() else {
                        continue;
                    };
                    let p = c
                        .archive_chats_get_transcript(&wid, agent)
                        .await
                        .map_err(|e| e.to_string())?;
                    all.extend(p["messages"].as_array().into_iter().flatten().map(|m| {
                        (
                            m["role"].as_str().unwrap_or("").to_owned(),
                            m["text"].as_str().unwrap_or("").to_owned(),
                            m["timestamp"].as_str().unwrap_or("").to_owned(),
                        )
                    }));
                }
                all.sort_by(|a, b| a.2.cmp(&b.2));
                Ok(all)
            }
            .await;
            messages.set(Some(res));
        });
    } else {
        messages.set(Some(Err(
            "Update this host's daemon to read archived chats.".into(),
        )));
    }
    // Open at the bottom, on the last message.
    Effect::new(move |_| {
        if matches!(messages.get(), Some(Ok(_))) {
            if let Some(el) = body_ref.get() {
                request_animation_frame(move || el.set_scroll_top(el.scroll_height()));
            }
        }
    });
    let body = move || {
        match messages.get() {
        None => view! { <div class="ac-empty t-mono">"Opening…"</div> }.into_any(),
        Some(Err(e)) => view! { <div class="ac-empty">{e}</div> }.into_any(),
        Some(Ok(m)) if m.is_empty() => {
            view! { <div class="ac-empty">"No chat was saved for this session."</div> }.into_any()
        }
        Some(Ok(m)) => m
            .into_iter()
            .map(|(role, text, _)| {
                if role == "cut" {
                    // The same divider live sessions show at a clean cut, expandable to the summary.
                    view! {
                        <details class="ac-cut">
                            <summary class="tl-compaction">
                                <span class="tl-compaction-line"></span>
                                <span class="t-label">"Clean cut · a fresh conversation, primed with a summary"</span>
                                <span class="tl-compaction-line"></span>
                            </summary>
                            <div class="ac-cut-body"><Markdown text=text /></div>
                        </details>
                    }
                    .into_any()
                } else if role == "user" {
                    view! { <div class="tl-user"><span class="tl-user-t"><AgentText text=text /></span></div> }
                        .into_any()
                } else {
                    view! {
                        <div class="tl-reply">
                            <div class="tl-reply-head">
                                <span class="tl-diamond"></span>
                                <span class="tl-who">"Agent"</span>
                            </div>
                            <div class="tl-reply-body"><Markdown text=text /></div>
                        </div>
                    }
                    .into_any()
                }
            })
            .collect_view()
            .into_any(),
    }
    };
    view! {
        <div class="ac-reader">
            <div class="ac-reader-head">
                <button class="ac-back" title="Back to the archive · esc" on:click=move |_| on_back.run(())>
                    <Icon ico=Ico::ChevronLeft size=14.0 />
                    "Archive"
                </button>
                <div class="ac-reader-title">
                    <span class="ac-title">{open.title}</span>
                    <span class="ac-sub t-mono">{format!("{} · read only", open.sub)}</span>
                </div>
            </div>
            <div class="ac-reader-body" node_ref=body_ref>
                <div class="ac-chat">{body}</div>
            </div>
        </div>
    }
}

//! Archive: an archived session's chat, read only, without unarchiving it. Reads the
//! daemon's minimal transcripts (user and assistant messages only).
//!
//! Data: `archive.chats.search` (debounced as you type) and `archive.chats.get_transcript`,
//! gated on `server_info.features.archivedChats`.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::super::chat::{ArchivedHead, ArchivedTimeline};
use crate::state::timeline;
use crate::state::{self};

/// What the Archive list hands the reader: the workspace to show and its heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub host: String,
    pub workspace_id: String,
    pub title: String,
    pub sub: String,
}

/// One archived session: its header metadata and its messages in conversation order.
type Session = (super::super::chat::ArchivedHead, Vec<Value>);

/// An archived session's chat, read only, through the live chat's own header and rows. A
/// workspace with several agents reads as one chat: sessions ordered by when they began,
/// each session's messages kept in the order they were saved (never re-sorted by time, so
/// equal timestamps cannot pull cuts and replies apart).
#[component]
pub fn ArchivedChat(open: Open, on_back: Callback<()>) -> impl IntoView {
    let app = state::get();
    let result = RwSignal::new(None::<Result<Session, String>>);
    let supported = app
        .conn
        .client_of(&open.host)
        .is_some_and(|c| c.has_feature("archivedChats"));
    if let Some(c) = app.conn.client_of(&open.host).filter(|_| supported) {
        let wid = open.workspace_id.clone();
        let fallback_title = open.title.clone();
        spawn_local(async move {
            let res = async {
                let of_workspace = |query: String| {
                    let (c, wid) = (c.clone(), wid.clone());
                    async move {
                        let mut chats = c
                            .archive_chats_search(&query, 500, Some(&wid))
                            .await
                            .map_err(|e| e.to_string())?;
                        chats.retain(|v| v["workspaceId"].as_str() == Some(wid.as_str()));
                        Ok::<_, String>(chats)
                    }
                };
                let mut mine = of_workspace(String::new()).await?;
                // A daemon before 1.8 lists the newest 500 of all chats: an older one is
                // looked for by its title.
                if mine.is_empty() {
                    mine = of_workspace(fallback_title.chars().take(500).collect()).await?;
                }
                // Stable: equal start times keep the daemon's order.
                mine.sort_by(|a, b| a["createdAt"].as_str().cmp(&b["createdAt"].as_str()));
                let mut head = ArchivedHead {
                    title: fallback_title,
                    ..Default::default()
                };
                let mut all: Vec<Value> = Vec::new();
                for (i, chat) in mine.iter().enumerate() {
                    let Some(agent) = chat["agentId"].as_str() else {
                        continue;
                    };
                    let s = |k: &str| chat[k].as_str().map(str::to_owned);
                    if i == 0 {
                        head.provider = s("provider").unwrap_or_default();
                        head.model = s("model");
                        head.status = s("status").unwrap_or_default();
                        head.branch = s("branch");
                        head.project = s("workspaceTitle").unwrap_or_default();
                        if let Some(t) = s("title").filter(|t| !t.trim().is_empty()) {
                            head.title = t;
                        }
                    }
                    let p = c
                        .archive_chats_get_transcript(&wid, agent)
                        .await
                        .map_err(|e| e.to_string())?;
                    all.extend(p["messages"].as_array().cloned().unwrap_or_default());
                }
                Ok((head, all))
            }
            .await;
            result.set(Some(res));
        });
    } else {
        result.set(Some(Err(
            "Update this host's daemon to read archived chats.".into(),
        )));
    }
    let host = open.host.clone();
    let wid = open.workspace_id.clone();
    let back = Callback::new(move |_| on_back.run(()));
    move || {
        match result.get() {
        None => view! {
            <div class="ac-reader"><div class="ac-empty t-mono">"Opening…"</div></div>
        }
        .into_any(),
        Some(Err(e)) => view! { <div class="ac-reader"><div class="ac-empty">{e}</div></div> }.into_any(),
        Some(Ok((_, m))) if m.is_empty() => view! {
            <div class="ac-reader"><div class="ac-empty">"No chat was saved for this session."</div></div>
        }
        .into_any(),
        Some(Ok((head, messages))) => {
            let tl = timeline::get(&host, &format!("archive:{wid}"));
            let entries: Vec<Value> = messages
                .iter()
                .enumerate()
                .filter_map(|(i, m)| entry_of(i, m))
                .collect();
            tl.reset_with(&json!({ "entries": entries }));
            view! { <ArchivedTimeline tl=tl head=head on_back=back /> }.into_any()
        }
    }
    }
}

/// A saved message as the timeline entry the live chat would have held, `seq` being its place
/// in the conversation.
fn entry_of(seq: usize, m: &Value) -> Option<Value> {
    let text = m["text"].as_str().unwrap_or("");
    let item = match m["role"].as_str()? {
        "cut" => json!({ "type": "compaction", "status": "completed", "trigger": "manual",
            "cleanCut": { "summary": text } }),
        "tool" | "user" if m["item"].is_object() => m["item"].clone(),
        "tool" => return None,
        "user" => json!({ "type": "user_message", "text": text }),
        _ => json!({ "type": "assistant_message", "text": text }),
    };
    Some(json!({ "seq": seq + 1, "timestamp": m["timestamp"], "item": item }))
}

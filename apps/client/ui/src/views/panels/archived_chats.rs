//! Archive: an archived session's chat, read only, without unarchiving it, and Restore to
//! carry on with it. Reads the daemon's minimal transcripts (user and assistant messages only).
//!
//! Data: `archive.chats.search` (debounced as you type) and `archive.chats.get_transcript`,
//! gated on `server_info.features.archivedChats`.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{json, Value};

use super::super::chat::{ArchivedHead, ArchivedHeader, ArchivedTimeline};
use crate::components::{Button, ButtonKind, Ico};
use crate::shell::toast::{Toast, ToastKind};
use crate::state::archive::{online, store, Entry, RowOp};
use crate::state::timeline;
use crate::state::{self};
use crate::theme::layout::FormFactor;

/// What the Archive list hands the reader: the session to show.
#[derive(Clone, Debug, PartialEq)]
pub struct Open {
    pub host: String,
    pub entry: Entry,
}

/// Seqs one agent's chat may take, so those of a workspace's several keep their order.
const CHAT_SPAN: u64 = 1_000_000_000;

/// Reads a workspace's chats backwards, page by page.
#[derive(Clone)]
struct Reader {
    host: String,
    workspace_id: String,
    /// The agents not read to their beginning yet, oldest first.
    agents: Vec<String>,
    /// Where the page read last from the last of them begins.
    before: Option<u64>,
}

impl Reader {
    /// The entries before those read so far, at least `limit` unless the chats begin first.
    async fn page(&mut self, limit: i64) -> Result<Vec<Value>, String> {
        let client = state::get().conn.client_of(&self.host);
        let client = client.ok_or("The host is not connected.")?;
        let mut entries: Vec<Value> = Vec::new();
        while let Some(agent) = self.agents.last() {
            let want = u32::try_from(limit).unwrap_or(1);
            let p = client
                .archive_chats_get_transcript(&self.workspace_id, agent, want, self.before)
                .await
                .map_err(|e| e.to_string())?;
            let start = p["start"].as_u64().unwrap_or(0);
            let base = (self.agents.len() as u64 - 1) * CHAT_SPAN + start;
            let mut page = entries_of(base, p["messages"].as_array().map_or(&[], Vec::as_slice));
            page.append(&mut entries);
            entries = page;
            if start == 0 {
                self.agents.pop();
                self.before = None;
            } else {
                self.before = Some(start);
            }
            if entries.len() as i64 >= limit {
                break;
            }
        }
        Ok(entries)
    }
}

/// One archived session: its last entries, and the rest of it.
type Session = (Vec<Value>, Reader);

/// An archived session's chat, read only, through the live chat's own header and rows. A
/// workspace with several agents reads as one chat: sessions ordered by when they began,
/// each session's messages kept in the order they were saved (never re-sorted by time, so
/// equal timestamps cannot pull cuts and replies apart).
#[component]
pub fn ArchivedChat(open: Open, on_back: Callback<()>) -> impl IntoView {
    let app = state::get();
    let result = RwSignal::new(None::<Result<Session, String>>);
    let about = RwSignal::new(ArchivedHead {
        title: open.entry.title.clone(),
        ..Default::default()
    });
    // The chat the header is about, which is the one Restore opens.
    let first_agent = RwSignal::new(None::<String>);
    let supported = app
        .conn
        .client_of(&open.host)
        .is_some_and(|c| c.has_feature("archivedChats"));
    if let Some(c) = app.conn.client_of(&open.host).filter(|_| supported) {
        let wid = open.entry.workspace_id.clone();
        let fallback_title = open.entry.title.clone();
        let project = open.entry.project_name.clone();
        let host = open.host.clone();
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
                let mut agents = Vec::new();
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
                        head.project = project
                            .clone()
                            .or_else(|| s("workspaceTitle"))
                            .unwrap_or_default();
                        if let Some(t) = s("title").filter(|t| !t.trim().is_empty()) {
                            head.title = t;
                        }
                    }
                    agents.push(agent.to_owned());
                }
                if about.try_set(head).is_some() {
                    return Err(String::new()); // closed meanwhile
                }
                first_agent.set(agents.first().cloned());
                let mut reader = Reader {
                    host,
                    workspace_id: wid,
                    agents,
                    before: None,
                };
                let last = reader.page(timeline::TAIL_LIMIT).await?;
                Ok((last, reader))
            }
            .await;
            let _ = result.try_set(Some(res));
        });
    } else {
        result.set(Some(Err(
            "Update this host's daemon to read archived chats.".into(),
        )));
    }
    let host = open.host.clone();
    let wid = open.entry.workspace_id.clone();
    let body = move || match result.get() {
        None => view! { <div class="ac-empty t-mono">"Opening…"</div> }.into_any(),
        Some(Err(e)) => view! { <div class="ac-empty">{e}</div> }.into_any(),
        Some(Ok((m, _))) if m.is_empty() => {
            view! { <div class="ac-empty">"No chat was saved for this session."</div> }.into_any()
        }
        Some(Ok((entries, reader))) => {
            let tl = timeline::get(&host, &format!("archive:{wid}"));
            tl.reset_with(&json!({ "entries": entries, "hasOlder": !reader.agents.is_empty() }));
            tl.loading_older.set(false);
            let provider = about.with_untracked(|h| h.provider.clone());
            view! { <ArchivedTimeline tl=tl.clone() provider=provider on_earlier=earlier(tl, reader) /> }
                .into_any()
        }
    };

    // The row in the list and this page show the same progress and error.
    let archive = store();
    let op = {
        let (host, wid) = (open.host.clone(), open.entry.workspace_id.clone());
        Memo::new(move |_| archive.op(&host, &wid))
    };
    let host = open.host.clone();
    let up = Memo::new(move |_| online(&host));
    let busy = Signal::derive(move || matches!(op.get(), Some(RowOp::Restoring(_))));
    let blocked = Signal::derive(move || {
        !up.get() || matches!(op.get(), Some(RowOp::Pending(_) | RowOp::Running(_)))
    });
    let restore = move |_| {
        if busy.get_untracked() || blocked.get_untracked() {
            return;
        }
        let open = open.clone();
        let agent = first_agent.get_untracked();
        spawn_local(async move {
            let restored = archive
                .restore_now(&open.host, &open.entry, agent.as_deref())
                .await;
            // Whoever went elsewhere meanwhile stays there.
            let here = first_agent.try_get_untracked().is_some();
            match restored {
                Ok(Some(chat)) if here => {
                    app.conn.activate(&open.host);
                    app.ui.open_chat(chat);
                }
                Ok(_) => {
                    let title = format!("Restored {}", open.entry.title);
                    app.toasts.push(Toast::new(ToastKind::Ok, title));
                    if here {
                        on_back.run(());
                    }
                }
                Err(e) if !here => {
                    let title = format!("Could not restore {}", open.entry.title);
                    app.toasts
                        .push(Toast::new(ToastKind::Error, title).detail(e));
                }
                Err(_) => {}
            }
        });
    };
    let phone = app.viewport.form_factor.get_untracked() == FormFactor::Phone;
    view! {
        <div class="chat archived" class:phone=phone>
            <ArchivedHeader head=about on_back=on_back>
                <span class="ac-restore" title=move || (!up.get()).then_some("The host is not connected.")>
                    <Button
                        label=Signal::derive(move || if busy.get() { "Restoring…" } else { "Restore" }.to_string())
                        kind=ButtonKind::Primary
                        icon=Ico::RotateCcw
                        busy=busy
                        disabled=blocked
                        on_press=Callback::new(restore)
                    />
                </span>
            </ArchivedHeader>
            {move || match op.get() {
                Some(RowOp::Failed(e)) => Some(view! {
                    <div class="ac-fail" role="alert">{e}</div>
                }),
                _ => None,
            }}
            {body}
        </div>
    }
}

/// Loads the page before the rows of `tl`, one at a time.
fn earlier(tl: timeline::Timeline, reader: Reader) -> Callback<()> {
    let reader = StoredValue::new(reader);
    Callback::new(move |_| {
        if tl.loading_older.get_untracked() {
            return;
        }
        tl.loading_older.set(true);
        let tl = tl.clone();
        let mut next = reader.get_value();
        spawn_local(async move {
            let page = next.page(timeline::PAGE_LIMIT).await;
            // The chat may have been closed, and opened again, meanwhile.
            if reader.try_get_value().is_none() {
                return;
            }
            match page {
                Ok(entries) => {
                    let older = !next.agents.is_empty();
                    reader.set_value(next);
                    tl.prepend(&json!({ "entries": entries, "hasOlder": older }));
                }
                Err(e) => {
                    let t = Toast::new(ToastKind::Error, "Could not load earlier messages");
                    state::get().toasts.push(t.detail(e));
                }
            }
            tl.loading_older.set(false);
        });
    })
}

/// Saved messages as timeline entries, the first of them at `start` in the conversation.
fn entries_of(start: u64, messages: &[Value]) -> Vec<Value> {
    let entries = messages.iter().zip(start..);
    entries.filter_map(|(m, seq)| entry_of(seq, m)).collect()
}

/// A saved message as the timeline entry the live chat would have held, `seq` being its place
/// in the conversation.
fn entry_of(seq: u64, m: &Value) -> Option<Value> {
    let text = m["text"].as_str().unwrap_or("");
    let item = match m["role"].as_str()? {
        "cut" if m["item"].is_object() => m["item"].clone(),
        "cut" => json!({ "type": "compaction", "status": "completed", "trigger": "manual",
            "cleanCut": { "summary": text } }),
        "tool" | "user" if m["item"].is_object() => m["item"].clone(),
        "tool" => return None,
        "user" => json!({ "type": "user_message", "text": text }),
        _ => json!({ "type": "assistant_message", "text": text }),
    };
    Some(json!({ "seq": seq + 1, "timestamp": m["timestamp"], "item": item }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_chat_reads_as_live_rows_in_order() {
        let cut =
            json!({ "type": "compaction", "cleanCut": { "summary": "s", "reason": "manual" } });
        let messages = [
            json!({ "role": "user", "text": "one", "timestamp": "t" }),
            json!({ "role": "assistant", "text": "ok", "timestamp": "t" }),
            json!({ "role": "cut", "text": "s", "timestamp": "t", "item": cut }),
            json!({ "role": "cut", "text": "older daemon", "timestamp": "t" }),
            json!({ "role": "tool", "text": "", "timestamp": "t" }),
            json!({ "role": "tool", "text": "", "timestamp": "t",
                "item": { "type": "reasoning", "text": "hm" } }),
        ];
        let entries = entries_of(7, &messages);
        let seqs: Vec<u64> = entries.iter().filter_map(|e| e["seq"].as_u64()).collect();
        assert_eq!(seqs, [8, 9, 10, 11, 13]);
        assert_eq!(entries[2]["item"], cut);
        assert_eq!(
            entries[3]["item"]["cleanCut"]["summary"].as_str(),
            Some("older daemon")
        );
        assert_eq!(entries[4]["item"]["type"], "reasoning");
    }
}

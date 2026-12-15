//! Archive › Chats: browse and full-text search archived chats without unarchiving them.
//! Reads the daemon's minimal transcripts (user and assistant messages only); opening one
//! shows the chat read-only. Restore stays on the Workspaces tab.
//!
//! Data: `archive.chats.search` (debounced as you type) and `archive.chats.get_transcript`,
//! gated on `server_info.features.archivedChats`.

use frogg_render::Markdown;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;

use crate::components::{Ico, Icon};
use crate::state::config::ago;
use crate::state::{self};

/// One list row, from an `ArchivedChat` on the wire.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatRow {
    pub workspace_id: String,
    pub agent_id: String,
    pub title: String,
    pub provider: String,
    pub archived_at: String,
    pub branch: Option<String>,
    pub messages: u64,
    pub snippet: Option<String>,
}

impl ChatRow {
    pub fn from_json(v: &Value) -> Option<Self> {
        Some(Self {
            workspace_id: v["workspaceId"].as_str()?.to_owned(),
            agent_id: v["agentId"].as_str()?.to_owned(),
            title: v["title"]
                .as_str()
                .filter(|t| !t.trim().is_empty())
                .or(v["workspaceTitle"].as_str())
                .unwrap_or("Untitled chat")
                .to_owned(),
            provider: v["provider"].as_str().unwrap_or("").to_owned(),
            archived_at: v["archivedAt"].as_str().unwrap_or("").to_owned(),
            branch: v["branch"].as_str().map(str::to_owned),
            messages: v["messageCount"].as_u64().unwrap_or(0),
            snippet: v["snippet"].as_str().map(str::to_owned),
        })
    }
}

/// The snippet split around the query's terms, for highlighting: (text, is_match).
pub fn highlight(text: &str, query: &str) -> Vec<(String, bool)> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    let lower = text.to_lowercase();
    // Byte ranges line up only when lowercasing keeps lengths; otherwise skip highlighting.
    if terms.is_empty() || lower.len() != text.len() {
        return vec![(text.to_owned(), false)];
    }
    let mut marks = vec![false; text.len()];
    for t in &terms {
        let mut from = 0;
        while let Some(at) = lower[from..].find(t.as_str()) {
            let start = from + at;
            marks[start..start + t.len()]
                .iter_mut()
                .for_each(|m| *m = true);
            from = start + t.len();
        }
    }
    let mut out: Vec<(String, bool)> = Vec::new();
    for (i, ch) in text.char_indices() {
        let m = marks[i];
        match out.last_mut() {
            Some((s, lm)) if *lm == m => s.push(ch),
            _ => out.push((ch.to_string(), m)),
        }
    }
    out
}

#[derive(Clone, PartialEq)]
enum List {
    Loading,
    Ready(Vec<ChatRow>),
    Failed(String),
}

#[component]
pub fn ArchivedChats(
    /// Limits the list to one workspace's chats (opening it straight away when it has one).
    #[prop(optional)]
    workspace: Option<RwSignal<Option<String>>>,
) -> impl IntoView {
    let workspace = workspace.unwrap_or_else(|| RwSignal::new(None));
    let app = state::get();
    let query = RwSignal::new(String::new());
    let list = RwSignal::new(List::Loading);
    let open = RwSignal::new(None::<ChatRow>);
    let seq = StoredValue::new(0u32);
    let supported = Memo::new(move |_| {
        app.conn
            .client()
            .is_some_and(|c| c.has_feature("archivedChats"))
    });

    Effect::new(move |_| {
        let q = query.get();
        if !supported.get() {
            return;
        }
        let Some(c) = app.conn.client() else { return };
        let n = seq.get_value() + 1;
        seq.set_value(n);
        spawn_local(async move {
            if !q.is_empty() {
                crate::plugins::sandbox::sleep(220).await;
            }
            if seq.get_value() != n {
                return;
            }
            let res = c.archive_chats_search(&q, 200).await;
            if seq.get_value() != n {
                return;
            }
            list.set(match res {
                Ok(rows) => {
                    let rows: Vec<ChatRow> = rows.iter().filter_map(ChatRow::from_json).collect();
                    let mine: Vec<&ChatRow> = workspace.with_untracked(|w| {
                        rows.iter()
                            .filter(|r| w.as_deref() == Some(r.workspace_id.as_str()))
                            .collect()
                    });
                    if let [only] = mine.as_slice() {
                        open.set(Some((*only).clone()));
                    }
                    List::Ready(rows)
                }
                Err(e) => List::Failed(e.to_string()),
            });
        });
    });

    let rows = move || {
        let q = query.get();
        match list.get() {
            List::Loading => view! { <div class="ac-empty t-mono">"Loading archived chats…"</div> }.into_any(),
            List::Failed(e) => view! { <div class="ac-empty">{format!("Couldn't search archived chats: {e}")}</div> }.into_any(),
            List::Ready(r) if r.is_empty() || workspace.with(|w| w.as_ref().is_some_and(|w| !r.iter().any(|x| &x.workspace_id == w))) => {
                let msg = if q.trim().is_empty() {
                    "No archived chats yet. Archiving a session saves its chat here."
                } else {
                    "No archived chat mentions that."
                };
                view! { <div class="ac-empty">{msg}</div> }.into_any()
            }
            List::Ready(r) => {
                let ws = workspace.get();
                let r: Vec<ChatRow> = r.into_iter().filter(|x| ws.as_ref().is_none_or(|w| &x.workspace_id == w)).collect();
                view! {
                <div class="ac-count t-mono">
                    {format!("{} chats", r.len())}
                    {ws.is_some().then(|| view! {
                        <button class="ac-all" on:click=move |_| workspace.set(None)>" · Show all"</button>
                    })}
                </div>
                {r.into_iter().map(|row| {
                    let q = q.clone();
                    let snippet = row.snippet.clone().unwrap_or_default();
                    let parts = highlight(&snippet, &q);
                    let r2 = row.clone();
                    view! {
                        <button class="ac-row" on:click=move |_| open.set(Some(r2.clone()))>
                            <div class="ac-row-top">
                                <span class="ac-title">{row.title.clone()}</span>
                                <span class="ac-meta t-mono">{ago(&row.archived_at)}</span>
                            </div>
                            <div class="ac-sub t-mono">
                                {row.branch.clone().map(|b| view! { <span><Icon ico=Ico::GitBranch size=11.0 />{b}</span> })}
                                <span>{format!("{} messages", row.messages)}</span>
                                <span>{row.provider.clone()}</span>
                            </div>
                            {(!snippet.is_empty()).then(|| view! {
                                <div class="ac-snippet">
                                    {parts.into_iter().map(|(t, m)| if m {
                                        view! { <mark>{t}</mark> }.into_any()
                                    } else {
                                        view! { <span>{t}</span> }.into_any()
                                    }).collect_view()}
                                </div>
                            })}
                        </button>
                    }
                }).collect_view()}
                }
                .into_any()
            }
        }
    };

    view! {
        <div class="ac">
            <Show
                when=move || supported.get()
                fallback=|| view! { <div class="ac-empty">"Update this host's daemon to browse archived chats."</div> }
            >
                <Show
                    when=move || open.with(Option::is_some)
                    fallback=move || view! {
                        <div class="ac-search">
                            <Icon ico=Ico::Search size=13.0 class="faint" />
                            <input
                                class="ac-input"
                                type="search"
                                placeholder="Search archived chats"
                                aria-label="Search archived chats"
                                prop:value=move || query.get()
                                on:input=move |ev| query.set(event_target_value(&ev))
                            />
                        </div>
                        <div class="ac-list">{rows}</div>
                    }
                >
                    <ChatReader row=open />
                </Show>
            </Show>
        </div>
    }
}

/// The opened chat, read-only: no composer, no actions beyond going back.
#[component]
fn ChatReader(row: RwSignal<Option<ChatRow>>) -> impl IntoView {
    let app = state::get();
    let messages = RwSignal::new(None::<Result<Vec<(String, String, String)>, String>>);
    Effect::new(move |_| {
        let Some(r) = row.get() else { return };
        let Some(c) = app.conn.client() else { return };
        messages.set(None);
        spawn_local(async move {
            let res = c
                .archive_chats_get_transcript(&r.workspace_id, &r.agent_id)
                .await
                .map(|p| {
                    p["messages"]
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .map(|m| {
                                    (
                                        m["role"].as_str().unwrap_or("").to_owned(),
                                        m["text"].as_str().unwrap_or("").to_owned(),
                                        m["timestamp"].as_str().unwrap_or("").to_owned(),
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default()
                })
                .map_err(|e| e.to_string());
            messages.set(Some(res));
        });
    });
    let head = move || {
        row.get().map(|r| {
            view! {
                <div class="ac-reader-head">
                    <button class="ac-back" title="Back to results" on:click=move |_| row.set(None)>
                        <Icon ico=Ico::ChevronLeft size=14.0 />
                        "Back"
                    </button>
                    <div class="ac-reader-title">
                        <span class="ac-title">{r.title.clone()}</span>
                        <span class="ac-sub t-mono">
                            {r.branch.clone().unwrap_or_default()}
                            {format!(" · archived {} · read only", ago(&r.archived_at))}
                        </span>
                    </div>
                </div>
            }
        })
    };
    let body = move || match messages.get() {
        None => view! { <div class="ac-empty t-mono">"Opening…"</div> }.into_any(),
        Some(Err(e)) => {
            view! { <div class="ac-empty">{format!("Couldn't open this chat: {e}")}</div> }
                .into_any()
        }
        Some(Ok(m)) if m.is_empty() => {
            view! { <div class="ac-empty">"This chat has no messages."</div> }.into_any()
        }
        Some(Ok(m)) => m
            .into_iter()
            .map(|(role, text, ts)| {
                let user = role == "user";
                view! {
                    <div class="ac-msg" class:user=user>
                        <div class="ac-msg-who t-label">
                            {if user { "You" } else { "Agent" }}
                            <span class="t-mono">{ago(&ts)}</span>
                        </div>
                        <div class="ac-msg-body"><Markdown text=text /></div>
                    </div>
                }
            })
            .collect_view()
            .into_any(),
    };
    view! {
        <div class="ac-reader">
            {head}
            <div class="ac-reader-body">{body}</div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn highlights_every_term_case_insensitively() {
        let parts = highlight("The Cookie domain is wrong", "cookie WRONG");
        assert_eq!(
            parts,
            vec![
                ("The ".into(), false),
                ("Cookie".into(), true),
                (" domain is ".into(), false),
                ("wrong".into(), true),
            ]
        );
        assert_eq!(highlight("abc", ""), vec![("abc".into(), false)]);
    }

    #[test]
    fn row_falls_back_to_workspace_title() {
        let r = ChatRow::from_json(&json!({
            "workspaceId": "w", "agentId": "a", "title": null, "workspaceTitle": "Fix login",
            "provider": "claude", "archivedAt": "2026-12-10T00:00:00Z", "branch": "fix-login",
            "messageCount": 4, "snippet": "hi"
        }))
        .unwrap();
        assert_eq!(r.title, "Fix login");
        assert_eq!(r.messages, 4);
        assert!(ChatRow::from_json(&json!({ "agentId": "a" })).is_none());
    }
}

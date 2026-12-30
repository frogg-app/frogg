//! Messages a bridge relayed from Discord (`sender.relayItems`, stamped from the plugin's
//! `onBehalfOf.items`): one bubble per Discord message instead of the agent-facing prompt text.
//! Rows without items keep the plain bubble.

use leptos::prelude::*;
use serde::Deserialize;
use serde_json::Value;

use super::quote::UserText;
use frogg_render::markdown::HostImage;

/// One relayed Discord message (protocol `MessageRelayItemSchema`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RelayItem {
    pub kind: String,
    pub thread_id: Option<String>,
    pub thread_title: Option<String>,
    pub channel_name: Option<String>,
    pub guild_id: Option<String>,
    pub author: Option<String>,
    pub time: Option<String>,
    pub text: Option<String>,
    pub images: Vec<String>,
    pub picked: Option<String>,
    pub question: Option<String>,
    // Set by plugins (`plugin_message.rs`).
    pub label: Option<String>,
    pub title: Option<String>,
    pub files: Vec<String>,
    pub url: Option<String>,
}

impl RelayItem {
    /// The relayed items of a `user_message` row; empty when none were stamped.
    pub fn of(item: &Value) -> Vec<Self> {
        item.get("sender")
            .and_then(|s| s.get("relayItems"))
            .and_then(|v| serde_json::from_value::<Vec<Self>>(v.clone()).ok())
            .unwrap_or_default()
    }

    /// "Reply in", "New post", "Answered your question", "Context".
    fn context(&self) -> (&'static str, Option<String>) {
        match self.kind.as_str() {
            "reply" => ("Reply in", self.thread_title.clone()),
            "answer" => ("Answered your question", None),
            "context" => ("Context", None),
            _ => ("New post", None),
        }
    }

    /// The message's time, as the sender stamp shows it.
    pub(super) fn short_time(&self) -> Memo<Option<String>> {
        super::sender::time_label(Signal::stored(self.time.clone()))
    }

    /// The thread on discord.com, when the guild is known.
    fn link(&self) -> Option<String> {
        Some(format!(
            "https://discord.com/channels/{}/{}",
            self.guild_id.as_deref()?,
            self.thread_id.as_deref()?
        ))
    }
}

const GLYPH: &str = "M20.3 4.4A19.6 19.6 0 0 0 15.4 3l-.6 1.3a18 18 0 0 0-5.6 0L8.6 3a19.6 19.6 0 0 0-4.9 1.4C.6 9 0 13.5.3 18a19.8 19.8 0 0 0 6 3l1.3-2a12.8 12.8 0 0 1-2-1l.5-.4a14 14 0 0 0 11.8 0l.5.4-2 1 1.3 2a19.7 19.7 0 0 0 6-3c.4-5.2-.7-9.7-3.4-13.6ZM8.5 15.3c-1.2 0-2.1-1-2.1-2.3s.9-2.3 2.1-2.3 2.2 1 2.1 2.3c0 1.2-.9 2.3-2.1 2.3Zm7 0c-1.2 0-2.1-1-2.1-2.3s.9-2.3 2.1-2.3 2.2 1 2.1 2.3c0 1.2-.9 2.3-2.1 2.3Z";

/// Every item of one delivery, each its own bubble.
#[component]
pub fn DiscordBubbles(items: Vec<RelayItem>, fallback_name: String) -> impl IntoView {
    items
        .into_iter()
        .map(|it| view! { <DiscordBubble item=it fallback_name=fallback_name.clone() /> })
        .collect_view()
}

#[component]
fn DiscordBubble(item: RelayItem, fallback_name: String) -> impl IntoView {
    let name = item
        .author
        .clone()
        .filter(|a| !a.is_empty())
        .unwrap_or(fallback_name);
    let hue = super::sender::person_hue(&format!("discord:{name}"));
    let (ctx, title) = item.context();
    let channel = item
        .channel_name
        .clone()
        .map(|c| format!("#{}", c.trim_start_matches('#')));
    let time = item.short_time();
    let link = item.link();
    let text = item.text.clone().filter(|t| !t.trim().is_empty());
    view! {
        <div class="tl-msg theirs first last tl-peer tl-dc m-enter" style=format!("--who:{hue}")>
            <div class="tl-msg-name">
                <span class="sender-name">{name.clone()}</span>
                <span class="tl-peer-kind">" · Discord"</span>
            </div>
            <div class="tl-msg-row">
                <span class="tl-avatar" aria-hidden="true">{super::sender::initial(&name)}</span>
                <div class="tl-user">
                    <div class="tl-dc-ctx">
                        <svg width="14" height="14" viewBox="0 0 24 24" aria-hidden="true">
                            <path fill="currentColor" d=GLYPH />
                        </svg>
                        {ctx}
                        {title.map(|t| view! { <b>{t}</b> })}
                    </div>
                    {item.question.clone().map(|q| view! { <div class="tl-dc-quote">{q}</div> })}
                    {text.map(|t| view! { <div class="tl-user-t"><UserText text=t /></div> })}
                    {item
                        .images
                        .iter()
                        .map(|src| view! {
                            <span class="tl-user-img-wrap"><HostImage src=src.clone() alt="Discord attachment".to_owned() /></span>
                        })
                        .collect_view()}
                    {item.picked.clone().map(|p| view! {
                        <div class="tl-dc-pick"><span>"Picked"</span>{p}</div>
                    })}
                </div>
            </div>
            <div class="tl-msg-meta">
                {channel.map(|c| view! { <span class="tl-device">{c}</span> })}
                <span class="tl-msg-time">
                    {move || time.get()}
                    {link.map(|l| view! {
                        {move || time.with(Option::is_some).then_some(" · ")}
                        <a href=l target="_blank" rel="noopener">"Open thread ↗"</a>
                    })}
                </span>
            </div>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_items_and_builds_link() {
        let row = json!({"sender": {"principalId": "discord:1", "clientKey": "k", "source": "discord",
        "relayItems": [
            {"kind": "reply", "threadId": "9", "guildId": "7", "author": "st3v3", "text": "hi",
             "images": ["/a.png"], "threadTitle": "T"},
            {"kind": "answer", "picked": "Mockup first", "question": "Q?"}
        ]}});
        let items = RelayItem::of(&row);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].link().as_deref(),
            Some("https://discord.com/channels/7/9")
        );
        assert_eq!(items[0].context(), ("Reply in", Some("T".into())));
        assert_eq!(items[1].link(), None);
        assert_eq!(items[1].context().0, "Answered your question");
    }

    #[test]
    fn rows_without_items_fall_back() {
        assert!(RelayItem::of(&json!({"sender": {"principalId": "owner"}})).is_empty());
        assert!(RelayItem::of(&json!({"text": "x"})).is_empty());
        assert!(RelayItem::of(&json!({"sender": {"relayItems": "bad"}})).is_empty());
    }
}

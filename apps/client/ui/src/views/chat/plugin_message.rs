//! Messages a plugin sent with a `view` (`sender.plugin` + `sender.relayItems`): bubbles under the
//! plugin's own name and icon instead of the agent-facing prompt text. Discord has its own
//! (`discord.rs`).

use leptos::prelude::*;
use serde_json::Value;

use super::discord::RelayItem;
use super::quote::UserText;
use frogg_render::markdown::HostImage;

/// The plugin a row came through, and the person it speaks for.
#[derive(Clone, Debug, PartialEq)]
pub struct MessagePlugin {
    pub id: String,
    pub name: String,
    pub icon: Option<String>,
    /// None when the plugin itself speaks.
    pub person: Option<String>,
}

impl MessagePlugin {
    pub fn of(item: &Value) -> Option<Self> {
        let sender = item.get("sender")?;
        let plugin = sender.get("plugin")?;
        let text = |v: &Value, k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
        };
        let id = text(plugin, "id")?;
        let itself = text(sender, "principalId").is_none_or(|p| p == format!("plugin:{id}:self"));
        Some(Self {
            name: text(plugin, "name")?,
            // Only an inline image: a message never makes the app fetch something.
            icon: text(plugin, "icon").filter(|i| i.starts_with("data:image/")),
            person: text(sender, "displayName").filter(|_| !itself),
            id,
        })
    }
}

/// A link a plugin may offer: web pages only.
fn web_link(url: Option<&str>) -> Option<String> {
    url.filter(|u| u.starts_with("https://") || u.starts_with("http://"))
        .map(str::to_owned)
}

/// Every item of one message, each its own bubble.
#[component]
pub fn PluginBubbles(items: Vec<RelayItem>, plugin: MessagePlugin) -> impl IntoView {
    items
        .into_iter()
        .map(|it| view! { <PluginBubble item=it plugin=plugin.clone() /> })
        .collect_view()
}

#[component]
fn PluginBubble(item: RelayItem, plugin: MessagePlugin) -> impl IntoView {
    let filled = |s: Option<String>| s.filter(|t| !t.trim().is_empty());
    let person = filled(item.author.clone()).or(plugin.person);
    let who = person.clone().unwrap_or_else(|| plugin.name.clone());
    let hue = super::sender::person_hue(&format!("{}:{who}", plugin.id));
    let time = item.short_time();
    let link = web_link(item.url.as_deref());
    let icon = |class: &'static str| {
        plugin
            .icon
            .clone()
            .map(|src| view! { <img class=class src=src alt="" /> })
    };
    // The plugin's own words carry its icon as the avatar; a person keeps their initial.
    let own_avatar = person.is_none().then(|| icon("tl-pm-icon")).flatten();
    let avatar_class = if own_avatar.is_some() {
        "tl-avatar tl-pm-avatar"
    } else {
        "tl-avatar"
    };
    let avatar = match own_avatar {
        Some(img) => img.into_any(),
        None => super::sender::initial(&who).into_any(),
    };
    let label = filled(item.label.clone());
    let title = filled(item.title.clone());
    let context = (label.is_some() || title.is_some()).then(|| {
        view! {
            <div class="tl-dc-ctx">
                {person.is_some().then(|| icon("tl-pm-glyph"))}
                {label}
                {title.map(|t| view! { <b>{t}</b> })}
            </div>
        }
    });
    let alt = format!("Attachment from {}", plugin.name);
    view! {
        <div class="tl-msg theirs first last tl-peer tl-dc m-enter" style=format!("--who:{hue}")>
            <div class="tl-msg-name">
                <span class="sender-name">{who.clone()}</span>
                {person.is_some().then(|| view! {
                    <span class="tl-peer-kind">{format!(" · {}", plugin.name)}</span>
                })}
            </div>
            <div class="tl-msg-row">
                <span class=avatar_class aria-hidden="true">{avatar}</span>
                <div class="tl-user">
                    {context}
                    {filled(item.question.clone()).map(|q| view! { <div class="tl-dc-quote">{q}</div> })}
                    {filled(item.text.clone()).map(|t| view! { <div class="tl-user-t"><UserText text=t /></div> })}
                    {item
                        .images
                        .iter()
                        .map(|src| view! {
                            <span class="tl-user-img-wrap"><HostImage src=src.clone() alt=alt.clone() /></span>
                        })
                        .collect_view()}
                    {item
                        .files
                        .iter()
                        .map(|f| view! { <div class="tl-dc-pick"><span>"File"</span>{f.clone()}</div> })
                        .collect_view()}
                    {filled(item.picked.clone()).map(|p| view! {
                        <div class="tl-dc-pick"><span>"Picked"</span>{p}</div>
                    })}
                </div>
            </div>
            <div class="tl-msg-meta">
                <span class="tl-msg-time">
                    {move || time.get()}
                    {link.map(|l| view! {
                        {move || time.with(Option::is_some).then_some(" · ")}
                        <a href=l target="_blank" rel="noopener">{format!("Open in {} ↗", plugin.name)}</a>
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
    fn tells_the_plugin_from_the_people_it_speaks_for() {
        let row = |principal: &str, name: &str| {
            json!({"sender": {"principalId": principal, "displayName": name, "source": "plugin",
                "plugin": {"id": "fx.p", "name": "Proto", "icon": "https://example.com/a.png"}}})
        };
        let own = MessagePlugin::of(&row("plugin:fx.p:self", "Proto")).unwrap();
        assert_eq!((own.person, own.icon), (None, None));
        let ann = MessagePlugin::of(&row("plugin:fx.p:7", "Ann")).unwrap();
        assert_eq!(ann.person.as_deref(), Some("Ann"));
        // Discord's rows, and plain ones, are not a plugin's.
        assert!(MessagePlugin::of(&json!({"sender": {"source": "discord"}})).is_none());
        assert!(MessagePlugin::of(&json!({"text": "x"})).is_none());
    }

    #[test]
    fn links_only_to_web_pages() {
        assert!(web_link(Some("https://a.b/c")).is_some());
        assert!(web_link(Some("javascript:alert(1)")).is_none());
        assert!(web_link(None).is_none());
    }
}

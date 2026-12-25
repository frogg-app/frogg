//! Plugin sessions outside the main list: a plugin's own Sessions tab, and the note under the main
//! list that says how many it hides. Both draw the main list's model and rows.

use leptos::prelude::*;

use super::menus::{At, Entry, PopMenu, SessionMenu};
use super::{group_key, hidden_text, menus, model, GroupView, HiddenBy, Model};
use crate::components::{Ico, Icon};
use crate::i18n::t;
use crate::state::plugin_sessions;
use crate::state::sessions as list;
use crate::views::panels::plugins_hub::{attention_text, sessions_text};

/// The sessions one plugin started on the active host.
#[component]
pub fn PluginSessions(#[prop(into)] plugin: String) -> impl IntoView {
    list::subwork::watch();
    let m = Memo::new(move |_| model("", Some(&plugin)));
    let menu_at = RwSignal::new(None::<At>);
    let menu_agent = RwSignal::new(None::<String>);
    let on_menu = Callback::new(move |(id, at): (String, At)| {
        menu_agent.set(Some(id));
        menu_at.set(Some(at));
    });
    view! {
        <div class="slist pl-sessions" data-testid="plugin-sessions">
            <For
                each=move || m.get().groups
                key=group_key
                children=move |g| view! { <GroupView g=g sec=None m=m chat=false on_menu=on_menu /> }
            />
            <Show when=move || m.with(|m| m.groups.is_empty())>
                <div class="pl-sessions-none">
                    <span>{move || t("plg.sessions.none")}</span>
                    <span class="faint pn-small">{move || t("plg.sessions.none_hint")}</span>
                </div>
            </Show>
            <SessionMenu at=menu_at agent=menu_agent />
        </div>
    }
}

/// The last part of a plugin's id: `frogg.discord` reads "discord".
fn short(id: &str) -> &str {
    id.rsplit('.').find(|s| !s.is_empty()).unwrap_or(id)
}

fn totals(hidden: &[HiddenBy]) -> (usize, usize) {
    hidden.iter().fold((0, 0), |(n, a), h| {
        (n + h.tally.sessions, a + h.tally.attention)
    })
}

/// Under the list: how many plugin sessions it leaves out and how many of them need the owner.
/// Opens the plugin's Sessions tab, or a choice of them.
#[component]
pub(super) fn HiddenNote(m: Memo<Model>) -> impl IntoView {
    let app = crate::state::get();
    let hidden = Memo::new(move |_| m.with(|m| m.hidden.clone()));
    let at = RwSignal::new(None::<At>);
    let entries = Signal::derive(move || {
        let list = hidden.get();
        let hosts = list.iter().any(|h| h.host != list[0].host);
        list.into_iter()
            .map(|h| {
                let mut hint = vec![sessions_text(h.tally.sessions)];
                if h.tally.attention > 0 {
                    hint.push(attention_text(h.tally.attention));
                }
                if let Some(host) = app.hosts.find(&h.host).filter(|_| hosts) {
                    hint.push(host.name);
                }
                let label = short(&h.plugin).to_owned();
                Entry::item(label, move || plugin_sessions::open(&h.host, &h.plugin))
                    .hint(hint.join(" · "))
                    .icon(Ico::Puzzle)
            })
            .collect::<Vec<_>>()
    });
    let press = move |ev: web_sys::MouseEvent| {
        let list = hidden.get_untracked();
        match list.as_slice() {
            [one] => plugin_sessions::open(&one.host, &one.plugin),
            _ => at.set(Some(menus::below(&ev, false, 260.0))),
        }
    };
    view! {
        <Show when=move || hidden.with(|h| !h.is_empty())>
            <button class="slist-plugins" on:click=press>
                <Icon ico=Ico::Puzzle size=13.0 class="faint" />
                <span class="slist-plugins-t">{move || hidden_text(hidden.with(|h| totals(h).0))}</span>
                {move || {
                    let n = hidden.with(|h| totals(h).1);
                    (n > 0).then(|| view! { <span class="pl-chip t-mono warn">{attention_text(n)}</span> })
                }}
                <Icon ico=Ico::ChevronRight size=13.0 class="faint" />
            </button>
        </Show>
        <PopMenu at=at entries=entries width=260.0 />
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::plugin_sessions::Tally;

    #[test]
    fn the_note_adds_up_every_plugin() {
        let by = |plugin: &str, sessions, attention| HiddenBy {
            host: "h".into(),
            plugin: plugin.into(),
            tally: Tally {
                sessions,
                attention,
            },
        };
        assert_eq!(totals(&[by("a", 30, 1), by("b", 2, 0)]), (32, 1));
        assert_eq!((short("frogg.discord"), short("fx")), ("discord", "fx"));
    }
}

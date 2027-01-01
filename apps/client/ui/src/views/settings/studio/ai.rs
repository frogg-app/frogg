//! The studio's assistant: one request is one short-lived agent on the active host, told the
//! theme contract and the draft as it is, answering with the changed draft as JSON. The agent is
//! given nothing to do in the project, refused whatever it asks for, and deleted once it answered.

use frogg_client_core::protocol::inbound;
use frogg_client_core::{DaemonClient, FetchAgentTimelineOptions};
use serde_json::{json, Value};

use super::Draft;
use crate::plugins::sandbox::sleep;
use crate::state::timeline;
use crate::theme::layouts::{self, LayoutSpec};
use crate::theme::look;
use crate::theme::themes::{self, ThemeSpec, THEMES};

const POLL_MS: i32 = 1_000;
/// Longest wait for an answer, in polls.
const POLLS: u32 = 300;

/// What came back: the draft to show and a line about it.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub draft: Draft,
    pub note: String,
}

fn names<T: Copy>(all: &[T], name: fn(T) -> &'static str) -> String {
    all.iter().map(|v| name(*v)).collect::<Vec<_>>().join(" | ")
}

/// The contract, from the same enums the app reads, so the two can't drift apart.
fn contract() -> String {
    use layouts::*;
    use look::*;
    let themes = THEMES
        .iter()
        .map(|t| format!("{} ({}): {}", t.id, t.scheme, t.description))
        .collect::<Vec<_>>()
        .join("\n");
    let arranged = LAYOUTS
        .iter()
        .map(|l| format!("{}: {}", l.id, l.description))
        .collect::<Vec<_>>()
        .join("\n");
    let components = [
        ("button", names(ButtonVariant::ALL, ButtonVariant::as_str)),
        ("shape", names(Shape::ALL, Shape::as_str)),
        ("card", names(CardVariant::ALL, CardVariant::as_str)),
        ("tabs", names(TabsVariant::ALL, TabsVariant::as_str)),
        ("chip", names(ChipVariant::ALL, ChipVariant::as_str)),
        ("row-hover", names(RowHover::ALL, RowHover::as_str)),
        ("msg-user", names(MsgUser::ALL, MsgUser::as_str)),
        (
            "msg-assistant",
            names(MsgAssistant::ALL, MsgAssistant::as_str),
        ),
        ("prose", names(Prose::ALL, Prose::as_str)),
        ("tool-row", names(ToolRow::ALL, ToolRow::as_str)),
        ("meter", names(Meter::ALL, Meter::as_str)),
        ("session-list", names(SessionList::ALL, SessionList::as_str)),
        ("list-density", names(ListDensity::ALL, ListDensity::as_str)),
    ]
    .map(|(k, v)| format!("{k}: {v}"))
    .join("\n");
    format!(
        r##"THEME
- "extends": one of the built-in themes below; whatever you leave out comes from it.
- "scheme": "dark" | "light", matching the theme it extends.
- "colors": "#rrggbb" values. bg app background; bg2 sidebars; panel cards; raise raised controls and menus; text, muted, faint for primary, secondary and tertiary text; cyan the accent whatever its hue; cyan2 accent text and links; deep a deeper accent for gradients; mint success; amber warning; coral danger; violet second accent; onAccent text on the accent; onWarn text on amber; addText, delText diff text; ink the base of hairlines and hover washes; shadow.
- "tokens": CSS values. corners "cut" | "round"; ornaments "on" | "off"; r-card, r-menu, r-button, r-field, r-chip, r-row radii such as "8px"; bw border width; glow "0" to "1"; font-body, font-display, font-mono (fonts that systems have, with fallbacks); accent-fill and accent-bar a colour or a gradient; label-transform "uppercase" | "none".
- "components":
{components}
- "density": compact | comfortable | airy
Built-in themes:
{themes}

LAYOUT
- "layouts" in the theme: [id of one built-in layout], or null "layout" with it; or write "layout" for one of your own: {{"id","label","description","extends": built-in id, and any of}}
nav: {nav}
sessions: {sessions}
side: {side}
header: {header}
composer: {composer}
usage: {usage}
surface: {surface}
aside: true | false (a pane with changes and terminals); asidePlace: {aside}
columnSearch, statusInColumn: true | false
columnWidth 220-520, railWidth 48-80, timelineWidth 560-1600 or 0 to fill, gutter 12-64, asideWidth 200-640
Built-in layouts:
{arranged}

CONTRAST
text, muted and faint need 4.5:1 on each of bg, bg2, panel and raise. cyan, cyan2, mint, amber, coral and violet need 3:1 on bg, panel and raise. onAccent needs 3:1 on cyan, onWarn on amber."##,
        nav = names(Nav::ALL, Nav::as_str),
        sessions = names(SessionsPlace::ALL, SessionsPlace::as_str),
        side = names(Side::ALL, Side::as_str),
        header = names(Header::ALL, Header::as_str),
        composer = names(Composer::ALL, Composer::as_str),
        usage = names(UsagePlace::ALL, UsagePlace::as_str),
        surface = names(Surface::ALL, Surface::as_str),
        aside = names(AsidePlace::ALL, AsidePlace::as_str),
    )
}

pub fn prompt(ask: &str, draft: &Draft) -> String {
    let now = serde_json::to_string(&json!({ "theme": draft.theme, "layout": draft.layout }))
        .unwrap_or_default();
    format!(
        r#"You design themes for Frogg, an app for running coding agents. Change the draft below to match the request. Do not use any tools and do not read or write files: everything you need is here.

{}

DRAFT
{now}

REQUEST
{ask}

Answer with one JSON object and nothing else:
{{"theme": <the whole theme>, "layout": <your own layout, or null to use the built-in one named in theme.layouts>, "note": "<one short sentence on what you did>"}}
Keep what the request doesn't mention. Give the theme a short fitting "label" if it still has the one it started with. Only change the layout when the request is about arrangement, or clearly implies one."#,
        contract()
    )
}

/// The JSON object in an answer that may have prose or a code fence around it.
fn object_in(text: &str) -> Option<Value> {
    let (from, to) = (text.find('{')?, text.rfind('}')?);
    serde_json::from_str(text.get(from..=to)?).ok()
}

/// The draft an answer describes. It keeps the id of the draft it came from, and only what the
/// app would accept from a pasted theme.
pub fn read(text: &str, was: &Draft) -> Result<Answer, String> {
    let v = object_in(text).ok_or("The answer had no theme in it. Try again.")?;
    let mut theme = v.get("theme").cloned().unwrap_or(Value::Null);
    if let Some(t) = theme.as_object_mut() {
        t.insert("id".into(), was.theme.id.clone().into());
        t.remove("customLayouts");
        if t.get("label")
            .and_then(Value::as_str)
            .is_none_or(|l| l.trim().is_empty())
        {
            t.insert("label".into(), was.theme.label.clone().into());
        }
        // One bad value must not lose the rest: keep the text ones.
        for k in ["colors", "tokens", "components", "syntax", "terminal"] {
            if let Some(m) = t.get_mut(k).and_then(Value::as_object_mut) {
                m.retain(|_, v| v.is_string());
            }
        }
    }
    let mut theme: ThemeSpec = themes::parse_user_theme(&theme.to_string())?;
    let layout = v
        .get("layout")
        .filter(|l| l.is_object())
        .and_then(|l| serde_json::from_value::<LayoutSpec>(l.clone()).ok())
        .map(|l| own_layout(l, &theme));
    if layout.is_none() {
        // Only built-in layouts can be named without bringing one.
        theme
            .layouts
            .retain(|l| layouts::LAYOUTS.iter().any(|b| b.id == l));
        if theme.layouts.is_empty() {
            theme.layouts.clone_from(&was.theme.layouts);
        }
    }
    let note = v.get("note").and_then(Value::as_str).unwrap_or_default();
    Ok(Answer {
        draft: Draft { theme, layout },
        note: note.chars().take(300).collect(),
    })
}

/// A layout under the theme's own id, so saving the theme again replaces it.
pub fn own_layout(mut l: LayoutSpec, theme: &ThemeSpec) -> LayoutSpec {
    l.id.clone_from(&theme.id);
    if l.label.trim().is_empty() {
        l.label.clone_from(&theme.label);
    }
    l
}

/// Who answers: a provider on the host, and the folder its agent starts in.
#[derive(Debug, Clone, PartialEq)]
pub struct Asked {
    pub provider: String,
    pub cwd: String,
}

/// Asks for a change to `draft`. `live` turns false when the user stopped waiting.
pub async fn ask(
    c: &DaemonClient,
    who: &Asked,
    text: &str,
    draft: &Draft,
    live: impl Fn() -> bool,
) -> Result<Answer, String> {
    let req: inbound::CreateAgentRequest = crate::state::projects::build(json!({
        "requestId": "",
        "config": { "provider": who.provider, "cwd": who.cwd, "title": "Theme studio" },
        "initialPrompt": prompt(text, draft),
    }))?;
    let agent = c.create_agent(&req).await.map_err(|e| e.to_string())?;
    let id = agent["id"].as_str().unwrap_or_default().to_owned();
    let said = wait(c, &id, live).await;
    let _ = c.delete_agent(&id).await;
    read(&said?, draft)
}

/// The agent's reply, once its turn is over.
async fn wait(c: &DaemonClient, id: &str, live: impl Fn() -> bool) -> Result<String, String> {
    for _ in 0..POLLS {
        sleep(POLL_MS).await;
        if !live() {
            return Err("Stopped.".into());
        }
        // A dropped connection comes back; the agent goes on meanwhile.
        let Ok(p) = c.fetch_agent(id).await else {
            continue;
        };
        for ask in p.agent["pendingPermissions"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if let Some(ask) = ask["id"].as_str() {
                let no = json!({ "behavior": "deny", "message": "Answer with the JSON only." });
                let _ = c.respond_to_permission(id, ask, no);
            }
        }
        match p.agent["status"].as_str().unwrap_or_default() {
            "error" => {
                let why = p.agent["lastError"].as_str().unwrap_or("The agent failed.");
                return Err(why.to_owned());
            }
            "idle" | "closed" => {
                let said = reply(c, id).await?;
                // Idle before its first turn has nothing to read yet.
                if !said.trim().is_empty() {
                    return Ok(said);
                }
            }
            _ => {}
        }
    }
    Err("No answer after five minutes.".into())
}

async fn reply(c: &DaemonClient, id: &str) -> Result<String, String> {
    let options = FetchAgentTimelineOptions {
        direction: Some("tail".into()),
        limit: Some(100),
        ..Default::default()
    };
    let p = c
        .fetch_agent_timeline(id, options)
        .await
        .map_err(|e| e.to_string())?;
    let p = serde_json::to_value(&p).map_err(|e| e.to_string())?;
    Ok(timeline::entries_of(&p, "entries")
        .iter()
        .filter(|e| e.kind() == "assistant_message")
        .map(timeline::Entry::text)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::look::Components;

    fn draft() -> Draft {
        Draft::from_theme("material")
    }

    #[test]
    fn reads_an_answer_with_prose_around_it_and_keeps_the_drafts_id() {
        let was = draft();
        let a = read(
            "Here you go:\n```json\n{\"theme\":{\"id\":\"evil\",\"label\":\"Sea\",\"extends\":\"material\",\
             \"colors\":{\"bg\":\"#001122\",\"panel\":7},\"css\":\"*{display:none}\"},\
             \"layout\":{\"id\":\"z\",\"nav\":\"dock\"},\"note\":\"Blue.\"}\n```",
            &was,
        )
        .unwrap();
        assert_eq!(a.draft.theme.id, was.theme.id);
        assert_eq!(a.draft.theme.label, "Sea");
        assert_eq!(a.draft.theme.colors.len(), 1, "the number is dropped");
        assert!(a.draft.theme.css.is_empty());
        let l = a.draft.layout.unwrap();
        assert_eq!((l.id, l.label.as_str()), (was.theme.id, "Sea"));
        assert_eq!(a.note, "Blue.");
    }

    #[test]
    fn a_named_layout_must_exist_and_a_bad_answer_is_an_error() {
        let was = draft();
        let a = read(
            r#"{"theme":{"label":"A","layouts":["nope","dock"]},"layout":null}"#,
            &was,
        );
        assert_eq!(a.unwrap().draft.theme.layouts, ["dock"]);
        let a = read(r#"{"theme":{"label":"A","layouts":["nope"]}}"#, &was).unwrap();
        assert_eq!(a.draft.theme.layouts, was.theme.layouts);
        assert!(read("Sorry, I can't.", &was).is_err());
        assert!(read(r#"{"theme":{"extends":"gone"}}"#, &was).is_err());
    }

    #[test]
    fn the_prompt_names_every_layout_and_component_value() {
        let p = prompt("make it green", &draft());
        for l in layouts::LAYOUTS {
            assert!(p.contains(l.id));
        }
        for (_, v) in Components::BRACKET.attrs() {
            assert!(
                v == "head" || v == "chip" || v == "with-hints" || v == "bang" || p.contains(v)
            );
        }
        assert!(p.contains("make it green"));
    }
}

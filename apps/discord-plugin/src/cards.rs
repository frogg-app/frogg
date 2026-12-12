//! Message bodies: plain chunks, `--ask` button rows and Components V2 cards, as discord.mjs
//! builds them.

use regex::Regex;
use serde_json::{json, Value};
use std::sync::OnceLock;

pub const REPO_URL: &str = "https://github.com/frogg-app/frogg";
pub const MAX_ASK: usize = 9;
pub const IS_COMPONENTS_V2: u64 = 1 << 15;

#[derive(Debug, Clone, PartialEq)]
pub struct AskOpt {
    pub i: usize,
    pub label: String,
    pub danger: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub opts: Vec<AskOpt>,
    pub multi: bool,
}

/// `--ask "A|B|!C"`: 2–9 options, "!" marks a destructive one.
pub fn parse_ask(options: &str, multi: bool) -> Result<Ask, String> {
    let opts: Vec<&str> = options
        .split('|')
        .map(str::trim)
        .filter(|x| !x.is_empty())
        .collect();
    if opts.len() < 2 || opts.len() > MAX_ASK {
        return Err(format!("--ask takes 2-{MAX_ASK} options separated by |"));
    }
    let bang = Regex::new(r"^!\s*").unwrap();
    Ok(Ask {
        opts: opts
            .iter()
            .enumerate()
            .map(|(i, o)| AskOpt {
                i,
                label: bang.replace(o, "").into_owned(),
                danger: o.starts_with('!'),
            })
            .collect(),
        multi,
    })
}

/// JS `s.slice(0, n)` by characters.
pub fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// Button rows for an ask (five per row), or one multi-select dropdown for `--multi`. Every option
/// looks the same so none reads as pre-picked; only "!" options are red.
pub fn ask_rows(ask: &Ask) -> Vec<Value> {
    if ask.multi {
        return vec![json!({
            "type": 1,
            "components": [{
                "type": 3,
                "custom_id": "askm",
                "placeholder": "Pick any",
                "min_values": 1,
                "max_values": ask.opts.len(),
                "options": ask.opts.iter().map(|a| json!({ "label": cut(&a.label, 100), "value": a.i.to_string() })).collect::<Vec<_>>(),
            }],
        })];
    }
    ask.opts
        .chunks(5)
        .map(|row| {
            json!({
                "type": 1,
                "components": row.iter().map(|a| json!({
                    "type": 2,
                    "style": if a.danger { 4 } else { 2 },
                    "label": cut(&a.label, 80),
                    "custom_id": format!("ask:{}", a.i),
                })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// Splits a plain reply into Discord-sized messages, preferring line breaks.
pub fn chunks(s: &str, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut s: Vec<char> = s.chars().collect();
    while s.len() > n {
        let window = &s[..=n.min(s.len() - 1)];
        let cut = window
            .iter()
            .rposition(|&c| c == '\n')
            .filter(|&c| c >= n / 2)
            .unwrap_or(n);
        out.push(s[..cut].iter().collect());
        let mut rest = s[cut..].to_vec();
        if rest.first() == Some(&'\n') {
            rest.remove(0);
        }
        s = rest;
    }
    let tail: String = s.iter().collect();
    if !tail.trim().is_empty() {
        out.push(tail);
    }
    out
}

/// Strips the indent every line shares (and leading blank lines, trailing whitespace).
pub fn dedent(s: &str) -> String {
    // /^\s*\n/: the leading whitespace run up to its last newline.
    let lead_end = s
        .char_indices()
        .find(|(_, c)| !c.is_whitespace())
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let start = s[..lead_end].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let body = s[start..].trim_end();
    let lines: Vec<&str> = body.split('\n').collect();
    let n = lines
        .iter()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|l| {
            let k = n.min(l.len() - l.trim_start_matches(' ').len());
            &l[k..]
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct CardKind {
    pub color: u32,
    pub icon: &'static str,
    pub label: &'static str,
}

pub fn card_kind(kind: &str) -> Option<CardKind> {
    Some(match kind {
        "done" => CardKind {
            color: 0x3ba55c,
            icon: "✅",
            label: "Done",
        },
        "progress" => CardKind {
            color: 0xf0b232,
            icon: "🛠️",
            label: "In progress",
        },
        "needs" => CardKind {
            color: 0x5865f2,
            icon: "❓",
            label: "Needs you",
        },
        "error" => CardKind {
            color: 0xed4245,
            icon: "❌",
            label: "Failed",
        },
        _ => return None,
    })
}

fn re(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

/// `^[-*#\s]*`: a headline without its markdown bullet or heading marks.
pub fn strip_head(s: &str) -> String {
    static R: OnceLock<Regex> = OnceLock::new();
    re(&R, r"^[-*#\s]*").replace(s, "").into_owned()
}

/// A link button: `{ label, url }`.
#[derive(Debug, Clone, PartialEq)]
pub struct LinkButton {
    pub label: String,
    pub url: String,
}

/// A Components V2 container: status header, body sections split by `---` lines, a subtext footer
/// for `--field` values, and link buttons for sessions and URL fields.
pub fn card(
    kind: &str,
    body: &str,
    fields: &[String],
    ask: Option<&Ask>,
    sessions: &[LinkButton],
    now_secs: i64,
) -> Result<Value, String> {
    let c = card_kind(kind).ok_or("--card takes done|progress|needs|error")?;
    let trimmed = body.trim();
    let mut lines = trimmed.split('\n');
    let head = lines.next().unwrap_or("");
    let rest: Vec<&str> = lines.collect();
    let sep = |divider: bool| json!({ "type": 14, "divider": divider, "spacing": 1 });
    let mut parts = vec![json!({
        "type": 10,
        "content": cut(&format!("### {} {}\n-# {} · <t:{now_secs}:R>", c.icon, strip_head(head), c.label), 1000),
    })];
    static SEP: OnceLock<Regex> = OnceLock::new();
    let joined = rest.join("\n");
    for sec in re(&SEP, r"(?m)^\s*---\s*$")
        .split(&joined)
        .map(dedent)
        .filter(|s| !s.is_empty())
    {
        parts.push(sep(true));
        parts.push(json!({ "type": 10, "content": cut(&sec, 3000) }));
    }
    if let Some(a) = ask {
        parts.extend(ask_rows(a));
    }
    let mut buttons: Vec<LinkButton> = sessions.to_vec();
    let mut kv = Vec::new();
    for f in fields {
        match f.find('=') {
            Some(i) if i >= 1 => kv.push((f[..i].to_owned(), f[i + 1..].to_owned())),
            _ => return Err(format!("--field takes Name=value, got {f}")),
        }
    }
    static SHA: OnceLock<Regex> = OnceLock::new();
    static PR: OnceLock<Regex> = OnceLock::new();
    let href = |k: &str, v: &str| -> Option<String> {
        if re(&SHA, r"^[0-9a-f]{7,40}$").is_match(v) {
            return Some(format!("[`{}`](<{REPO_URL}/commit/{v}>)", cut(v, 8)));
        }
        let pr = v.replacen('#', "", 1);
        if !pr.is_empty()
            && pr.chars().all(|c| c.is_ascii_digit())
            && re(&PR, r"(?i)pr|pull").is_match(k)
        {
            return Some(format!("[#{pr}](<{REPO_URL}/pull/{pr}>)"));
        }
        None
    };
    let is_url = |v: &str| v.starts_with("http://") || v.starts_with("https://");
    let footer: Vec<String> = kv
        .iter()
        .filter(|(_, v)| !is_url(v))
        .map(|(k, v)| format!("**{k}** {}", href(k, v).unwrap_or_else(|| format!("`{v}`"))))
        .collect();
    if !footer.is_empty() {
        parts.push(sep(false));
        parts.push(json!({ "type": 10, "content": format!("-# {}", footer.join("  ·  ")) }));
    }
    buttons.extend(
        kv.iter()
            .filter(|(_, v)| is_url(v))
            .map(|(k, v)| LinkButton {
                label: k.clone(),
                url: v.clone(),
            }),
    );
    if !buttons.is_empty() {
        parts.push(json!({
            "type": 1,
            "components": buttons.iter().take(5).map(|b| json!({ "type": 2, "style": 5, "label": b.label, "url": b.url })).collect::<Vec<_>>(),
        }));
    }
    Ok(json!({ "type": 17, "accent_color": c.color, "components": parts }))
}

/// One status react per message, stepped through as the agent works.
pub fn react_emoji(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "eyes" => "👀",
        "queued" => "⏳",
        "thinking" => "🤔",
        "reading" => "📖",
        "investigating" => "🕵️",
        "working" => "🛠️",
        "writing" => "✍️",
        "done" => "✅",
        "error" => "❌",
        _ => return None,
    })
}

pub const REACT_KINDS: [&str; 9] = [
    "eyes",
    "queued",
    "thinking",
    "reading",
    "investigating",
    "working",
    "writing",
    "done",
    "error",
];

/// A card's subtitle label for each status.
pub fn card_status_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "eyes" => "👀 Seen",
        "queued" => "⏳ Queued",
        "thinking" => "🤔 Thinking",
        "reading" => "📖 Reading",
        "investigating" => "🕵️ Investigating",
        "working" => "🛠️ Working",
        "writing" => "✍️ Writing",
        "done" => "✅ Done",
        "error" => "❌ Failed",
        _ => return None,
    })
}

/// A bot card: a Components V2 message whose first component is a container.
pub fn is_card(m: &Value) -> bool {
    m["author"]["bot"].as_bool().unwrap_or(false)
        && m["flags"].as_u64().unwrap_or(0) & IS_COMPONENTS_V2 != 0
        && m["components"][0]["type"] == 17
}

/// Whether any component carries a pick the listener recorded (`ask:<i>:<user>`).
pub fn has_pick(cs: &Value) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    cs.as_array().is_some_and(|a| {
        a.iter().any(|c| {
            c["custom_id"]
                .as_str()
                .is_some_and(|id| re(&R, r"^askm?:[\d,]+:").is_match(id))
                || has_pick(&c["components"])
        })
    })
}

/// Rewrites a card header's status line (`-# Needs you · <t:..:R>`) to `label`. `None` when it
/// would not change.
pub fn restatus(content: &str, label: &str) -> Option<String> {
    static R: OnceLock<Regex> = OnceLock::new();
    let r = re(&R, r"\n-# [^\n·]+(?: · [^\n<]+)?? · (<t:\d+:R>)");
    let next = r
        .replacen(content, 1, |c: &regex::Captures| {
            format!("\n-# {label} · {}", &c[1])
        })
        .into_owned();
    (next != content).then_some(next)
}

/// The pick the listener recorded on an ask: `ask:<i>:<user>` on a button, `askm:<i,j>:<user>`
/// on a dropdown.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    pub choice: Value,
    pub author: String,
    pub label: Option<String>,
    pub picks: Option<Vec<usize>>,
}

pub fn picked_button(cs: &Value) -> Option<Picked> {
    static B: OnceLock<Regex> = OnceLock::new();
    static M: OnceLock<Regex> = OnceLock::new();
    for c in cs.as_array()? {
        let id = c["custom_id"].as_str().unwrap_or("");
        if c["type"] == 2 {
            if let Some(h) = re(&B, r"^ask:(\d+):(.+)$").captures(id) {
                let i: u64 = h[1].parse().unwrap_or(0);
                return Some(Picked {
                    choice: json!(i + 1),
                    author: h[2].to_owned(),
                    label: c["label"].as_str().map(str::to_owned),
                    picks: None,
                });
            }
        }
        if c["type"] == 3 {
            if let Some(h) = re(&M, r"^askm:([\d,]+):(.+)$").captures(id) {
                let picks: Vec<usize> = h[1].split(',').filter_map(|x| x.parse().ok()).collect();
                return Some(Picked {
                    choice: Value::String(
                        picks
                            .iter()
                            .map(|i| (i + 1).to_string())
                            .collect::<Vec<_>>()
                            .join(","),
                    ),
                    author: h[2].to_owned(),
                    label: None,
                    picks: Some(picks),
                });
            }
        }
        if let Some(p) = picked_button(&c["components"]) {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedents_lists() {
        assert_eq!(dedent("\n\n   - a\n   - b\n  "), "- a\n- b");
        assert_eq!(dedent("x\n  y"), "x\n  y");
        assert_eq!(dedent("   \n"), "");
    }

    #[test]
    fn chunks_on_newlines() {
        let s = format!("{}\n{}", "a".repeat(1500), "b".repeat(1000));
        let c = chunks(&s, 1900);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].len(), 1500);
        assert_eq!(c[1].len(), 1000);
        assert_eq!(chunks("short", 1900), vec!["short"]);
        assert_eq!(chunks("x".repeat(4000).as_str(), 1900).len(), 3);
    }

    #[test]
    fn card_layout() {
        let c = card(
            "done",
            "- Fixed it\nBody one\n---\n  Body two",
            &[
                "Commit=abcdef1234".into(),
                "PR=#12".into(),
                "Release=https://x.example".into(),
            ],
            None,
            &[LinkButton {
                label: "Open in Frogg".into(),
                url: "https://frogg.app/open/h/s/agent/a".into(),
            }],
            100,
        )
        .unwrap();
        let parts = c["components"].as_array().unwrap();
        assert_eq!(c["type"], 17);
        assert_eq!(c["accent_color"], 0x3ba55c);
        assert_eq!(parts[0]["content"], "### ✅ Fixed it\n-# Done · <t:100:R>");
        assert_eq!(parts[2]["content"], "Body one");
        assert_eq!(parts[4]["content"], "Body two");
        assert_eq!(
            parts[6]["content"],
            "-# **Commit** [`abcdef12`](<https://github.com/frogg-app/frogg/commit/abcdef1234>)  ·  **PR** [#12](<https://github.com/frogg-app/frogg/pull/12>)"
        );
        let row = &parts[7]["components"];
        assert_eq!(row[0]["label"], "Open in Frogg");
        assert_eq!(row[1]["url"], "https://x.example");
    }

    #[test]
    fn ask_buttons_and_multi() {
        let a = parse_ask("A|B|!C", false).unwrap();
        let rows = ask_rows(&a);
        assert_eq!(rows[0]["components"][2]["style"], 4);
        assert_eq!(rows[0]["components"][2]["label"], "C");
        assert_eq!(rows[0]["components"][1]["custom_id"], "ask:1");
        let m = ask_rows(&parse_ask("A|B", true).unwrap());
        assert_eq!(m[0]["components"][0]["max_values"], 2);
        assert!(parse_ask("A", false).is_err());
    }

    #[test]
    fn status_line_rewrite() {
        let c = "### ❓ Pick one\n-# Needs you · <t:5:R>";
        assert_eq!(
            restatus(c, "🤔 Thinking").unwrap(),
            "### ❓ Pick one\n-# 🤔 Thinking · <t:5:R>"
        );
        let twice = restatus(c, "✅ Answered").unwrap();
        assert_eq!(twice, "### ❓ Pick one\n-# ✅ Answered · <t:5:R>");
        assert!(restatus(&twice, "✅ Answered").is_none());
    }

    #[test]
    fn picks() {
        let cs = json!([{ "type": 1, "components": [{ "type": 2, "custom_id": "ask:1:paz", "label": "B" }] }]);
        let p = picked_button(&cs).unwrap();
        assert_eq!(p.choice, json!(2));
        assert_eq!(p.author, "paz");
        let cs = json!([{ "type": 1, "components": [{ "type": 3, "custom_id": "askm:0,2:paz" }] }]);
        assert_eq!(picked_button(&cs).unwrap().choice, json!("1,3"));
        assert!(has_pick(&cs));
    }
}

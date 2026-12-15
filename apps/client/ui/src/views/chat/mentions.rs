//! Agent references in text: `@agent` mentions typed in the composer, and the agent ids,
//! `s_…` session ids and `frogg://h/<server>/agent/<id>` links that show up in a conversation.
//! Each one that resolves to a session on the active host renders as a chip that opens it
//! (classic `apps/ui` `session-links/`); a link to another host opens through
//! [`crate::shell::agent_link`]. Ambiguous short ids are never guessed.

use leptos::prelude::*;

use crate::components::{Ico, Icon};
use crate::shell::agent_link;

/// A session the text can name: its agent id and the title its row shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub id: String,
    pub title: String,
}

/// What a reference opens.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// A session on the active host.
    Local(Known),
    /// A session link (possibly another host).
    Link(agent_link::Target),
}

/// One resolved reference: byte range in the text and what it opens.
#[derive(Debug, Clone, PartialEq)]
pub struct Ref {
    pub start: usize,
    pub end: usize,
    pub target: Target,
}

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

fn uuid_hex(s: &str) -> Option<String> {
    let h: String = s.trim().chars().filter(|c| *c != '-').collect();
    (h.len() == 32 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_ascii_lowercase())
}

fn crockford(bytes: &[u8]) -> String {
    let (mut bits, mut value, mut out) = (0u32, 0u64, String::new());
    for &b in bytes {
        value = (value << 8) | b as u64;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(CROCKFORD[((value >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(CROCKFORD[((value << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

/// FNV-1a over UTF-16 units with four seeds (`@frogg/protocol/session-id` `hashToBytes`).
fn hash_bytes(input: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for seed in [0x811c9dc5u32, 0x01000193, 0x9dc5811c, 0xdeadbeef] {
        let mut h = seed;
        for u in input.encode_utf16() {
            h ^= (u & 0xff) as u32;
            h = h.wrapping_mul(0x01000193);
            h ^= ((u >> 8) & 0xff) as u32;
            h = h.wrapping_mul(0x01000193);
        }
        out.extend_from_slice(&h.to_be_bytes());
    }
    out.truncate(5);
    out
}

fn short_id(id: &str) -> String {
    let bytes = match uuid_hex(id) {
        Some(h) => (0..5)
            .map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap_or(0))
            .collect(),
        None => hash_bytes(id.trim()),
    };
    crockford(&bytes)[..8].to_owned()
}

/// The `s_…` session id the daemon and the classic app derive from an agent id.
pub fn session_id(agent_id: &str) -> String {
    format!("s_{}", short_id(agent_id))
}

/// The `w_…` workspace id (same derivation under its own prefix).
pub fn workspace_short_id(workspace_id: &str) -> String {
    format!("w_{}", short_id(workspace_id))
}

fn normalize_session(s: &str) -> String {
    s.to_ascii_uppercase()
        .replace(['I', 'L'], "1")
        .replace('O', "0")
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// The session a written id names: a full agent id, an `s_…` session id, or a 7–8 character
/// hex prefix of an agent id (`mention`: an `@` token, which also takes any unique id prefix of
/// four or more characters). None when nothing or more than one session fits.
pub fn resolve<'a>(token: &str, known: &'a [Known], mention: bool) -> Option<&'a Known> {
    let t = token.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if let Some(k) = known.iter().find(|k| k.id.to_ascii_lowercase() == lower) {
        return Some(k);
    }
    if let Some(rest) = lower.strip_prefix("s_").filter(|r| r.len() == 8) {
        let want = normalize_session(rest);
        return unique(known.iter().filter(|k| short_id(&k.id) == want));
    }
    let hex_prefix = (7..=8).contains(&t.len()) && t.chars().all(|c| c.is_ascii_hexdigit());
    if hex_prefix || (mention && t.len() >= 4 && t.len() < 36) {
        return unique(
            known
                .iter()
                .filter(|k| k.id.to_ascii_lowercase().starts_with(&lower)),
        );
    }
    None
}

fn unique<'a>(mut it: impl Iterator<Item = &'a Known>) -> Option<&'a Known> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

const LINK_PREFIXES: [&str; 3] = ["frogg://h/", "frogg-next://h/", "https://frogg.app/open/h/"];

/// Cheap check so text with nothing that could be a reference never reads the session list.
pub fn has_candidate(text: &str) -> bool {
    text.contains('@')
        || text.contains("frogg")
        || text.contains("s_")
        || text.contains("S_")
        || text
            .split(|c: char| !c.is_ascii_hexdigit())
            .any(|w| w.len() >= 7)
}

/// Every reference in `text` that resolves, in order.
pub fn find_refs(text: &str, known: &[Known]) -> Vec<Ref> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut prev: Option<char> = None;
    while i < text.len() {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let at_boundary = prev.is_none_or(|p| !is_word(p) && !matches!(p, '/' | '.' | '@' | ':'));
        if at_boundary {
            if let Some(len) = link_len(rest) {
                if let Some(t) = agent_link::parse(&rest[..len]) {
                    let target = match known.iter().find(|k| k.id == t.agent_id) {
                        // Same agent id on the active host: open it directly.
                        Some(k) => Target::Local(k.clone()),
                        None => Target::Link(t),
                    };
                    out.push(Ref {
                        start: i,
                        end: i + len,
                        target,
                    });
                }
                i += len;
                prev = text[..i].chars().last();
                continue;
            }
            let (mention, from) = if c == '@' { (true, i + 1) } else { (false, i) };
            let word_len = text[from..]
                .find(|ch: char| !is_word(ch))
                .unwrap_or(text.len() - from);
            if word_len > 0 {
                let word = &text[from..from + word_len];
                if let Some(k) = resolve(word, known, mention) {
                    out.push(Ref {
                        start: i,
                        end: from + word_len,
                        target: Target::Local(k.clone()),
                    });
                }
                i = from + word_len;
                prev = text[..i].chars().last();
                continue;
            }
        }
        i += c.len_utf8();
        prev = Some(c);
    }
    out
}

fn link_len(rest: &str) -> Option<usize> {
    LINK_PREFIXES.iter().find(|p| rest.starts_with(*p))?;
    let end = rest
        .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`'))
        .unwrap_or(rest.len());
    let trimmed = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
    Some(trimmed.len())
}

/// Text split around its references.
#[derive(Debug, Clone, PartialEq)]
pub enum Seg {
    Text(String),
    Ref { raw: String, target: Target },
}

pub fn segments(text: &str, known: &[Known]) -> Vec<Seg> {
    let mut out = Vec::new();
    let mut at = 0;
    for r in find_refs(text, known) {
        if r.start > at {
            out.push(Seg::Text(text[at..r.start].to_owned()));
        }
        out.push(Seg::Ref {
            raw: text[r.start..r.end].to_owned(),
            target: r.target,
        });
        at = r.end;
    }
    if at < text.len() {
        out.push(Seg::Text(text[at..].to_owned()));
    }
    out
}

/// The `@query` being typed at `caret` (a byte offset): where its `@` is and the query.
pub fn active_mention(text: &str, caret: usize) -> Option<(usize, String)> {
    let caret = caret.min(text.len());
    if !text.is_char_boundary(caret) {
        return None;
    }
    let before = &text[..caret];
    let at = before.rfind('@')?;
    let q = &before[at + 1..];
    if !q.chars().all(is_word) {
        return None;
    }
    let ok_before = before[..at]
        .chars()
        .last()
        .is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\''));
    ok_before.then(|| (at, q.to_owned()))
}

/// Sessions matching an `@query`: titles containing it (word starts first), then id and
/// session-id prefixes. Keeps the list's order otherwise; at most `limit`.
pub fn match_agents(known: &[Known], q: &str, limit: usize) -> Vec<Known> {
    let q = q.to_lowercase();
    let mut scored: Vec<(u8, usize, &Known)> = known
        .iter()
        .enumerate()
        .filter_map(|(i, k)| {
            if q.is_empty() {
                return Some((0, i, k));
            }
            let title = k.title.to_lowercase();
            let score = if title.starts_with(&q) {
                0
            } else if title
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(&q))
            {
                1
            } else if k.id.to_lowercase().starts_with(&q)
                || session_id(&k.id).to_lowercase().starts_with(&q)
            {
                2
            } else if title.contains(&q) {
                3
            } else {
                return None;
            };
            Some((score, i, k))
        })
        .collect();
    scored.sort_by_key(|(s, i, _)| (*s, *i));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, k)| k.clone())
        .collect()
}

/// The token a picked mention writes: an 8-character id prefix (unique among `known`, longer
/// when it is not) — what the chip and the receiving agent both resolve.
pub fn mention_token(k: &Known, known: &[Known]) -> String {
    let id = k.id.to_ascii_lowercase();
    let mut n = 8.min(id.len());
    while n < id.len() {
        let p = &id[..n];
        let clash = known
            .iter()
            .any(|o| o.id != k.id && o.id.to_ascii_lowercase().starts_with(p));
        if !clash {
            break;
        }
        n += 1;
    }
    id[..n].to_owned()
}

/// Replaces the `@query` at `at..caret` with the picked mention and a space; returns the new
/// text and caret.
pub fn apply_mention(text: &str, at: usize, caret: usize, token: &str) -> (String, usize) {
    let caret = caret.min(text.len());
    let after = &text[caret..];
    let ins = format!("@{token}");
    let space = if after.starts_with(' ') { "" } else { " " };
    let out = format!("{}{ins}{space}{after}", &text[..at]);
    (out, at + ins.len() + 1)
}

/// UTF-16 offset (the DOM's selection unit) to a byte offset in `s`.
pub fn byte_of_utf16(s: &str, u: usize) -> usize {
    let mut n = 0;
    for (b, c) in s.char_indices() {
        if n >= u {
            return b;
        }
        n += c.len_utf16();
    }
    s.len()
}

pub fn utf16_of_byte(s: &str, b: usize) -> usize {
    s[..b.min(s.len())].encode_utf16().count()
}

/// The active host's sessions as [`Known`], newest first (reactive).
pub fn known_sessions() -> Vec<Known> {
    crate::state::get()
        .sessions()
        .into_iter()
        .filter(|s| s.agent.archived_at.is_none())
        .map(|s| Known {
            title: s.agent.title_or_untitled(),
            id: s.agent.id,
        })
        .collect()
}

pub fn known_sessions_untracked() -> Vec<Known> {
    leptos::prelude::untrack(known_sessions)
}

/// Opens a reference's session.
pub fn open(target: &Target) {
    let app = crate::state::get();
    match target {
        Target::Local(k) => app.ui.open_chat(k.id.clone()),
        Target::Link(t) => agent_link::open(app, t.clone()),
    }
}

/// A clickable agent chip.
#[component]
pub fn AgentChip(raw: String, target: Target) -> impl IntoView {
    let label = match &target {
        Target::Local(k) => k.title.clone(),
        Target::Link(t) => t.agent_id.chars().take(8).collect(),
    };
    let title = format!("Open {label} ({raw})");
    view! {
        <button
            class="agent-chip"
            title=title.clone()
            aria-label=title
            on:click=move |ev| {
                ev.stop_propagation();
                ev.prevent_default();
                open(&target);
            }
        >
            <Icon ico=Ico::Bot size=11.0 class="agent-chip-ico" />
            <span class="agent-chip-name">{label}</span>
        </button>
    }
}

/// Plain text with its agent references as chips. Text with no candidate never reads the
/// session list.
#[component]
pub fn AgentText(#[prop(into)] text: String) -> impl IntoView {
    if !has_candidate(&text) {
        return text.into_any();
    }
    let segs = Memo::new(move |_| known_sessions_with(|k| segments(&text, k)));
    (move || {
        segs.get()
            .into_iter()
            .map(|s| match s {
                Seg::Text(t) => t.into_any(),
                Seg::Ref { raw, target } => {
                    view! { <AgentChip raw=raw target=target /> }.into_any()
                }
            })
            .collect_view()
    })
    .into_any()
}

fn known_sessions_with<T>(f: impl FnOnce(&[Known]) -> T) -> T {
    f(&known_sessions())
}

/// For `Markdown`'s text hook.
pub fn markdown_text() -> Callback<String, AnyView> {
    Callback::new(|t: String| view! { <AgentText text=t /> }.into_any())
}

/// The composer's highlight layer: the draft with resolved mentions marked, drawn under the
/// transparent-background textarea.
pub fn highlight_view(text: &str, known: &[Known]) -> AnyView {
    let mut parts: Vec<AnyView> = Vec::new();
    for s in segments(text, known) {
        match s {
            Seg::Text(t) => parts.push(t.into_any()),
            Seg::Ref { raw, .. } => {
                parts.push(view! { <mark class="composer-mention">{raw}</mark> }.into_any())
            }
        }
    }
    // A trailing newline needs a character after it to take up its line.
    if text.is_empty() || text.ends_with('\n') {
        parts.push(" ".into_any());
    }
    parts.into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(id: &str, title: &str) -> Known {
        Known {
            id: id.into(),
            title: title.into(),
        }
    }

    fn sample() -> Vec<Known> {
        vec![
            k("cf989ce1-1111-4222-8333-444455556666", "Google Suite"),
            k("ab12cd34-0000-4000-8000-000000000000", "Fix login bug"),
            k("ab12ff00-0000-4000-8000-000000000000", "Docs pass"),
        ]
    }

    #[test]
    fn session_ids_match_the_protocol() {
        // First five bytes of the UUID, Crockford base32.
        assert_eq!(
            session_id("cf989ce1-1111-4222-8333-444455556666"),
            "s_SYC9SR8H"
        );
        assert_eq!(
            workspace_short_id("cf989ce1-1111-4222-8333-444455556666"),
            "w_SYC9SR8H"
        );
        // Values from `@frogg/protocol/session-id` (non-UUID ids are hashed).
        assert_eq!(session_id("x"), "s_W5HC91AF");
        assert_eq!(workspace_short_id("wks_one"), "w_KYGV0AA2");
        assert_eq!(session_id("x"), session_id(" x "));
    }

    #[test]
    fn resolves_ids_and_refuses_ambiguity() {
        let ks = sample();
        assert_eq!(
            resolve("cf989ce", &ks, false).unwrap().title,
            "Google Suite"
        );
        assert_eq!(
            resolve("s_syc9sr8h", &ks, false).unwrap().title,
            "Google Suite"
        );
        assert_eq!(
            resolve("s_SYC9SR8H", &ks, false).unwrap().title,
            "Google Suite"
        );
        assert_eq!(resolve("ab12", &ks, true), None);
        assert_eq!(resolve("ab12c", &ks, true).unwrap().title, "Fix login bug");
        assert_eq!(resolve("ab12c", &ks, false), None);
        assert_eq!(
            resolve("CF989CE1-1111-4222-8333-444455556666", &ks, false)
                .unwrap()
                .title,
            "Google Suite"
        );
        assert_eq!(resolve("deadbee", &ks, false), None);
    }

    #[test]
    fn finds_mentions_ids_and_links() {
        let ks = sample();
        let t =
            "ask @cf989ce1 and ab12cd34, see frogg://h/srv/agent/zzz. Not xcf989ce1 or @nobody.";
        let r = find_refs(t, &ks);
        assert_eq!(r.len(), 3, "{r:?}");
        assert_eq!(&t[r[0].start..r[0].end], "@cf989ce1");
        assert_eq!(&t[r[1].start..r[1].end], "ab12cd34");
        assert_eq!(&t[r[2].start..r[2].end], "frogg://h/srv/agent/zzz");
        assert!(matches!(&r[2].target, Target::Link(l) if l.agent_id == "zzz"));
        let local = "frogg://h/srv/agent/cf989ce1-1111-4222-8333-444455556666";
        assert!(
            matches!(&find_refs(local, &ks)[0].target, Target::Local(k) if k.title == "Google Suite")
        );
    }

    #[test]
    fn email_and_paths_are_not_mentions() {
        let ks = sample();
        assert!(find_refs("mail me@cf989ce1 or /tmp/cf989ce1", &ks).is_empty());
    }

    #[test]
    fn segments_cover_the_text() {
        let ks = sample();
        let s = segments("hi @cf989ce1!", &ks);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0], Seg::Text("hi ".into()));
        assert!(matches!(&s[1], Seg::Ref { raw, .. } if raw == "@cf989ce1"));
        assert_eq!(s[2], Seg::Text("!".into()));
    }

    #[test]
    fn active_mention_at_caret() {
        assert_eq!(active_mention("hi @goo", 7), Some((3, "goo".into())));
        assert_eq!(active_mention("@", 1), Some((0, String::new())));
        assert_eq!(active_mention("a@b", 3), None);
        assert_eq!(active_mention("@goo bar", 8), None);
        assert_eq!(active_mention("@goo bar", 4), Some((0, "goo".into())));
    }

    #[test]
    fn matches_rank_titles_then_ids() {
        let ks = sample();
        let m = match_agents(&ks, "do", 8);
        assert_eq!(m[0].title, "Docs pass");
        let m = match_agents(&ks, "ab12", 8);
        assert_eq!(m.len(), 2);
        let m = match_agents(&ks, "bug", 8);
        assert_eq!(m[0].title, "Fix login bug");
        assert_eq!(match_agents(&ks, "", 2).len(), 2);
        assert_eq!(match_agents(&ks, "s_syc9", 8)[0].title, "Google Suite");
    }

    #[test]
    fn picking_writes_a_unique_token() {
        let ks = sample();
        assert_eq!(mention_token(&ks[0], &ks), "cf989ce1");
        let tight = vec![k("ab12cd34aa", "a"), k("ab12cd34bb", "b")];
        assert_eq!(mention_token(&tight[0], &tight), "ab12cd34a");
        assert_eq!(
            apply_mention("hey @goo", 4, 8, "cf989ce1"),
            ("hey @cf989ce1 ".into(), 14)
        );
        assert_eq!(apply_mention("@g there", 0, 2, "x"), ("@x there".into(), 3));
    }

    #[test]
    fn utf16_offsets() {
        let s = "é@a";
        assert_eq!(byte_of_utf16(s, 1), 2);
        assert_eq!(utf16_of_byte(s, 2), 1);
    }
}

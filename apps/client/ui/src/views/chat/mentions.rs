//! Agent references in text: `@s_…` mentions typed in the composer, and the Frogg `s_…`
//! session IDs, `w_…` workspace IDs and `frogg://h/<server>/agent/<id>` links that show up in a
//! conversation. Each one that resolves on the active host renders as a chip with the session's
//! title that opens it (classic `apps/ui` `session-links/`); a link to another host opens
//! through [`crate::shell::agent_link`]. Only Frogg IDs are ever shown or written; provider ids
//! and raw agent ids are not matched.

use leptos::prelude::*;

use crate::components::{Ico, Icon};
use crate::shell::agent_link;
use crate::state::sessions::SessionExt;

/// A session the text can name: its agent id (internal, never shown), the title its row shows
/// and its workspace id.
#[derive(Debug, Clone, PartialEq)]
pub struct Known {
    pub id: String,
    pub title: String,
    pub workspace: Option<String>,
    /// Set on a provider subagent of session `id`: its subagent id (named by `c_…`).
    pub sub: Option<String>,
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

/// The `c_…` id of a provider subagent (child), derived from its subagent id.
pub fn child_id(sub_id: &str) -> String {
    format!("c_{}", short_id(sub_id))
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

/// The session a written Frogg ID names: an `s_…` session ID, or a `w_…` workspace ID (its
/// newest session; `known` is newest first). Case-insensitive, Crockford look-alikes folded.
pub fn resolve<'a>(token: &str, known: &'a [Known]) -> Option<&'a Known> {
    let lower = token.trim().to_ascii_lowercase();
    let (kind, rest) = lower.split_at_checked(2)?;
    if rest.len() != 8 || !rest.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let want = normalize_session(rest);
    match kind {
        "s_" => known
            .iter()
            .find(|k| k.sub.is_none() && short_id(&k.id) == want),
        "c_" => known
            .iter()
            .find(|k| k.sub.as_deref().is_some_and(|c| short_id(c) == want)),
        "w_" => known
            .iter()
            .find(|k| k.workspace.as_deref().is_some_and(|w| short_id(w) == want)),
        _ => None,
    }
}

const LINK_PREFIXES: [&str; 3] = ["frogg://h/", "frogg-next://h/", "https://frogg.app/open/h/"];

/// Cheap check so text with nothing that could be a reference never reads the session list.
pub fn has_candidate(text: &str) -> bool {
    text.contains("frogg")
        || ["s_", "S_", "w_", "W_", "c_", "C_"]
            .iter()
            .any(|p| text.contains(p))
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
            let from = if c == '@' { i + 1 } else { i };
            let word_len = text[from..]
                .find(|ch: char| !is_word(ch))
                .unwrap_or(text.len() - from);
            if word_len > 0 {
                let word = &text[from..from + word_len];
                if let Some(k) = resolve(word, known) {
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

/// Sessions matching an `@query`: titles starting with it, then titles with a word starting with
/// it, then `s_…` prefixes, then titles containing it. Keeps the list's order otherwise; at most
/// `limit`.
pub fn match_agents(known: &[Known], q: &str, limit: usize) -> Vec<Known> {
    let q = q.to_lowercase();
    let mut scored: Vec<(u8, usize, &Known)> = known
        .iter()
        .enumerate()
        .filter(|(_, k)| k.sub.is_none())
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
            } else if session_id(&k.id).to_lowercase().starts_with(&q) {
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

/// The token a picked mention writes: the session's `s_…` ID.
pub fn mention_token(k: &Known) -> String {
    session_id(&k.id)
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

/// The active host's sessions as [`Known`], newest first, then their subagents (reactive).
pub fn known_sessions() -> Vec<Known> {
    let mut out: Vec<Known> = crate::state::get()
        .sessions()
        .into_iter()
        .filter(|s| s.agent.archived_at.is_none())
        .map(|s| Known {
            title: s.agent.title_or_untitled(),
            workspace: s.workspace_id(),
            id: s.agent.id,
            sub: None,
        })
        .collect();
    let subs: Vec<Known> = out
        .iter()
        .flat_map(|k| {
            crate::state::sessions::subwork::subagents_of(&k.id)
                .into_iter()
                .map(|it| Known {
                    id: k.id.clone(),
                    title: it.label.clone(),
                    workspace: k.workspace.clone(),
                    sub: Some(it.id),
                })
        })
        .collect();
    out.extend(subs);
    out
}

/// Marks the note [`ref_note`] appends to a sent message; the timeline hides it.
pub const REF_NOTE_TAG: &str = "<frogg-refs>";

/// Agents get the raw text, so a sent `s_…` / `w_…` ID means nothing to them. This spells out
/// what each one names (session title, agent id, folder) in a note appended to the message.
pub fn ref_note(text: &str) -> Option<String> {
    if !has_candidate(text) {
        return None;
    }
    let known = known_sessions_untracked();
    let sessions = leptos::prelude::untrack(|| crate::state::get().sessions());
    let mut lines: Vec<String> = Vec::new();
    for r in find_refs(text, &known) {
        let Target::Local(k) = r.target else { continue };
        let raw = text[r.start..r.end].trim_start_matches('@');
        let cwd = sessions
            .iter()
            .find(|s| s.agent.id == k.id)
            .map(|s| s.agent.cwd.clone())
            .unwrap_or_default();
        let what = if raw.to_ascii_lowercase().starts_with("w_") {
            "workspace whose latest session is"
        } else if k.sub.is_some() {
            "subagent of the session; subagent"
        } else {
            "session"
        };
        let line = format!(
            "- {raw}: {what} \"{}\" (agent id {}, folder {cwd})",
            k.title, k.id
        );
        if !lines.contains(&line) {
            lines.push(line);
        }
    }
    (!lines.is_empty()).then(|| {
        format!(
            "\n\n{REF_NOTE_TAG}\nFrogg IDs in this message (read that agent with the frogg CLI or its folder):\n{}\n</frogg-refs>",
            lines.join("\n")
        )
    })
}

/// The message without its [`ref_note`].
pub fn strip_ref_note(text: &str) -> &str {
    match text.rfind(REF_NOTE_TAG) {
        Some(i) => text[..i].trim_end(),
        None => text,
    }
}

pub fn known_sessions_untracked() -> Vec<Known> {
    leptos::prelude::untrack(known_sessions)
}

/// Opens a reference's session.
pub fn open(target: &Target) {
    let app = crate::state::get();
    match target {
        Target::Local(k) => match &k.sub {
            Some(sub) => {
                app.ui.set_tool(crate::state::Tool::Sessions);
                app.ui.select(Some(k.id.clone()));
                app.ui.open_sub.set(Some((k.id.clone(), sub.clone())));
            }
            None => app.ui.open_chat(k.id.clone()),
        },
        Target::Link(t) => agent_link::open(app, t.clone()),
    }
}

/// A clickable agent chip.
#[component]
pub fn AgentChip(raw: String, target: Target) -> impl IntoView {
    let label = match &target {
        Target::Local(k) => k.title.clone(),
        Target::Link(t) => session_id(&t.agent_id),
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

/// The session that sent a relayed message: by its `s_…` session ID, else (internally only,
/// never shown) by the agent id or unique id prefix the message carries.
pub fn resolve_sender(
    agent_id: Option<&str>,
    session: Option<&str>,
    known: &[Known],
) -> Option<Known> {
    if let Some(k) = session.or(agent_id).and_then(|s| resolve(s, known)) {
        return Some(k.clone());
    }
    let want = agent_id?.trim().to_ascii_lowercase();
    if want.len() < 4 {
        return None;
    }
    let mut hits = known
        .iter()
        .filter(|k| k.id.to_ascii_lowercase().starts_with(&want));
    let first = hits.next()?;
    hits.next().is_none().then(|| first.clone())
}

/// A message sender: the session's title and its `s_…` ID as a chip that opens it, or just the
/// name the message gave when the session is not on this host.
#[component]
pub fn SenderChip(
    agent_id: Option<String>,
    session: Option<String>,
    fallback: String,
) -> impl IntoView {
    let found = Memo::new(move |_| {
        resolve_sender(agent_id.as_deref(), session.as_deref(), &known_sessions())
    });
    move || match found.get() {
        Some(k) => {
            let sid = session_id(&k.id);
            let title = format!("Open {} ({sid})", k.title);
            let target = Target::Local(k.clone());
            view! {
                <button
                    class="agent-chip sender-chip"
                    title=title.clone()
                    aria-label=title
                    on:click=move |ev| {
                        ev.stop_propagation();
                        open(&target);
                    }
                >
                    <Icon ico=Ico::Bot size=11.0 class="agent-chip-ico" />
                    <span class="agent-chip-name">{k.title.clone()}</span>
                    <span class="agent-chip-sid t-mono">{sid}</span>
                </button>
            }
            .into_any()
        }
        None => view! { <span class="sender-name">{fallback.clone()}</span> }.into_any(),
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
        glue_tails(segs.get())
            .into_iter()
            .map(|(s, head, tail)| match s {
                Seg::Text(t) => t.into_any(),
                // The chip and the punctuation around it ("(chip).") wrap as one.
                Seg::Ref { raw, target } => view! {
                    <span class="agent-chip-wrap">{head}<AgentChip raw=raw target=target />{tail}</span>
                }
                .into_any(),
            })
            .collect_view()
    })
    .into_any()
}

/// A segment and, for a reference, the non-space characters right before and after it (taken
/// off the neighbouring text), so a line never breaks between a chip and its punctuation.
pub type Glued = (Seg, String, String);

pub fn glue_tails(segs: Vec<Seg>) -> Vec<Glued> {
    let mut out: Vec<Glued> = Vec::new();
    for s in segs {
        match s {
            Seg::Text(t) if matches!(out.last(), Some((Seg::Ref { .. }, _, _))) => {
                let cut = t.find(char::is_whitespace).unwrap_or(t.len());
                if let Some((_, _, tail)) = out.last_mut() {
                    tail.push_str(&t[..cut]);
                }
                if cut < t.len() {
                    out.push((Seg::Text(t[cut..].to_owned()), String::new(), String::new()));
                }
            }
            r @ Seg::Ref { .. } => {
                let mut head = String::new();
                if let Some((Seg::Text(prev), _, _)) = out.last_mut() {
                    let keep = prev.rfind(char::is_whitespace).map_or(0, |i| {
                        i + prev[i..].chars().next().map_or(1, char::len_utf8)
                    });
                    head = prev.split_off(keep);
                    if prev.is_empty() {
                        out.pop();
                    }
                }
                out.push((r, head, String::new()));
            }
            other => out.push((other, String::new(), String::new())),
        }
    }
    out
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

    const G: &str = "cf989ce1-1111-4222-8333-444455556666";

    fn k(id: &str, title: &str, ws: &str) -> Known {
        Known {
            id: id.into(),
            title: title.into(),
            workspace: Some(ws.into()),
            sub: None,
        }
    }

    #[test]
    fn child_ids_resolve_to_their_subagent() {
        let mut known = sample();
        let mut c = k(G, "explore repo", "wks_one");
        c.sub = Some("toolu_abc123".into());
        known.push(c.clone());
        let cid = child_id("toolu_abc123");
        assert!(cid.starts_with("c_") && cid.len() == 10);
        assert_eq!(resolve(&cid, &known), Some(&c));
        assert_eq!(resolve(&cid.to_lowercase(), &known), Some(&c));
        // The parent's s_ still names the parent, not its subagent.
        assert_eq!(resolve(&session_id(G), &known).unwrap().sub, None);
        assert!(match_agents(&known, "", 10).iter().all(|k| k.sub.is_none()));
        assert_eq!(find_refs(&format!("see {cid}"), &known).len(), 1);
    }

    fn sample() -> Vec<Known> {
        vec![
            k(G, "Google Suite", "wks_one"),
            k(
                "ab12cd34-0000-4000-8000-000000000000",
                "Fix login bug",
                "wks_two",
            ),
            k(
                "ab12ff00-0000-4000-8000-000000000000",
                "Docs pass",
                "wks_two",
            ),
        ]
    }

    #[test]
    fn session_ids_match_the_protocol() {
        // Values from `@frogg/protocol/session-id` (non-UUID ids are hashed).
        assert_eq!(session_id(G), "s_SYC9SR8H");
        assert_eq!(workspace_short_id(G), "w_SYC9SR8H");
        assert_eq!(
            strip_ref_note("hi w_X\n\n<frogg-refs>\n- x\n</frogg-refs>"),
            "hi w_X"
        );
        assert_eq!(strip_ref_note("plain"), "plain");
        assert_eq!(session_id("x"), "s_W5HC91AF");
        assert_eq!(workspace_short_id("wks_one"), "w_KYGV0AA2");
        assert_eq!(session_id("x"), session_id(" x "));
    }

    #[test]
    fn resolves_only_frogg_ids() {
        let ks = sample();
        assert_eq!(resolve("s_syc9sr8h", &ks).unwrap().title, "Google Suite");
        assert_eq!(resolve("S_SYC9SR8H", &ks).unwrap().title, "Google Suite");
        assert_eq!(resolve("w_KYGV0AA2", &ks).unwrap().title, "Google Suite");
        // A workspace names its newest session (the list is newest first).
        let w2 = workspace_short_id("wks_two");
        assert_eq!(resolve(&w2, &ks).unwrap().title, "Fix login bug");
        // Raw agent ids and prefixes are not Frogg IDs.
        assert_eq!(resolve("cf989ce1", &ks), None);
        assert_eq!(resolve(G, &ks), None);
        assert_eq!(resolve("s_SYC9SR8", &ks), None);
    }

    #[test]
    fn finds_mentions_ids_and_links() {
        let ks = sample();
        let w2 = workspace_short_id("wks_two");
        let t = format!(
            "ask @s_SYC9SR8H and {w2}, see frogg://h/srv/agent/zzz. Not cf989ce1, xs_SYC9SR8H or @nobody."
        );
        let r = find_refs(&t, &ks);
        assert_eq!(r.len(), 3, "{r:?}");
        assert_eq!(&t[r[0].start..r[0].end], "@s_SYC9SR8H");
        assert_eq!(&t[r[1].start..r[1].end], w2);
        assert_eq!(&t[r[2].start..r[2].end], "frogg://h/srv/agent/zzz");
        assert!(matches!(&r[2].target, Target::Link(l) if l.agent_id == "zzz"));
        let local = format!("frogg://h/srv/agent/{G}");
        assert!(
            matches!(&find_refs(&local, &ks)[0].target, Target::Local(k) if k.title == "Google Suite")
        );
    }

    #[test]
    fn email_and_paths_are_not_mentions() {
        let ks = sample();
        assert!(find_refs("mail me@s_SYC9SR8H or /tmp/s_SYC9SR8H", &ks).is_empty());
    }

    #[test]
    fn segments_cover_the_text() {
        let ks = sample();
        let s = segments("hi @s_SYC9SR8H!", &ks);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0], Seg::Text("hi ".into()));
        assert!(matches!(&s[1], Seg::Ref { raw, .. } if raw == "@s_SYC9SR8H"));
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
    fn matches_titles_and_session_ids_only() {
        let ks = sample();
        assert_eq!(match_agents(&ks, "do", 8)[0].title, "Docs pass");
        assert_eq!(match_agents(&ks, "bug", 8)[0].title, "Fix login bug");
        assert_eq!(match_agents(&ks, "", 2).len(), 2);
        assert_eq!(match_agents(&ks, "s_syc9", 8)[0].title, "Google Suite");
        // Raw agent id prefixes do not match.
        assert!(match_agents(&ks, "ab12", 8).is_empty());
    }

    #[test]
    fn picking_writes_the_session_id() {
        let ks = sample();
        assert_eq!(mention_token(&ks[0]), "s_SYC9SR8H");
        assert_eq!(
            apply_mention("hey @goo", 4, 8, "s_SYC9SR8H"),
            ("hey @s_SYC9SR8H ".into(), 16)
        );
        assert_eq!(apply_mention("@g there", 0, 2, "x"), ("@x there".into(), 3));
    }

    #[test]
    fn senders_resolve_by_session_then_internal_id() {
        let ks = sample();
        let by_sid = resolve_sender(None, Some("s_SYC9SR8H"), &ks).unwrap();
        assert_eq!(by_sid.title, "Google Suite");
        assert_eq!(
            resolve_sender(Some("cf989ce"), None, &ks).unwrap().title,
            "Google Suite"
        );
        assert_eq!(resolve_sender(Some("ab12"), None, &ks), None);
        assert_eq!(resolve_sender(Some("zz99"), None, &ks), None);
    }

    #[test]
    fn punctuation_sticks_to_its_chip() {
        let ks = sample();
        let g = glue_tails(segments("see (s_SYC9SR8H). next", &ks));
        assert_eq!(g.len(), 3);
        assert_eq!(g[0].0, Seg::Text("see ".into()));
        assert_eq!((g[1].1.as_str(), g[1].2.as_str()), ("(", ")."));
        assert_eq!(g[2].0, Seg::Text(" next".into()));
        assert_eq!(glue_tails(segments("s_SYC9SR8H.", &ks)).len(), 1);
    }

    #[test]
    fn utf16_offsets() {
        let s = "é@a";
        assert_eq!(byte_of_utf16(s, 1), 2);
        assert_eq!(utf16_of_byte(s, 2), 1);
    }
}

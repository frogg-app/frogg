//! Markdown quotes in the composer and in sent messages. The text stays plain markdown
//! (`> ` lines); a quote is drawn as one block with a bar, its prefixes hidden.
//!
//! Offsets here are bytes. Prefixes are ASCII, so their lengths are UTF-16 lengths too.
use super::mentions::AgentText;
use leptos::prelude::*;

/// One line of the text: `start..end` without its newline, and the length of its hidden prefix
/// (0 for a normal line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub start: usize,
    pub end: usize,
    pub prefix: usize,
}

impl Row {
    pub fn quote(&self) -> bool {
        self.prefix > 0
    }
    pub fn body<'a>(&self, text: &'a str) -> &'a str {
        &text[self.start + self.prefix..self.end]
    }
}

/// The text's lines. Only `> ` starts a quote; a bare `>` is a quote's blank line when quote
/// lines sit on both sides of it.
pub fn rows(text: &str) -> Vec<Row> {
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.split('\n') {
        out.push(Row {
            start,
            end: start + line.len(),
            prefix: if line.starts_with("> ") { 2 } else { 0 },
        });
        start += line.len() + 1;
    }
    let mut last_quote = None;
    for i in 0..out.len() {
        if out[i].quote() {
            if let Some(from) = last_quote {
                for r in &mut out[from + 1..i] {
                    r.prefix = 1;
                }
            }
            last_quote = Some(i);
        } else if &text[out[i].start..out[i].end] != ">" {
            last_quote = None;
        }
    }
    out
}

pub fn has_quote(text: &str) -> bool {
    text.starts_with("> ") || text.contains("\n> ")
}

pub fn row_at(rows: &[Row], at: usize) -> usize {
    rows.iter()
        .position(|r| at <= r.end)
        .unwrap_or(rows.len().saturating_sub(1))
}

/// A blank line that only separates a quote from its neighbour, drawn as a small gap. Never the
/// last line, where the reply is typed.
pub fn is_gap(rows: &[Row], i: usize) -> bool {
    let r = rows[i];
    !r.quote()
        && r.start == r.end
        && i + 1 < rows.len()
        && (rows[i + 1].quote() || (i > 0 && rows[i - 1].quote()))
}

/// The new text and where the caret goes.
pub type Edit = (String, usize);

/// Replaces `start..end`, caret after the insertion.
pub fn splice(text: &str, (start, end): (usize, usize), insert: &str) -> Edit {
    (
        format!("{}{insert}{}", &text[..start], &text[end..]),
        start + insert.len(),
    )
}

/// Shift/Ctrl/⌘+Enter in a quote: another line of the same quote.
pub fn continue_quote(text: &str, sel: (usize, usize)) -> Option<Edit> {
    let rs = rows(text);
    let r = rs[row_at(&rs, sel.0)];
    r.quote().then(|| {
        let from = sel.0.max(r.start + r.prefix);
        splice(text, (from, sel.1.max(from)), "\n> ")
    })
}

/// Enter in a quote: a normal line below the whole block, after a blank line. An empty quote
/// line under the caret goes first, as in most editors.
pub fn exit_quote(text: &str, at: usize) -> Option<Edit> {
    let mut src = text.to_owned();
    let mut rs = rows(&src);
    let mut i = row_at(&rs, at);
    if !rs[i].quote() {
        return None;
    }
    if rs[i].body(&src).trim().is_empty() {
        if i == 0 || !rs[i - 1].quote() {
            // The block's first line: a normal line takes its place.
            return Some(splice(&src, (rs[i].start, rs[i].end), ""));
        }
        src.replace_range(rs[i].start - 1..rs[i].end, "");
        i -= 1;
        rs = rows(&src);
    }
    while rs.get(i + 1).is_some_and(Row::quote) {
        i += 1;
    }
    let end = rs[i].end;
    let rest = src[end..].trim_start_matches('\n');
    let tail = if rest.is_empty() {
        "\n\n".to_owned()
    } else {
        format!("\n\n\n\n{rest}")
    };
    Some((format!("{}{tail}", &src[..end]), end + 2))
}

/// Backspace at the start of a quote line's text: the line stops being a quote.
pub fn remove_prefix(text: &str, at: usize) -> Option<Edit> {
    let rs = rows(text);
    let r = rs[row_at(&rs, at)];
    (r.quote() && at > r.start && at <= r.start + r.prefix)
        .then(|| splice(text, (r.start, r.start + r.prefix), ""))
}

/// Pasted text: every line of it stays in the quote it lands in.
pub fn paste(text: &str, sel: (usize, usize), insert: &str) -> Edit {
    let insert = insert.replace("\r\n", "\n").replace('\r', "\n");
    let rs = rows(text);
    if rs[row_at(&rs, sel.0)].quote() {
        splice(
            text,
            sel,
            &insert.trim_end_matches('\n').replace('\n', "\n> "),
        )
    } else {
        splice(text, sel, &insert)
    }
}

/// A message as alternating quote and plain parts, without the blank lines between them.
pub fn segments(text: &str) -> Vec<(bool, String)> {
    let text = text.replace("\r\n", "\n");
    let mut out: Vec<(bool, String)> = Vec::new();
    for r in rows(&text) {
        let body = r.body(&text);
        match out.last_mut() {
            Some((q, s)) if *q == r.quote() => {
                s.push('\n');
                s.push_str(body);
            }
            _ => out.push((r.quote(), body.to_owned())),
        }
    }
    out.into_iter()
        .filter(|(_, s)| !s.trim().is_empty())
        .map(|(q, s)| {
            // Whole blank lines only: the first line keeps its indent.
            let lead = s.len() - s.trim_start().len();
            let from = s[..lead].rfind('\n').map_or(0, |i| i + 1);
            (q, s[from..].trim_end().to_owned())
        })
        .collect()
}

/// The composer's text laid out as the quote editor lays it out (same classes, so the same
/// wrapping); `line` draws a line's text.
pub fn layout(text: &str, line: impl Fn(&str) -> AnyView) -> AnyView {
    let rs = rows(text);
    let mut out: Vec<AnyView> = Vec::new();
    let mut block: Vec<AnyView> = Vec::new();
    for (i, r) in rs.iter().enumerate() {
        let v =
            view! { <div class="cq-line" class:cq-gap=is_gap(&rs, i)>{line(r.body(text))}</div> }
                .into_any();
        if r.quote() {
            block.push(v);
            if !rs.get(i + 1).is_some_and(Row::quote) {
                let b = std::mem::take(&mut block);
                out.push(view! { <div class="cq-block">{b}</div> }.into_any());
            }
        } else {
            out.push(v);
        }
    }
    out.into_any()
}

/// A person's message: plain text with agent chips, its quotes as blocks.
#[component]
pub fn UserText(#[prop(into)] text: String) -> impl IntoView {
    if !has_quote(&text) {
        return view! { <AgentText text=text /> }.into_any();
    }
    segments(&text)
        .into_iter()
        .map(|(q, t)| {
            view! { <span class="tl-seg" class:tl-quote=q><AgentText text=t /></span> }
        })
        .collect_view()
        .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(t: &str, at: usize) -> Option<Edit> {
        Some((t.to_owned(), at))
    }

    #[test]
    fn only_a_spaced_marker_at_line_start_quotes() {
        let q = |t: &str| rows(t).iter().map(|r| r.prefix).collect::<Vec<_>>();
        assert_eq!(q("> a"), [2]);
        assert_eq!(q(">a\n>\na > b\n > c"), [0, 0, 0, 0]);
        assert_eq!(q("> a\n>\n>\n> b"), [2, 1, 1, 2]);
        assert_eq!(q("> a\n>"), [2, 0]);
        assert_eq!(q("> a\nx\n>\n> b"), [2, 0, 0, 2]);
        assert!(has_quote("hi\n> ") && !has_quote("a > b\n>c"));
    }

    #[test]
    fn enter_leaves_the_quote() {
        assert_eq!(exit_quote("> a\n> b", 2), e("> a\n> b\n\n", 9));
        assert_eq!(exit_quote("> a\n\nreply", 3), e("> a\n\n\n\nreply", 5));
        assert_eq!(exit_quote("> a\n> ", 6), e("> a\n\n", 5));
        assert_eq!(exit_quote("> ", 2), e("", 0));
        assert_eq!(exit_quote("hi\n> ", 5), e("hi\n", 3));
        assert_eq!(exit_quote("> a\n\nreply", 7), None);
    }

    #[test]
    fn modified_enter_adds_a_quote_line() {
        assert_eq!(continue_quote("> ab", (3, 4)), e("> a\n> ", 6));
        assert_eq!(continue_quote("> é", (4, 4)), e("> é\n> ", 7));
        assert_eq!(continue_quote("ab", (1, 1)), None);
    }

    #[test]
    fn backspace_at_the_start_unquotes() {
        assert_eq!(remove_prefix("x\n> ", 4), e("x\n", 2));
        assert_eq!(remove_prefix("> hi", 2), e("hi", 0));
        assert_eq!(remove_prefix("> hi", 3), None);
        assert_eq!(remove_prefix("> hi", 0), None);
        assert_eq!(remove_prefix("hi", 1), None);
    }

    #[test]
    fn pasted_lines_stay_in_the_quote() {
        assert_eq!(Some(paste("> a", (3, 3), "b\r\nc\n")), e("> ab\n> c", 8));
        assert_eq!(Some(paste("> a\n\n", (5, 5), "b\nc")), e("> a\n\nb\nc", 8));
    }

    #[test]
    fn messages_split_into_quotes_and_replies() {
        let s = |t: &str| segments(t);
        assert_eq!(
            s("> The change\n> spans two\n\nOk.\n\n> testing\n\nWhy?"),
            [
                (true, "The change\nspans two".to_owned()),
                (false, "Ok.".to_owned()),
                (true, "testing".to_owned()),
                (false, "Why?".to_owned()),
            ]
        );
        assert_eq!(s("> a\n>\n> b"), [(true, "a\n\nb".to_owned())]);
        assert_eq!(
            s("> a\r\n\r\n  b"),
            [(true, "a".to_owned()), (false, "  b".to_owned())]
        );
        assert_eq!(s("a > b"), [(false, "a > b".to_owned())]);
    }

    #[test]
    fn separator_lines_are_gaps_but_the_last_line_is_not() {
        let g = |t: &str| {
            let r = rows(t);
            (0..r.len()).map(|i| is_gap(&r, i)).collect::<Vec<_>>()
        };
        assert_eq!(g("> a\n\n"), [false, true, false]);
        assert_eq!(g("a\n\nb\n\n> c"), [false, false, false, true, false]);
    }
}

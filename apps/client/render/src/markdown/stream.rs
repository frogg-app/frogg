//! What to render of a reply that is still arriving: a prefix that never shows markdown before it
//! is markdown. Half-written markers, links, code spans, fences and tables wait until they are
//! whole; open emphasis is closed, so its text is styled from its first word.

use std::ops::Range;

/// A code span or link longer than this is shown as it is rather than held back.
const HOLD: usize = 240;
/// A word or code line longer than this is not waited for.
const LONG: usize = 200;

/// The markdown to render for the first `at` bytes of `full`, and how much of `full` that covers.
///
/// - `done`: no more text is coming, so reaching the end gives `full` untouched.
/// - `words`: only whole words (else any character may be the last).
/// - `floor`: what an earlier call covered; the result does not go back to a word before it.
pub fn stream_prefix(
    full: &str,
    at: usize,
    done: bool,
    words: bool,
    floor: usize,
) -> (String, usize) {
    if at >= full.len() && done {
        return (full.to_owned(), full.len());
    }
    let at = char_floor(full, at.min(full.len()));
    let (fence, after_fence) = open_fence(&full[..at]);
    if let Some(open) = fence {
        let end = line_cut(full, at, open.end);
        // The box waits for its first line.
        let end = if end > open.end { end } else { open.start };
        return (full[..end].trim_end_matches('\n').to_owned(), end);
    }
    let mut cut = if words { word_cut(full, at) } else { at };
    if cut < floor && floor <= at {
        cut = char_floor(full, floor);
    }
    // Never between the characters of one marker: half of `**` is another marker.
    if let Some(c) = full[cut..].chars().next().filter(|c| "*_~`#".contains(*c)) {
        cut = full[..cut].trim_end_matches(c).len();
    }
    let mut end = full[..cut].trim_end().len();
    if let Some(start) = held_table(full, end, cut) {
        end = start;
    }
    let start = inline_start(&full[..end], after_fence.min(end));
    let (len, close) = heal_inline(&full[start..end], full[end..].chars().next());
    end = start + len;
    let mut out = full[..end].to_owned();
    if close.is_empty() {
        let line = line_start(&out, out.len());
        // A table's rows were settled above.
        if !unquoted(&out[line..]).starts_with('|') && only_markers(&out[line..]) {
            out.truncate(line);
        }
    }
    out.truncate(out.trim_end().len());
    out.push_str(&close);
    (out, cut)
}

fn char_floor(s: &str, mut at: usize) -> usize {
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

fn line_start(s: &str, at: usize) -> usize {
    s[..at].rfind('\n').map_or(0, |i| i + 1)
}

/// The end of the last whole code line at or before `at`.
fn line_cut(full: &str, at: usize, from: usize) -> usize {
    if full[at..].starts_with('\n') {
        return at;
    }
    let line = line_start(full, at).max(from);
    if at - line > LONG {
        at
    } else {
        line
    }
}

/// The end of the last whole word at or before `at`. Scripts written without spaces break
/// anywhere.
fn word_cut(full: &str, at: usize) -> usize {
    if full[at..].starts_with(char::is_whitespace) {
        return at;
    }
    let head = &full[..at];
    let cut = head
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace() || *c >= '\u{2e80}')
        .map_or(0, |(i, c)| i + c.len_utf8());
    if at - cut > LONG {
        at
    } else {
        cut
    }
}

/// A line without its quote marks and indentation.
fn unquoted(line: &str) -> &str {
    line.trim_start_matches([' ', '\t', '>'])
}

/// The rest of a line after a list marker, if it starts with one.
fn after_bullet(line: &str) -> Option<&str> {
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let rest = match digits {
        0 => line.strip_prefix(['-', '*', '+'])?,
        1..=9 => line[digits..].strip_prefix(['.', ')'])?,
        _ => return None,
    };
    (rest.is_empty() || rest.starts_with([' ', '\t'])).then(|| rest.trim_start())
}

/// The opening line (with its newline) of the code fence `head` ends inside, and where the last
/// closed fence ended.
fn open_fence(head: &str) -> (Option<Range<usize>>, usize) {
    let mut open: Option<(Range<usize>, char, usize)> = None;
    let mut closed = 0;
    let mut at = 0;
    for line in head.split_inclusive('\n') {
        let range = at..at + line.len();
        at = range.end;
        let mut body = unquoted(line.trim_end());
        if open.is_none() {
            while let Some(rest) = after_bullet(body) {
                body = rest;
            }
        }
        let Some(c) = body.chars().next().filter(|c| matches!(c, '`' | '~')) else {
            continue;
        };
        let info = body.trim_start_matches(c);
        let n = body.len() - info.len();
        match &open {
            Some((_, oc, on)) => {
                if c == *oc && n >= *on && info.is_empty() && line.ends_with('\n') {
                    open = None;
                    closed = range.end;
                }
            }
            None if n >= 3 && !(c == '`' && info.contains('`')) => open = Some((range, c, n)),
            None => {}
        }
    }
    (open.map(|o| o.0), closed)
}

/// Where to stop when `full[..end]` ends in a table: before the whole table until its second line
/// says it is one, then after the last whole row.
fn held_table(full: &str, end: usize, cut: usize) -> Option<usize> {
    let head = &full[..end];
    let last = line_start(head, end);
    let is_row = |l: &str| unquoted(l).starts_with('|');
    if !is_row(&head[last..]) {
        return None;
    }
    let (mut first, mut rows) = (last, 1);
    while first > 0 {
        let prev = line_start(head, first - 1);
        if !is_row(&head[prev..first]) {
            break;
        }
        first = prev;
        rows += 1;
    }
    let whole = full[end..cut].contains('\n')
        || full[end..]
            .trim_start_matches([' ', '\t'])
            .starts_with('\n');
    let mut lines = head[first..].lines();
    let rule = lines.nth(1).map(|l| {
        l.contains('-')
            && l.chars()
                .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t' | '>'))
    });
    match (rows, whole, rule) {
        (1, _, _) | (2, false, _) => Some(first),
        (_, _, Some(false)) => None,
        (_, true, _) => None,
        _ => Some(last),
    }
}

/// Where the inline text `head` ends in begins: its paragraph, list item, heading or table row.
fn inline_start(head: &str, from: usize) -> usize {
    let mut start = line_start(head, head.len());
    loop {
        let line = unquoted(&head[start..]);
        let first = line.lines().next().unwrap_or("");
        if start <= from
            || after_bullet(first).is_some()
            || first.starts_with('#')
            || first.starts_with('|')
        {
            break;
        }
        let prev = line_start(head, start - 1);
        if unquoted(&head[prev..start]).trim().is_empty() {
            break;
        }
        start = prev;
    }
    start.max(from)
}

/// Whether a line is nothing but markers so far (`-`, `2.`, `##`, `- [ ]`, `---`, half a fence):
/// what it is depends on what follows.
fn only_markers(line: &str) -> bool {
    let mut line = unquoted(line.trim_end());
    while let Some(rest) = after_bullet(line) {
        line = rest;
    }
    if line.starts_with("```") || line.starts_with("~~~") {
        return true;
    }
    matches!(line, "[" | "[ ]" | "[x]" | "[X]" | "[x")
        || line.chars().all(|c| "-*+_=#|:~`".contains(c))
        || line.chars().all(|c| c.is_ascii_digit())
}

/// How much of `text` to show and what closes the emphasis open at its end. `next` is what
/// follows it, if that has arrived.
fn heal_inline(text: &str, next: Option<char>) -> (usize, String) {
    struct Open {
        c: char,
        n: usize,
        at: usize,
        end: usize,
    }
    let mut stack: Vec<Open> = Vec::new();
    let mut end = text.len();
    let mut tail = String::new();
    // A `* ` bullet is not emphasis.
    let line = unquoted(text);
    let mut i = after_bullet(line).map_or(0, |rest| text.len() - rest.len());
    while i < end {
        let rest = &text[i..];
        let c = rest.chars().next().unwrap_or(' ');
        let run = rest.len() - rest.trim_start_matches(c).len();
        match c {
            '\\' => i += 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            '`' => match code_end(text, i + run, run) {
                Some(e) => i = e,
                None => {
                    if rest.len() <= HOLD {
                        end = i;
                    } else {
                        tail = "`".repeat(run);
                    }
                    break;
                }
            },
            '[' => {
                let label = closing(rest, '[', ']');
                let whole = label.map(|e| {
                    if e < rest.len() {
                        match rest[e..].starts_with('(') {
                            true => closing(&rest[e..], '(', ')').map(|u| e + u),
                            false => Some(1),
                        }
                    } else {
                        next.is_some_and(|n| n != '(').then_some(1)
                    }
                });
                match whole.flatten() {
                    Some(n) => i += n,
                    None if rest.len() > HOLD * if label.is_some() { 8 } else { 1 } => i += 1,
                    None => {
                        end = i - usize::from(text[..i].ends_with('!'));
                        break;
                    }
                }
            }
            '*' | '_' | '~' => {
                let from = i;
                i += run;
                let before = text[..from].chars().next_back();
                let after = text[i..].chars().next();
                if c == '~' && run != 2 {
                    if after.is_none() && next.is_none() {
                        end = from;
                        break;
                    }
                    continue;
                }
                let word = |c: Option<char>| c.is_some_and(char::is_alphanumeric);
                let solid = |c: Option<char>| c.is_some_and(|c| !c.is_whitespace());
                let mut left = run;
                if solid(before) && !(c == '_' && word(after)) {
                    while left > 0 {
                        let Some(k) = stack.iter().rposition(|o| o.c == c) else {
                            break;
                        };
                        if stack[k].n > left {
                            stack[k].n -= left;
                            left = 0;
                            stack.truncate(k + 1);
                        } else {
                            left -= stack[k].n;
                            stack.truncate(k);
                        }
                    }
                }
                if left == 0 {
                    continue;
                }
                // `*.rs` and `*/` are globs and comments far more often than emphasis.
                let glob = left == 1 && matches!(after, Some('.' | '/'));
                if after.is_none() {
                    if !solid(next) && next.is_some() {
                        continue;
                    }
                    end = from;
                    break;
                }
                if solid(after) && !(word(before) && (c == '_' || !word(after))) && !glob {
                    stack.push(Open {
                        c,
                        n: left,
                        at: from,
                        end: i,
                    });
                }
            }
            _ => i += c.len_utf8(),
        }
    }
    // An opener with nothing after it yet would show as itself.
    let mut len = text[..end].trim_end().len();
    if tail.is_empty() {
        while stack.last().is_some_and(|o| o.end >= len) {
            let at = stack.pop().map_or(0, |o| o.at);
            len = text[..at].trim_end().len();
        }
    }
    for o in stack.iter().rev() {
        tail.extend(std::iter::repeat_n(o.c, o.n));
    }
    (len, tail)
}

/// The end of the code span whose opening run of `n` backticks ends at `from`.
fn code_end(text: &str, from: usize, n: usize) -> Option<usize> {
    let mut i = from;
    while let Some(k) = text[i..].find('`') {
        let at = i + k;
        let run = text[at..].len() - text[at..].trim_start_matches('`').len();
        if run == n {
            return Some(at + run);
        }
        i = at + run;
    }
    None
}

/// The length of the bracketed part `s` starts with, its closing bracket included.
fn closing(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0;
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(i + c.len_utf8());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::{parse, plain_text, Inline, Node};
    use super::*;

    /// What shows once `s` has arrived and more may follow.
    fn live(s: &str) -> String {
        stream_prefix(s, s.len(), false, true, 0).0
    }

    #[test]
    fn emphasis_is_styled_from_its_first_word() {
        assert_eq!(live("a **bold wor"), "a **bold**");
        assert_eq!(live("a **bo"), "a");
        assert_eq!(live("a **"), "a");
        assert_eq!(live("a **b *c d "), "a **b *c d***");
        assert_eq!(live("a **b** c "), "a **b** c");
        assert_eq!(live("a ~~gone now "), "a ~~gone now~~");
        assert_eq!(live("snake_case and 2 * 3 is "), "snake_case and 2 * 3 is");
        assert_eq!(live("all *.rs files "), "all *.rs files");
        assert_eq!(live("about ~5 of "), "about ~5 of");
        assert_eq!(live("* one\n* **two three "), "* one\n* **two three**");
    }

    #[test]
    fn spans_and_links_wait_until_whole() {
        assert_eq!(live("run `npm te"), "run");
        assert_eq!(live("run `npm test` now "), "run `npm test` now");
        assert_eq!(live("see [the docs](https://x"), "see");
        assert_eq!(live("see **[the docs "), "see");
        assert_eq!(
            live("see [the docs](https://x.y) for "),
            "see [the docs](https://x.y) for"
        );
        assert_eq!(live("an ![image](a"), "an");
        assert_eq!(live("item [1] is "), "item [1] is");
    }

    #[test]
    fn markers_wait_for_their_text() {
        for s in [
            "a\n\n- ",
            "a\n\n1.",
            "a\n\n12",
            "a\n\n## ",
            "a\n-",
            "a\n\n> ",
            "a\n\n- [ ] ",
            "a\n\n- `x",
            "a\n\n- **",
            "a\n\n``",
            "a\n\n```ru",
        ] {
            assert_eq!(live(s), "a", "{s:?}");
        }
        assert_eq!(live("a\n\n- b c"), "a\n\n- b");
    }

    #[test]
    fn code_comes_by_the_line() {
        assert_eq!(live("a\n\n```rust\nlet x"), "a");
        assert_eq!(live("a\n\n```rust\nlet x;\nlet"), "a\n\n```rust\nlet x;");
        assert_eq!(live("```\n**x\n```\nb *c d "), "```\n**x\n```\nb *c d*");
    }

    #[test]
    fn tables_come_by_the_row() {
        assert_eq!(live("a\n\n| b | c |\n|--"), "a");
        assert_eq!(live("| b | c |\n|---|---|\n"), "| b | c |\n|---|---|");
        assert_eq!(
            live("| b | c |\n|---|---|\n| d | e"),
            "| b | c |\n|---|---|"
        );
        assert_eq!(
            live("| b | c |\n|---|---|\n| d | e |\n"),
            "| b | c |\n|---|---|\n| d | e |"
        );
    }

    #[test]
    fn the_end_is_untouched() {
        let s = "odd **end `x";
        assert_eq!(stream_prefix(s, 99, true, true, 0), (s.to_owned(), s.len()));
        // A word already shown stays when more follows.
        assert_eq!(stream_prefix("one tw", 6, false, true, 6).0, "one tw");
        // No panics on any cut of any script.
        let s = "日本語 é **ü `ñ` [ß](x) ~~ø~~** \\* 😀\n\n- _a_";
        for at in 0..=s.len() {
            stream_prefix(s, at, false, at % 2 == 0, at / 2);
        }
    }

    fn text(nodes: &[Node], out: &mut String) {
        let mut inl = |i: &[Inline]| out.push_str(&plain_text(i));
        match nodes {
            [] => {}
            [n, rest @ ..] => {
                match n {
                    Node::Para(i) | Node::Plain(i) | Node::Heading(_, i) => inl(i),
                    Node::Code { text, .. } => out.push_str(text),
                    Node::Quote(c) => text(c, out),
                    Node::List { items, .. } => items.iter().for_each(|i| text(&i.children, out)),
                    Node::Table { head, rows, .. } => head
                        .iter()
                        .chain(rows.iter().flatten())
                        .for_each(|c| inl(c)),
                    _ => {}
                }
                text(rest, out);
            }
        }
    }

    /// Whatever the cut, the rendered text is the start of the final rendered text.
    #[test]
    fn every_step_is_a_prefix_of_the_reply() {
        let s = "Partly. **Code** is *one* limit, see [docs](https://a.b/c_d) or `a b`.\n\n\
            ## What's *holding* us\n\n- **One colour.** The kit has 12\n  textures\n- [x] done `x`\n\n\
            1. First **step one**\n2. ***Both*** of ~~them~~\n   - nested _item_ here\n\n\
            > quoted **text** here\n\n```rust\nlet a = \"**\";\n\nfn b() {}\n```\n\n\
            | A | **B** |\n|---|:--|\n| `c` | d e |\n| f | g |\n\n---\n\nEnd with snake_case * and **x**.";
        let render = |s: &str| {
            let nodes: Vec<Node> = parse(s).into_iter().map(|b| b.node).collect();
            let mut out = String::new();
            text(&nodes, &mut out);
            out
        };
        let all = render(s);
        for words in [true, false] {
            let mut last = 0;
            for at in 0..=s.len() {
                let (shown, _) = stream_prefix(s, at, false, words, 0);
                let got = render(&shown);
                assert!(all.starts_with(got.trim_end()), "{at}: {shown:?}\n{got:?}");
                assert!(got.trim_end().len() >= last, "{at} went back: {shown:?}");
                last = got.trim_end().len();
            }
            // The same with only that much arrived.
            for at in (0..=s.len()).filter(|a| s.is_char_boundary(*a)) {
                let got = render(&stream_prefix(&s[..at], at, false, words, 0).0);
                assert!(all.starts_with(got.trim_end()), "arrived {at}: {got:?}");
            }
        }
    }
}

//! Between a program's output and the headless screen. The `vt100` parser ignores character sets,
//! repeated characters, `CSI s`/`CSI u` and mode 1047, which `@xterm/headless` honoured in Node,
//! so [`Filter`] rewrites those into what the parser knows. It also answers the questions a
//! program asks its terminal (`terminal.ts`): exactly one reply each, from here, whether several
//! clients show the terminal or none does; clients never answer. Only the screen is fed through
//! this: the stream to the clients stays as the program wrote it.

use crate::term_state::{InputModes, Parser};

const ESC: u8 = 0x1b;
/// Longest control sequence kept; the parser ignores parameters far earlier.
const MAX_SEQUENCE: usize = 4096;

/// `TERMINAL_OSC_COLOR_QUERY_RESPONSES`: foreground, background, cursor.
const COLOR_REPLIES: [(&[u8], &str); 3] = [
    (b"10", "rgb:e6e6/e6e6/e6e6"),
    (b"11", "rgb:0b0b/0b0b/0b0b"),
    (b"12", "rgb:e6e6/e6e6/e6e6"),
];

/// DEC special graphics for `` ` `` to `~`.
const LINE_DRAWING: [&str; 31] = [
    "◆", "▒", "␉", "␌", "␍", "␊", "°", "±", "␤", "␋", "┘", "┐", "┌", "└", "┼", "⎺", "⎻", "─", "⎼",
    "⎽", "├", "┤", "┴", "┬", "│", "≤", "≥", "π", "≠", "£", "·",
];

#[derive(Clone, Copy, PartialEq, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    /// `ESC` and an intermediate byte: the next one ends it.
    Designate(u8),
    Csi,
    Osc,
    /// DCS, APC, PM or SOS.
    Text,
}

/// Which of G0 to G3 hold the line-drawing set, and the one in use.
#[derive(Clone, Copy, Default)]
struct Charsets {
    line_drawing: [bool; 4],
    active: usize,
}

impl Charsets {
    fn drawing(&self) -> bool {
        self.line_drawing[self.active]
    }
}

#[derive(Default)]
pub struct Filter {
    state: State,
    /// The control sequence or OSC text read so far, without its introducer.
    sequence: Vec<u8>,
    charsets: Charsets,
    saved: Charsets,
    /// The character `CSI b` repeats, as shown; empty after anything but printing.
    last: Vec<u8>,
    /// [`Self::last`] as it was when the present sequence began.
    repeated: Vec<u8>,
    out: Vec<u8>,
}

struct Screen<'a> {
    parser: &'a mut Parser,
    modes: &'a mut InputModes,
    replies: Vec<Vec<u8>>,
}

impl Filter {
    /// Puts `chunk` on the screen; returns the replies the program expects, in order.
    pub fn feed(
        &mut self,
        parser: &mut Parser,
        modes: &mut InputModes,
        chunk: &[u8],
    ) -> Vec<Vec<u8>> {
        let mut screen = Screen {
            parser,
            modes,
            replies: Vec::new(),
        };
        let mut i = 0;
        while i < chunk.len() {
            let b = chunk[i];
            if self.state == State::Ground && b >= 0x20 && b != 0x7f {
                let end = chunk[i..]
                    .iter()
                    .position(|b| *b < 0x20 || *b == 0x7f)
                    .map_or(chunk.len(), |n| i + n);
                self.print(&chunk[i..end]);
                i = end;
                continue;
            }
            self.byte(b, &mut screen);
            i += 1;
        }
        self.flush(&mut screen);
        screen.replies
    }

    fn flush(&mut self, screen: &mut Screen) {
        if !self.out.is_empty() {
            screen.parser.process(&self.out);
            self.out.clear();
        }
    }

    fn print(&mut self, run: &[u8]) {
        let start = self.out.len();
        if self.charsets.drawing() {
            for b in run {
                match b {
                    b'`'..=b'~' => {
                        let glyph = LINE_DRAWING[usize::from(b - b'`')];
                        self.out.extend_from_slice(glyph.as_bytes());
                    }
                    b => self.out.push(*b),
                }
            }
        } else {
            self.out.extend_from_slice(run);
        }
        // A character may be cut between two chunks.
        let shown = &self.out[start..];
        match shown.iter().rposition(|b| b & 0xc0 != 0x80) {
            Some(at) => self.last = shown[at..].to_vec(),
            None if self.last.len() < 4 => self.last.extend_from_slice(shown),
            None => {}
        }
    }

    fn byte(&mut self, b: u8, screen: &mut Screen) {
        // CAN and SUB end any sequence, and ESC starts the next one.
        if matches!(b, 0x18 | 0x1a) {
            if matches!(self.state, State::Osc | State::Text) {
                self.out.push(b);
            }
            self.state = State::Ground;
            self.last.clear();
            return;
        }
        if b == ESC {
            if self.state == State::Osc {
                self.color_query(screen);
            }
            if matches!(self.state, State::Osc | State::Text) {
                // The parser is inside the string too: this ends it there.
                self.out.push(ESC);
                self.out.push(b'\\');
            }
            self.state = State::Escape;
            self.repeated = std::mem::take(&mut self.last);
            return;
        }
        self.last.clear();
        match self.state {
            State::Osc => {
                self.out.push(b);
                if b == 0x07 {
                    self.color_query(screen);
                    self.state = State::Ground;
                } else if self.sequence.len() < 16 {
                    self.sequence.push(b);
                }
            }
            State::Text => self.out.push(b),
            // Control characters act at once, also inside a sequence.
            _ if b < 0x20 => match b {
                0x0e => self.charsets.active = 1,
                0x0f => self.charsets.active = 0,
                b => self.out.push(b),
            },
            State::Ground => self.out.push(b),
            State::Escape => self.escape(b),
            State::Designate(set) => {
                if (0x20..=0x2f).contains(&b) {
                    return;
                }
                self.state = State::Ground;
                match set {
                    b'(' | b')' | b'*' | b'+' => {
                        self.charsets.line_drawing[usize::from(set - b'(')] = b == b'0';
                    }
                    set => self.out.extend_from_slice(&[ESC, set, b]),
                }
            }
            State::Csi => match b {
                0x40..=0x7e => {
                    self.state = State::Ground;
                    let sequence = std::mem::take(&mut self.sequence);
                    self.control(&sequence, b, screen);
                }
                b if b < 0x40 && self.sequence.len() < MAX_SEQUENCE => self.sequence.push(b),
                _ => {}
            },
        }
    }

    fn escape(&mut self, b: u8) {
        self.sequence.clear();
        self.state = State::Ground;
        match b {
            b'[' => self.state = State::Csi,
            b']' => {
                self.state = State::Osc;
                self.out.extend_from_slice(&[ESC, b]);
            }
            b'P' | b'X' | b'^' | b'_' => {
                self.state = State::Text;
                self.out.extend_from_slice(&[ESC, b]);
            }
            0x20..=0x2f => self.state = State::Designate(b),
            // The end of a string, already passed on.
            b'\\' => {}
            b => {
                match b {
                    b'7' => self.saved = self.charsets,
                    b'8' => self.charsets = self.saved,
                    b'c' => {
                        self.charsets = Charsets::default();
                        self.saved = Charsets::default();
                    }
                    _ => {}
                }
                self.out.extend_from_slice(&[ESC, b]);
            }
        }
    }

    /// A whole `CSI <sequence> <end>`.
    fn control(&mut self, sequence: &[u8], end: u8, screen: &mut Screen) {
        let whole = [&[ESC, b'['], sequence, &[end]].concat();
        if matches!(end, b'u' | b'h' | b'l') {
            screen.replies.extend(screen.modes.feed(&whole));
        }
        match (end, sequence) {
            (b'c', b"" | b"0") => screen.replies.push(b"\x1b[?62;4;22c".to_vec()),
            (b'n', b"5") => screen.replies.push(b"\x1b[0n".to_vec()),
            (b'n', b"6") => self.cursor_report("", screen),
            (b'n', b"?6") => self.cursor_report("?", screen),
            // Not the kitty keyboard's `CSI > u` and friends, nor a margin setting.
            (b's', b"") => self.escape(b'7'),
            (b'u', b"") => self.escape(b'8'),
            (b'b', count) => self.repeat(count, screen),
            (b'p', b"!") => {
                self.charsets = Charsets::default();
                self.out.extend_from_slice(&whole);
            }
            (b'h' | b'l', [b'?', modes @ ..]) => self.private_modes(modes, end, screen),
            _ => self.out.extend_from_slice(&whole),
        }
    }

    /// Where the cursor is now, counted from 1.
    fn cursor(&mut self, screen: &mut Screen) -> (u16, u16) {
        self.flush(screen);
        let (row, col) = screen.parser.screen().cursor_position();
        let (_, cols) = screen.parser.screen().size();
        // Past the last column a wrap is pending: still on that column.
        (row + 1, (col + 1).min(cols))
    }

    fn cursor_report(&mut self, prefix: &str, screen: &mut Screen) {
        let (row, col) = self.cursor(screen);
        let reply = format!("\x1b[{prefix}{row};{col}R");
        screen.replies.push(reply.into_bytes());
    }

    fn repeat(&mut self, count: &[u8], screen: &mut Screen) {
        let Some(count) = std::str::from_utf8(count)
            .ok()
            .filter(|c| c.bytes().all(|b| b.is_ascii_digit()))
        else {
            return;
        };
        let last = std::mem::take(&mut self.repeated);
        if std::str::from_utf8(&last).map_or(true, str::is_empty) {
            return;
        }
        // More than a screenful only scrolls the same line by.
        let (rows, cols) = screen.parser.screen().size();
        let most = usize::from(rows) * usize::from(cols);
        // Too long a number is a large one.
        let count = if count.is_empty() {
            1
        } else {
            count.parse().unwrap_or(most)
        };
        for _ in 0..count.clamp(1, most) {
            self.out.extend_from_slice(&last);
        }
    }

    /// `CSI ? ... h` or `l`, with the alternate-screen modes the parser lacks.
    fn private_modes(&mut self, modes: &[u8], end: u8, screen: &mut Screen) {
        let set = end == b'h';
        for mode in modes.split(|b| *b == b';') {
            match mode {
                b"1048" => self.escape(if set { b'7' } else { b'8' }),
                b"47" | b"1047" => {
                    // The parser keeps a cursor and old content per screen; the cursor carries
                    // over and the alternate screen starts empty.
                    let (row, col) = self.cursor(screen);
                    if screen.parser.screen().alternate_screen() == set {
                        continue;
                    }
                    let clear = if set { "\x1b[2J" } else { "" };
                    let switch = char::from(end);
                    let text = format!("\x1b[?47{switch}{clear}\x1b[{row};{col}H");
                    self.out.extend_from_slice(text.as_bytes());
                }
                mode => {
                    self.out.extend_from_slice(b"\x1b[?");
                    self.out.extend_from_slice(mode);
                    self.out.push(end);
                }
            }
        }
    }

    /// Answers an OSC 10, 11 or 12 that asks for its colour.
    fn color_query(&mut self, screen: &mut Screen) {
        let text = std::mem::take(&mut self.sequence);
        let Some(at) = text.iter().position(|b| *b == b';') else {
            return;
        };
        if text[at + 1..].trim_ascii() != b"?" {
            return;
        }
        if let Some((code, color)) = COLOR_REPLIES.iter().find(|(c, _)| *c == &text[..at]) {
            let code = String::from_utf8_lossy(code);
            let reply = format!("\x1b]{code};{color}\x1b\\");
            screen.replies.push(reply.into_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term_state::Events;

    struct Term {
        parser: Parser,
        modes: InputModes,
        filter: Filter,
    }

    impl Term {
        fn new() -> Self {
            Self {
                parser: vt100::Parser::new_with_callbacks(4, 20, 100, Events::default()),
                modes: InputModes::default(),
                filter: Filter::default(),
            }
        }
        fn feed(&mut self, bytes: &str) -> String {
            let replies = self
                .filter
                .feed(&mut self.parser, &mut self.modes, bytes.as_bytes());
            String::from_utf8(replies.concat()).unwrap()
        }
        fn text(&self) -> String {
            self.parser.screen().contents()
        }
    }

    /// Feeds `bytes` whole, and cut in two at every place; the screen and the replies agree.
    fn check(bytes: &str, text: &str, replies: &str) {
        let mut whole = Term::new();
        assert_eq!(whole.feed(bytes), replies, "{bytes:?}");
        assert_eq!(whole.text(), text, "{bytes:?}");
        for cut in 1..bytes.len() {
            let (a, b) = bytes.as_bytes().split_at(cut);
            let mut t = Term::new();
            let mut got = t.filter.feed(&mut t.parser, &mut t.modes, a);
            got.extend(t.filter.feed(&mut t.parser, &mut t.modes, b));
            assert_eq!(
                String::from_utf8(got.concat()).unwrap(),
                replies,
                "{bytes:?} at {cut}"
            );
            assert_eq!(t.text(), text, "{bytes:?} at {cut}");
        }
    }

    #[test]
    fn answers_what_programs_ask() {
        check("\x1b[c", "", "\x1b[?62;4;22c");
        check("\x1b[0c", "", "\x1b[?62;4;22c");
        check("\x1b[5n", "", "\x1b[0n");
        // The position at that point of the stream, not at the end of the chunk.
        check("ab\r\ncde\x1b[6nfgh", "ab\ncdefgh", "\x1b[2;4R");
        check("ab\x1b[?6n", "ab", "\x1b[?1;3R");
        check(
            &format!("{}\x1b[6n", "x".repeat(20)),
            &"x".repeat(20),
            "\x1b[1;20R",
        );
        check("\x1b]11;?\x07", "", "\x1b]11;rgb:0b0b/0b0b/0b0b\x1b\\");
        check(
            "\x1b]10;?\x1b\\a\x1b]12;?\x1b\\b",
            "ab",
            "\x1b]10;rgb:e6e6/e6e6/e6e6\x1b\\\x1b]12;rgb:e6e6/e6e6/e6e6\x1b\\",
        );
        // In the order asked: programs read up to the device attributes.
        check("\x1b[?u\x1b[c", "", "\x1b[?0u\x1b[?62;4;22c");
    }

    #[test]
    fn stays_silent_otherwise() {
        for bytes in [
            "\x1b[>c",
            "\x1b[1c",
            "\x1b[6;1n",
            "\x1b]11;#000000\x07",
            "\x1b]4;1;?\x07",
            "\x1b]0;\x1b\\",
            // Inside a string they are text.
            "\x1bP[c[6n\x1b\\",
            // A sequence cut off by another.
            "\x1b[6\x1b[m",
            "\x1b[6\x18",
        ] {
            check(bytes, "", "");
        }
    }

    #[test]
    fn draws_lines() {
        check("\x1b(0lqqk\x1b(B lqk", "┌──┐ lqk", "");
        check("\x1b)0a\x0ex\x0fx", "a│x", "");
        // Saved and restored with the cursor, and reset with the terminal.
        check("\x1b(0\x1b7\x1b(B\x1b8q", "─", "");
        check("\x1b(0\x1bcq", "q", "");
        // Not in a title.
        let mut t = Term::new();
        t.feed("\x1b(0\x1b]0;qqq\x07q");
        assert_eq!(
            t.parser.callbacks_mut().take_title().as_deref(),
            Some("qqq")
        );
        assert_eq!(t.text(), "─");
    }

    #[test]
    fn repeats_characters() {
        check("a\x1b[5bc", "aaaaaac", "");
        check("é\x1b[2b", "ééé", "");
        check("\x1b(0q\x1b[b", "──", "");
        // Only right after a printed character.
        check("a\x1b[m\x1b[5b\x1b[5b", "a", "");
        check("a\x1b[2b\x1b[2b", "aaa", "");
        let mut t = Term::new();
        t.feed("a\x1b[99999999999999b");
        assert!(t.text().starts_with("aaaaaaaaaaaaaaaaaaaa"));
    }

    #[test]
    fn saves_the_cursor_and_switches_screens() {
        check("ab\x1b[scd\x1b[uX", "abXd", "");
        check("ab\x1b[?1048hcd\x1b[?1048lX", "abXd", "");
        // The kitty keyboard's own `u` moves nothing.
        check("\x1b[sab\x1b[>1u\x1b[<uX", "abX", "");
        check("shell\x1b[?1047h", "", "");
        check("shell\x1b[?1047hvim\x1b[?1047l", "shell", "");
        check("ab\x1b[?1047hX\x1b[?1047l\x1b[?1047h\x1b[H-", "-", "");
        check("ab\x1b[?1047h\x1b[6n", "", "\x1b[1;3R");
        check("a\x1b[?1049hb\x1b[?1049lc", "ac", "");
    }

    #[test]
    fn passes_everything_else_on() {
        check("a\x1b[31mb\x1b[0mc\r\n\tz", "abc\n        z", "");
        check("abc\x1b[2Dx\x1b#8", "axc", "");
        check("a\x1b[1\r;2mb", "b", "");
        check("日本\x1b[1;1H\x1b[K語", "語", "");
        let mut t = Term::new();
        t.feed("\x1b[?1;2004h\x1b[?25l");
        assert!(t.parser.screen().hide_cursor() && t.parser.screen().bracketed_paste());
        assert_eq!(t.modes.preamble(), "\x1b[?1h\x1b[?2004h");
    }
}

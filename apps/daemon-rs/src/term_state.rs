//! What a native terminal reports about its screen, in the shapes the Node
//! terminal stack uses: the `TerminalState` snapshot (`terminal.ts` getState),
//! its ANSI rendering for restore frames (`terminal-snapshot.ts`), the
//! input-mode replay preamble (`terminal-input-mode.ts`) and the process title
//! a command terminal starts with (`humanizeProcessTitle`).

#[cfg(test)]
use serde_json::json;
use serde_json::Value;

/// vt100 callbacks: the last OSC 0/2 window title the program set.
#[derive(Default)]
pub struct Events {
    /// A title set since the last [`Events::take_title`].
    title: Option<String>,
    /// The parameters of the last `OSC 633;D`: a command the shell ran has finished.
    finished: Option<Vec<u8>>,
}

impl Events {
    /// What came after `D;` in the last mark since this was last asked.
    pub fn take_finished(&mut self) -> Option<Vec<u8>> {
        self.finished.take()
    }

    pub fn take_title(&mut self) -> Option<String> {
        self.title.take()
    }
}

impl vt100::Callbacks for Events {
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = Some(String::from_utf8_lossy(title).into_owned());
    }

    // vt100 splits OSC params on ';', so a title containing one arrives here.
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        if let [b"633", b"D", rest @ ..] = params {
            self.finished = Some(rest.first().map_or_else(Vec::new, |code| code.to_vec()));
        }
        if let [code, rest @ ..] = params {
            if (*code == b"0" || *code == b"2") && rest.len() > 1 {
                let joined: Vec<String> = rest
                    .iter()
                    .map(|p| String::from_utf8_lossy(p).into_owned())
                    .collect();
                self.title = Some(joined.join(";"));
            }
        }
    }
}

pub type Parser = vt100::Parser<Events>;

/// `TerminalStateSnapshotOptions`.
#[derive(Debug, Clone, Copy, Default)]
pub struct StateOptions {
    /// Keep only the newest N scrollback rows; None keeps them all.
    pub scrollback_lines: Option<usize>,
    pub include_wrap_flags: bool,
}

fn color(c: vt100::Color) -> Option<(u32, u32)> {
    // (mode, value) as xterm.js reports them: 1 = 16-colour, 2 = 256, 3 = RGB.
    match c {
        vt100::Color::Default => None,
        vt100::Color::Idx(i) if i < 16 => Some((1, u32::from(i))),
        vt100::Color::Idx(i) => Some((2, u32::from(i))),
        vt100::Color::Rgb(r, g, b) => {
            Some((3, (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)))
        }
    }
}

/// One `TerminalState` cell. Serializes exactly as the JSON object the TS
/// stack builds (same keys, same order), at a fraction of the memory of a
/// `serde_json::Value` map: a full-scrollback snapshot is ~170k cells.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Cell {
    #[serde(rename = "char")]
    pub ch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fg: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<u32>,
    #[serde(rename = "fgMode", skip_serializing_if = "Option::is_none")]
    pub fg_mode: Option<u32>,
    #[serde(rename = "bgMode", skip_serializing_if = "Option::is_none")]
    pub bg_mode: Option<u32>,
    /// None only for a cell past the row's end (`{"char":" "}`).
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub flags: Option<Flags>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub struct Flags {
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub dim: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
}

/// `TerminalState`, typed. [`state`] is this as JSON.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Snapshot {
    pub rows: u16,
    pub cols: u16,
    pub grid: Vec<Vec<Cell>>,
    pub scrollback: Vec<Vec<Cell>>,
    pub cursor: Cursor,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(rename = "gridWrapped", skip_serializing_if = "Option::is_none")]
    pub grid_wrapped: Option<Vec<bool>>,
    #[serde(rename = "scrollbackWrapped", skip_serializing_if = "Option::is_none")]
    pub scrollback_wrapped: Option<Vec<bool>>,
}

impl Snapshot {
    /// The JSON text of [`state`], written without building a `Value` tree.
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

fn blank_cell() -> Cell {
    Cell {
        ch: " ".into(),
        fg: None,
        bg: None,
        fg_mode: None,
        bg_mode: None,
        flags: None,
    }
}

fn cell_of(cell: Option<&vt100::Cell>) -> Cell {
    let Some(cell) = cell else {
        return blank_cell();
    };
    let text = cell.contents();
    let fg = color(cell.fgcolor());
    let bg = color(cell.bgcolor());
    Cell {
        ch: if text.is_empty() {
            " ".into()
        } else {
            text.into()
        },
        fg: fg.map(|(_, v)| v),
        bg: bg.map(|(_, v)| v),
        fg_mode: fg.map(|(m, _)| m),
        bg_mode: bg.map(|(m, _)| m),
        flags: Some(Flags {
            bold: cell.bold(),
            italic: cell.italic(),
            underline: cell.underline(),
            dim: cell.dim(),
            inverse: cell.inverse(),
            strikethrough: false,
        }),
    }
}

fn visible_row(screen: &vt100::Screen, row: u16, cols: u16) -> Vec<Cell> {
    (0..cols)
        .map(|col| cell_of(screen.cell(row, col)))
        .collect()
}

/// `getState`: rows, cols, visible grid, scrollback (oldest first), cursor and
/// title. Takes the parser mutably to page through the scrollback; the view
/// is back at the bottom on return.
pub fn snapshot(parser: &mut Parser, title: Option<&str>, options: StateOptions) -> Snapshot {
    let (rows, cols) = parser.screen().size();
    // How much scrollback there is: vt100 clamps the offset to it.
    parser.screen_mut().set_scrollback(usize::MAX);
    let total = parser.screen().scrollback();
    let start = options
        .scrollback_lines
        .map_or(0, |keep| total.saturating_sub(keep));
    let mut scrollback = Vec::with_capacity(total - start);
    let mut scrollback_wrapped = Vec::with_capacity(total - start);
    // Scrollback line i (0 = oldest) sits on visible row r when the view is
    // scrolled back by `offset`, where i = total - offset + r.
    let mut line = start;
    while line < total {
        let offset = total - line;
        parser.screen_mut().set_scrollback(offset);
        let screen = parser.screen();
        let shown = offset.min(usize::from(rows)).min(total - line);
        for r in 0..shown as u16 {
            scrollback.push(visible_row(screen, r, cols));
            scrollback_wrapped.push(screen.row_wrapped(r));
        }
        line += shown.max(1);
    }
    parser.screen_mut().set_scrollback(0);
    let screen = parser.screen();
    let grid: Vec<Vec<Cell>> = (0..rows).map(|r| visible_row(screen, r, cols)).collect();
    let (cursor_row, cursor_col) = screen.cursor_position();
    let wraps = options.include_wrap_flags;
    Snapshot {
        rows,
        cols,
        grid,
        scrollback,
        cursor: Cursor {
            row: cursor_row,
            col: cursor_col,
            hidden: screen.hide_cursor().then_some(true),
        },
        title: title.filter(|t| !t.is_empty()).map(str::to_string),
        grid_wrapped: wraps.then(|| (0..rows).map(|r| screen.row_wrapped(r)).collect()),
        scrollback_wrapped: wraps.then_some(scrollback_wrapped),
    }
}

/// [`snapshot`] as `TerminalState` JSON.
pub fn state(parser: &mut Parser, title: Option<&str>, options: StateOptions) -> Value {
    serde_json::to_value(snapshot(parser, title, options)).unwrap_or(Value::Null)
}

/// Scrollback then grid rows as plain text, trailing blanks trimmed
/// (`captureTerminalLines`).
pub fn plain_lines(state: &Value) -> Vec<String> {
    let rows = |k: &str| {
        state
            .get(k)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    rows("scrollback")
        .iter()
        .chain(rows("grid").iter())
        .map(|row| {
            let text: String = row
                .as_array()
                .map(|cells| {
                    cells
                        .iter()
                        .map(|c| c.get("char").and_then(Value::as_str).unwrap_or(" "))
                        .collect()
                })
                .unwrap_or_default();
            text.trim_end().to_string()
        })
        .collect()
}

// ---------------------------------------------------------------------------
// renderTerminalSnapshotToAnsi

#[derive(PartialEq, Clone, Copy, Default)]
struct Style {
    fg: Option<(u64, u64)>,
    bg: Option<(u64, u64)>,
    bold: bool,
    italic: bool,
    underline: bool,
    dim: bool,
    inverse: bool,
    strikethrough: bool,
}

fn style_of(cell: &Cell) -> Style {
    let flags = cell.flags.unwrap_or_default();
    Style {
        fg: cell
            .fg_mode
            .zip(cell.fg)
            .map(|(m, v)| (u64::from(m), u64::from(v))),
        bg: cell
            .bg_mode
            .zip(cell.bg)
            .map(|(m, v)| (u64::from(m), u64::from(v))),
        bold: flags.bold,
        italic: flags.italic,
        underline: flags.underline,
        dim: flags.dim,
        inverse: flags.inverse,
        strikethrough: flags.strikethrough,
    }
}

fn color_sgr(mode: u64, value: u64, background: bool) -> Vec<String> {
    match mode {
        1 if value >= 8 => vec![((if background { 100 } else { 90 }) + value - 8).to_string()],
        1 => vec![((if background { 40 } else { 30 }) + value).to_string()],
        2 => vec![
            (if background { "48" } else { "38" }).into(),
            "5".into(),
            value.to_string(),
        ],
        3 => vec![
            (if background { "48" } else { "38" }).into(),
            "2".into(),
            ((value >> 16) & 0xff).to_string(),
            ((value >> 8) & 0xff).to_string(),
            (value & 0xff).to_string(),
        ],
        _ => Vec::new(),
    }
}

fn style_ansi(s: &Style) -> String {
    let mut codes = vec!["0".to_string()];
    for (on, code) in [
        (s.bold, "1"),
        (s.dim, "2"),
        (s.italic, "3"),
        (s.underline, "4"),
        (s.inverse, "7"),
        (s.strikethrough, "9"),
    ] {
        if on {
            codes.push(code.into());
        }
    }
    if let Some((m, v)) = s.fg {
        codes.extend(color_sgr(m, v, false));
    }
    if let Some((m, v)) = s.bg {
        codes.extend(color_sgr(m, v, true));
    }
    format!("\x1b[{}m", codes.join(";"))
}

fn row_length(row: &[Cell]) -> usize {
    for (i, cell) in row.iter().enumerate().rev() {
        if cell.ch != " " || style_of(cell) != Style::default() {
            return i + 1;
        }
    }
    0
}

fn render_row(out: &mut String, row: &[Cell], pad_to: Option<usize>) {
    let len = pad_to.map_or(row_length(row), |p| p.max(row_length(row)));
    let mut previous = Style::default();
    let blank = blank_cell();
    for i in 0..len {
        let cell = row.get(i).unwrap_or(&blank);
        let style = style_of(cell);
        if style != previous {
            out.push_str(&style_ansi(&style));
            previous = style;
        }
        out.push_str(if cell.ch.is_empty() { " " } else { &cell.ch });
    }
    if previous != Style::default() {
        out.push_str("\x1b[0m");
    }
}

/// `renderTerminalSnapshotToAnsi`.
pub fn render_ansi(state: &Snapshot) -> String {
    let rows: Vec<&Vec<Cell>> = state.scrollback.iter().chain(&state.grid).collect();
    let wraps: Vec<bool> = match (&state.scrollback_wrapped, &state.grid_wrapped) {
        (Some(s), Some(g)) => s.iter().chain(g).copied().collect(),
        _ => Vec::new(),
    };
    let has_wrap = wraps.len() == rows.len() && state.grid_wrapped.is_some();
    let cols = usize::from(state.cols);
    let mut out = String::new();
    if !has_wrap {
        out.push_str("\x1b[?7l");
    }
    for (i, row) in rows.iter().enumerate() {
        let continues = has_wrap && wraps[i];
        render_row(&mut out, row, continues.then_some(cols));
        if i + 1 < rows.len() && !continues {
            out.push_str("\r\n");
        }
    }
    out.push_str("\x1b[0m");
    let cursor = &state.cursor;
    out.push_str(&format!("\x1b[{};{}H", cursor.row + 1, cursor.col + 1));
    out.push_str(if cursor.hidden == Some(true) {
        "\x1b[?25l"
    } else {
        "\x1b[?25h"
    });
    if !has_wrap {
        out.push_str("\x1b[?7h");
    }
    out
}

// ---------------------------------------------------------------------------
// TerminalInputModeTracker

const ESC: u8 = 0x1b;

#[derive(Default)]
pub struct InputModes {
    kitty_flags: u32,
    kitty_stack: Vec<u32>,
    win32: bool,
    app_cursor: bool,
    bracketed_paste: bool,
    mouse_tracking: Option<u32>,
    mouse_encoding: Option<u32>,
    focus: bool,
    pending: Vec<u8>,
}

fn params(raw: &[u8]) -> Vec<Option<u32>> {
    String::from_utf8_lossy(raw)
        .split(';')
        .map(|p| {
            (!p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
                .then(|| p.parse().ok())
                .flatten()
        })
        .collect()
}

impl InputModes {
    /// Feeds program output; returns replies the program expects (kitty query).
    pub fn feed(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let mut text = std::mem::take(&mut self.pending);
        text.extend_from_slice(data);
        let mut replies = Vec::new();
        let mut i = 0;
        let mut consumed = 0;
        while i + 1 < text.len() {
            if text[i] != ESC || text[i + 1] != b'[' {
                i += 1;
                continue;
            }
            let mut j = i + 2;
            let prefix = match text.get(j) {
                Some(&c @ (b'<' | b'>' | b'=' | b'?')) => {
                    j += 1;
                    Some(c)
                }
                _ => None,
            };
            let start = j;
            while j < text.len() && (text[j].is_ascii_digit() || text[j] == b';') {
                j += 1;
            }
            let raw = &text[start..j];
            match text.get(j) {
                Some(b'u') => {
                    if let Some(reply) = self.kitty(prefix, raw) {
                        replies.push(reply);
                    }
                    consumed = j + 1;
                }
                Some(&f @ (b'h' | b'l')) if prefix == Some(b'?') => {
                    self.private(raw, f == b'h');
                    consumed = j + 1;
                }
                None => break,
                _ => {}
            }
            i = j.max(i + 1);
        }
        // An incomplete `ESC [ [<>=?]? [0-9;]*` at the end waits for the next chunk.
        let tail = &text[consumed..];
        if let Some(pos) = tail.windows(2).rposition(|w| w == [ESC, b'[']) {
            let rest = &tail[pos + 2..];
            let rest = match rest.first() {
                Some(b'<' | b'>' | b'=' | b'?') => &rest[1..],
                _ => rest,
            };
            if rest.iter().all(|b| b.is_ascii_digit() || *b == b';') {
                self.pending = tail[pos..].to_vec();
            }
        } else if tail.last() == Some(&ESC) {
            self.pending = vec![ESC];
        }
        replies
    }

    fn kitty(&mut self, prefix: Option<u8>, raw: &[u8]) -> Option<Vec<u8>> {
        let p = params(raw);
        let first = p.first().copied().flatten();
        let second = p.get(1).copied().flatten();
        match prefix {
            Some(b'>') => {
                self.kitty_stack.push(self.kitty_flags);
                self.kitty_flags = first.unwrap_or(1);
            }
            Some(b'=') => {
                let mode = second.unwrap_or(1);
                self.kitty_flags = if mode == 0 { 0 } else { first.unwrap_or(0) };
            }
            Some(b'<') => {
                for _ in 0..first.unwrap_or(1).max(1) {
                    self.kitty_flags = self.kitty_stack.pop().unwrap_or(0);
                }
            }
            Some(b'?') => return Some(format!("\x1b[?{}u", self.kitty_flags).into_bytes()),
            _ => {}
        }
        None
    }

    fn private(&mut self, raw: &[u8], set: bool) {
        for mode in params(raw).into_iter().flatten() {
            match mode {
                9001 => self.win32 = set,
                1 => self.app_cursor = set,
                2004 => self.bracketed_paste = set,
                9 | 1000 | 1002 | 1003 => self.mouse_tracking = set.then_some(mode),
                1006 | 1016 => {
                    if set {
                        self.mouse_encoding = Some(mode);
                    } else if self.mouse_encoding == Some(mode) {
                        self.mouse_encoding = None;
                    }
                }
                1004 => self.focus = set,
                _ => {}
            }
        }
    }

    /// `getPreamble`: sequences that put a fresh client in the same input modes.
    pub fn preamble(&self) -> String {
        let mut out = String::new();
        if self.kitty_flags > 0 {
            out.push_str(&format!("\x1b[={};1u", self.kitty_flags));
        }
        if self.win32 {
            out.push_str("\x1b[?9001h");
        }
        if self.app_cursor {
            out.push_str("\x1b[?1h");
        }
        if self.bracketed_paste {
            out.push_str("\x1b[?2004h");
        }
        if let Some(m) = self.mouse_tracking {
            out.push_str(&format!("\x1b[?{m}h"));
        }
        if let Some(m) = self.mouse_encoding {
            out.push_str(&format!("\x1b[?{m}h"));
        }
        if self.focus {
            out.push_str("\x1b[?1004h");
        }
        out
    }
}

// ---------------------------------------------------------------------------
// humanizeProcessTitle

fn normalize_token(token: &str) -> String {
    let quote = if token.len() >= 2 && token.starts_with('"') && token.ends_with('"') {
        "\""
    } else if token.len() >= 2 && token.starts_with('\'') && token.ends_with('\'') {
        "'"
    } else {
        ""
    };
    let raw = if quote.is_empty() {
        token
    } else {
        &token[1..token.len() - 1]
    };
    if raw.is_empty() {
        return token.to_string();
    }
    let (prefix, value) = match raw.find('=') {
        Some(eq)
            if eq > 0
                && raw[..eq].chars().enumerate().all(|(i, c)| {
                    c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
                && eq + 1 < raw.len() =>
        {
            (&raw[..=eq], &raw[eq + 1..])
        }
        _ => ("", raw),
    };
    if !value.contains('/') {
        return token.to_string();
    }
    let base = value.rsplit('/').next().unwrap_or(value);
    format!("{quote}{prefix}{base}{quote}")
}

pub fn normalize_process_title(title: &str) -> Option<String> {
    let collapsed: Vec<&str> = title.split_whitespace().collect();
    if collapsed.is_empty() {
        return None;
    }
    let normalized = collapsed
        .iter()
        .map(|t| normalize_token(t))
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    (!normalized.is_empty()).then_some(normalized)
}

fn is_assignment(token: &str) -> bool {
    match token.find('=') {
        Some(eq) if eq > 0 => token[..eq]
            .chars()
            .enumerate()
            .all(|(i, c)| c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())),
        _ => false,
    }
}

pub fn humanize_process_title(title: &str) -> Option<String> {
    let normalized = normalize_process_title(title)?;
    let mut tokens: Vec<&str> = normalized.split(' ').filter(|t| !t.is_empty()).collect();
    while tokens.first() == Some(&"env") {
        tokens.remove(0);
        while tokens.first().is_some_and(|t| is_assignment(t)) {
            tokens.remove(0);
        }
    }
    if tokens.is_empty() {
        return Some(normalized);
    }
    const INTERPRETERS: [&str; 11] = [
        "bash", "bun", "deno", "node", "nodejs", "python", "python3", "ruby", "sh", "tsx", "zsh",
    ];
    if let (true, Some(second)) = (INTERPRETERS.contains(&tokens[0]), tokens.get(1)) {
        let manager = match *second {
            "bun.js" => Some("bun"),
            "npm-cli.js" => Some("npm"),
            "npx-cli.js" => Some("npx"),
            "pnpm.cjs" | "pnpm.js" => Some("pnpm"),
            "yarn.cjs" | "yarn.js" => Some("yarn"),
            _ => None,
        };
        if let Some(manager) = manager {
            let joined = std::iter::once(manager)
                .chain(tokens[2..].iter().copied())
                .collect::<Vec<_>>()
                .join(" ");
            return Some(joined.trim().to_string());
        }
        if !second.starts_with('-') {
            return Some(tokens[1..].join(" ").trim().to_string());
        }
    }
    Some(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parser(rows: u16, cols: u16) -> Parser {
        vt100::Parser::new_with_callbacks(rows, cols, 1000, Events::default())
    }

    #[test]
    fn state_matches_the_terminal_state_schema() {
        let mut p = parser(3, 10);
        p.process(b"\x1b[1;31mR\x1b[0m\x1b[38;5;200mX\x1b[38;2;1;2;3mY\r\nline2\r\nline3\r\nline4");
        let s = state(&mut p, Some("t"), StateOptions::default());
        assert_eq!(s["rows"], 3);
        assert_eq!(s["cols"], 10);
        assert_eq!(s["grid"].as_array().unwrap().len(), 3);
        assert_eq!(s["scrollback"].as_array().unwrap().len(), 1);
        let first = &s["scrollback"][0];
        assert_eq!(
            first[0],
            json!({"char":"R","fg":1,"fgMode":1,"bold":true,"italic":false,"underline":false,"dim":false,"inverse":false,"strikethrough":false})
        );
        assert_eq!(first[1]["fgMode"], 2);
        assert_eq!(first[1]["fg"], 200);
        assert_eq!(first[2]["fgMode"], 3);
        assert_eq!(first[2]["fg"], (1 << 16) | (2 << 8) | 3);
        assert_eq!(s["cursor"], json!({"row": 2, "col": 5}));
        assert_eq!(s["title"], "t");
        assert_eq!(plain_lines(&s), vec!["RXY", "line2", "line3", "line4"]);
    }

    #[test]
    fn typed_snapshot_serializes_exactly_like_the_value_state() {
        let mut p = parser(4, 12);
        p.process(b"\x1b]0;title\x07\x1b[1;4;31;42mA\x1b[0m\x1b[2;7;48;5;99mB\x1b[0m\r\n");
        for i in 0..20 {
            p.process(format!("row {i} \x1b[38;2;9;8;7mrgb\x1b[0m\r\n").as_bytes());
        }
        p.process(b"\x1b[?25l");
        for options in [
            StateOptions::default(),
            StateOptions {
                scrollback_lines: Some(3),
                include_wrap_flags: true,
            },
        ] {
            let typed = snapshot(&mut p, Some("t"), options);
            let value = state(&mut p, Some("t"), options);
            assert_eq!(typed.to_json(), value.to_string());
            assert_eq!(
                serde_json::from_str::<Value>(&typed.to_json()).unwrap(),
                value
            );
        }
        let s = state(&mut p, None, StateOptions::default());
        assert_eq!(s["cursor"], json!({"row": 3, "col": 0, "hidden": true}));
        // A row past its written cells still serializes full flag sets.
        assert_eq!(
            s["grid"][3][11],
            json!({"char":" ","bold":false,"italic":false,"underline":false,"dim":false,"inverse":false,"strikethrough":false})
        );
        assert_eq!(
            serde_json::to_value(blank_cell()).unwrap(),
            json!({"char": " "})
        );
    }

    #[test]
    fn scrollback_pages_past_the_screen_height_and_can_be_bounded() {
        let mut p = parser(4, 20);
        for i in 1..=50 {
            p.process(format!("line-{i:02}\r\n").as_bytes());
        }
        let s = state(&mut p, None, StateOptions::default());
        let lines = plain_lines(&s);
        assert_eq!(lines.len(), 51);
        assert_eq!(lines[0], "line-01");
        assert_eq!(lines[49], "line-50");
        let bounded = state(
            &mut p,
            None,
            StateOptions {
                scrollback_lines: Some(5),
                include_wrap_flags: true,
            },
        );
        let lines = plain_lines(&bounded);
        assert_eq!(lines[0], "line-43");
        assert_eq!(bounded["scrollbackWrapped"].as_array().unwrap().len(), 5);
        assert_eq!(p.screen().scrollback(), 0);
    }

    #[test]
    fn osc_titles_reach_the_callbacks() {
        let mut p = parser(3, 10);
        p.process(b"\x1b]0;Build Output\x07");
        assert_eq!(
            p.callbacks_mut().take_title().as_deref(),
            Some("Build Output")
        );
        p.process(b"\x1b]2;a;b\x07");
        assert_eq!(p.callbacks_mut().take_title().as_deref(), Some("a;b"));
    }

    #[test]
    fn input_modes_build_the_replay_preamble() {
        let mut m = InputModes::default();
        assert_eq!(m.preamble(), "");
        assert!(m.feed(b"\x1b[>7uKITTY\n").is_empty());
        // Split across chunks.
        m.feed(b"x\x1b[?90");
        m.feed(b"01hWIN32");
        assert_eq!(m.preamble(), "\x1b[=7;1u\x1b[?9001h");
        assert_eq!(m.feed(b"\x1b[?u"), vec![b"\x1b[?7u".to_vec()]);
        m.feed(b"\x1b[<u\x1b[?9001l\x1b[?1000h\x1b[?1006h");
        assert_eq!(m.preamble(), "\x1b[?1000h\x1b[?1006h");
    }

    #[test]
    fn restore_ansi_matches_the_ts_renderer() {
        let mut p = parser(2, 5);
        p.process(b"ab\x1b[1mc");
        let s = snapshot(&mut p, None, StateOptions::default());
        assert_eq!(
            render_ansi(&s),
            "\x1b[?7lab\x1b[0;1mc\x1b[0m\r\n\x1b[0m\x1b[1;4H\x1b[?25h\x1b[?7h"
        );
    }

    #[test]
    fn process_titles_are_humanized_like_the_ts_helper() {
        assert_eq!(
            humanize_process_title("/usr/bin/node /x/npm-cli.js run dev").as_deref(),
            Some("npm run dev")
        );
        assert_eq!(
            humanize_process_title("python3 manage.py runserver").as_deref(),
            Some("manage.py runserver")
        );
        assert_eq!(
            humanize_process_title("/bin/sh -lc  echo").as_deref(),
            Some("sh -lc echo")
        );
        assert_eq!(
            humanize_process_title("env FOO=1 node app.js").as_deref(),
            Some("app.js")
        );
        assert_eq!(humanize_process_title("   "), None);
    }
}

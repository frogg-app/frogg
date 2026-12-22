//! Resizing the headless screen the way xterm.js does it: long lines rewrap to
//! the new width instead of being cut. vt100's own `set_size` drops whatever
//! no longer fits and forgets which rows were wrapped, so the screen is read
//! out, laid out again and written to a fresh one.
//!
//! As in xterm.js, the line holding the cursor is cut and not rewrapped (the
//! program redraws it when it learns of the new size), the scroll region goes
//! back to the whole screen, and the alternate screen is not rewrapped.

use crate::term_state::Parser;
use vt100::{Cell, Color, Screen};

struct Row {
    cells: Vec<Cell>,
    /// Continues on the next row.
    wrapped: bool,
}

impl Row {
    fn blank() -> Self {
        Self {
            cells: Vec::new(),
            wrapped: false,
        }
    }

    /// Columns up to the last one holding text.
    fn text_len(&self) -> usize {
        self.cells
            .iter()
            .rposition(|c| c.has_contents() || c.is_wide_continuation())
            .map_or(0, |i| i + 1)
    }
}

/// A column and a row counted from the oldest scrollback row.
#[derive(Clone, Copy)]
struct Place {
    row: usize,
    col: usize,
}

/// Resizes the screen, keeping `scrollback` rows of history. The parser itself
/// stays, and with it a half-read escape sequence and the title callbacks.
pub fn resize(parser: &mut Parser, rows: u16, cols: u16, scrollback: usize) {
    let old = parser.screen().clone();
    if old.size() == (rows, cols) {
        return;
    }
    let mut new = vt100::Parser::new(rows, cols, scrollback);
    let main = after(&old, b"\x1b[?47l");
    let mut out = main_screen(&main, rows, cols);
    if old.alternate_screen() {
        let mut alternate = old.clone();
        alternate.set_size(rows, cols);
        out.extend(b"\x1b[?47h");
        out.extend(alternate.contents_formatted());
    }
    out.extend(old.input_mode_formatted());
    out.extend(if old.hide_cursor() {
        b"\x1b[?25l"
    } else {
        b"\x1b[?25h"
    });
    out.extend(old.attributes_formatted());
    new.process(&out);
    *parser.screen_mut() = new.screen().clone();
}

/// The screen as it would be after `bytes`, leaving the original alone.
fn after(screen: &Screen, bytes: &[u8]) -> Screen {
    let mut parser = vt100::Parser::new(1, 1, 0);
    *parser.screen_mut() = screen.clone();
    parser.process(bytes);
    parser.screen().clone()
}

/// What to write to an empty screen of the new size to get the main screen
/// back, with its history, saved cursor and cursor.
fn main_screen(old: &Screen, new_rows: u16, new_cols: u16) -> Vec<u8> {
    let (height, width) = (usize::from(new_rows), usize::from(new_cols));
    let same_width = old.size().1 == new_cols;
    let (mut lines, mut top) = read_rows(old);
    let place = |screen: &Screen| {
        let (row, col) = screen.cursor_position();
        Place {
            row: top + usize::from(row),
            col: usize::from(col),
        }
    };
    let cursor = place(old);
    let saved_screen = after(old, b"\x1b8");
    let saved = place(&saved_screen);

    // Height first. Shrinking drops rows below the cursor, then moves the top
    // rows into history; growing takes history back when the cursor is on the
    // last row.
    if lines.len() > top + height {
        top = top.max(cursor.row + 1 - height.min(cursor.row + 1));
        lines.truncate(top + height);
    }
    while lines.len() < top + height {
        if top > 0 && lines.len() == cursor.row + 1 {
            top -= 1;
        } else {
            lines.push(Row::blank());
        }
    }

    let mut laid: Vec<Row> = Vec::with_capacity(lines.len());
    let (mut new_cursor, mut new_saved) = (cursor, saved);
    let mut start = 0;
    while start < lines.len() {
        let mut end = start + 1;
        while end < lines.len() && lines[end - 1].wrapped {
            end += 1;
        }
        let group = &lines[start..end];
        let held = |p: Place| (start..end).contains(&p.row);
        let first = laid.len();
        let moved: Box<dyn Fn(Place) -> Place> = if same_width || held(cursor) {
            laid.extend(group.iter().map(|row| cut(row, width, same_width)));
            Box::new(move |p| Place {
                row: first + p.row - start,
                col: p.col,
            })
        } else {
            let (rows, starts) = rewrap(group, width);
            laid.extend(rows);
            let before: Vec<usize> = group
                .iter()
                .scan(0, |sum, row| {
                    let at = *sum;
                    *sum += row.cells.len();
                    Some(at)
                })
                .collect();
            Box::new(move |p| {
                let at = before[p.row - start] + p.col;
                let row = starts.partition_point(|s| *s <= at) - 1;
                Place {
                    row: first + row,
                    col: at - starts[row],
                }
            })
        };
        if held(cursor) {
            new_cursor = moved(cursor);
        }
        if held(saved) {
            new_saved = moved(saved);
        }
        start = end;
    }
    // Without history, extra rows first use up the empty ones at the bottom.
    while top == 0
        && laid.len() > height.max(new_cursor.row + 1)
        && laid.last().is_some_and(|row| row.cells.is_empty())
    {
        laid.pop();
    }
    // The cursor stays on the screen.
    laid.truncate(new_cursor.row + height);

    let mut out = Vec::new();
    let mut pen = Vec::new();
    for (i, row) in laid.iter().enumerate() {
        if i > 0 {
            let before = &laid[i - 1];
            // A full row runs on into the next. (vt100 cannot wrap on a
            // screen of one row.)
            let runs_on = before.wrapped && before.text_len() == width && height > 1;
            if !runs_on || row.text_len() == 0 {
                out.extend(b"\r\n");
            }
        }
        write_row(&mut out, &mut pen, row, width);
    }
    let shown = laid.len().saturating_sub(height);
    let go = |out: &mut Vec<u8>, p: Place| {
        let row = p.row.saturating_sub(shown).min(height - 1);
        let col = p.col.min(width - 1);
        out.extend(format!("\x1b[{};{}H", row + 1, col + 1).bytes());
    };
    go(&mut out, new_saved);
    out.extend(saved_screen.attributes_formatted());
    out.extend(b"\x1b7");
    go(&mut out, new_cursor);
    out
}

/// Every row, oldest first, and the index of the first one on the screen.
fn read_rows(screen: &Screen) -> (Vec<Row>, usize) {
    let (rows, cols) = screen.size();
    let mut view = screen.clone();
    // How much history there is: vt100 clamps the offset to it.
    view.set_scrollback(usize::MAX);
    let history = view.scrollback();
    let total = history + usize::from(rows);
    let mut lines = Vec::with_capacity(total);
    while lines.len() < total {
        let offset = history.saturating_sub(lines.len());
        view.set_scrollback(offset);
        let first = lines.len() - (history - offset);
        for r in first as u16..rows {
            lines.push(Row {
                cells: (0..cols).map_while(|c| view.cell(r, c).cloned()).collect(),
                wrapped: view.row_wrapped(r),
            });
        }
    }
    for row in &mut lines {
        let kept = row
            .cells
            .iter()
            .rposition(|c| {
                c.has_contents() || c.is_wide_continuation() || c.bgcolor() != Color::Default
            })
            .map_or(0, |i| i + 1);
        row.cells.truncate(kept);
    }
    (lines, history)
}

/// The part of a row that fits, not splitting a wide character.
fn cut(row: &Row, width: usize, same_width: bool) -> Row {
    let mut cells = row.cells.clone();
    cells.truncate(width);
    if row.cells.len() > width && cells.last().is_some_and(Cell::is_wide) {
        cells.pop();
    }
    Row {
        cells,
        wrapped: row.wrapped && same_width,
    }
}

/// Lays one line out again. Also returns the line column each new row starts
/// at.
fn rewrap(group: &[Row], width: usize) -> (Vec<Row>, Vec<usize>) {
    let (last, full) = group.split_last().expect("a line has a row");
    let mut text: Vec<Cell> = full.iter().flat_map(|r| r.cells.iter().cloned()).collect();
    let text_len = text.len() + last.text_len();
    text.extend(last.cells.iter().cloned());
    let mut rows = Vec::new();
    let mut starts = vec![0];
    let mut at = 0;
    while text_len - at > width {
        let mut end = at + width;
        // A wide character that does not fit goes to the next row, unless no
        // row can hold it.
        if text[end - 1].is_wide() && width > 1 {
            end -= 1;
        }
        rows.push(Row {
            cells: text[at..end].to_vec(),
            wrapped: true,
        });
        starts.push(end);
        at = end;
    }
    // Coloured emptiness after the text is cut, never wrapped.
    let end = text.len().min(at + width);
    rows.push(Row {
        cells: text[at..end].to_vec(),
        wrapped: false,
    });
    (rows, starts)
}

fn write_row(out: &mut Vec<u8>, pen: &mut Vec<u8>, row: &Row, width: usize) {
    let text_len = row.text_len();
    for (i, cell) in row.cells.iter().enumerate() {
        if cell.is_wide_continuation() {
            continue;
        }
        let style = sgr(cell);
        if *pen != style {
            out.extend(&style);
            *pen = style;
        }
        if i >= text_len {
            // Erased in a colour: still empty, so it must not become spaces.
            out.extend(b"\x1b[X\x1b[C");
        } else if cell.has_contents() && !(cell.is_wide() && width < 2) {
            out.extend(cell.contents().bytes());
        } else {
            out.push(b' ');
        }
    }
    // A new row takes the colour in use when the screen scrolls.
    if !pen.is_empty() {
        out.extend(b"\x1b[m");
        pen.clear();
    }
}

/// Sets the whole style of a cell, whatever was set before.
fn sgr(cell: &Cell) -> Vec<u8> {
    let mut out = String::from("\x1b[0");
    for (on, code) in [
        (cell.bold(), ";1"),
        (cell.dim(), ";2"),
        (cell.italic(), ";3"),
        (cell.underline(), ";4"),
        (cell.inverse(), ";7"),
    ] {
        if on {
            out.push_str(code);
        }
    }
    for (color, code) in [(cell.fgcolor(), 38), (cell.bgcolor(), 48)] {
        match color {
            Color::Default => {}
            Color::Idx(i) => out.push_str(&format!(";{code};5;{i}")),
            Color::Rgb(r, g, b) => out.push_str(&format!(";{code};2;{r};{g};{b}")),
        }
    }
    out.push('m');
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::term_state::Events;

    const KEEP: usize = 1000;

    fn screen(rows: u16, cols: u16, text: &str) -> Parser {
        let mut parser = vt100::Parser::new_with_callbacks(rows, cols, KEEP, Events::default());
        parser.process(text.as_bytes());
        parser
    }

    /// Every row's text, history first, and how many of them are history.
    fn text(parser: &Parser) -> (Vec<String>, usize) {
        let (rows, top) = read_rows(parser.screen());
        let line = |row: &Row| {
            let cells = &row.cells[..row.text_len()];
            cells
                .iter()
                .filter(|c| !c.is_wide_continuation())
                .map(|c| if c.has_contents() { c.contents() } else { " " })
                .collect()
        };
        (rows.iter().map(line).collect(), top)
    }

    fn cursor(parser: &Parser) -> (u16, u16) {
        parser.screen().cursor_position()
    }

    #[test]
    fn a_long_line_rewraps_and_comes_back_whole() {
        let mut p = screen(4, 10, "abcdefgh\r\n$ ");
        resize(&mut p, 4, 5, KEEP);
        assert_eq!(text(&p).0, ["abcde", "fgh", "$ ", ""]);
        assert!(p.screen().row_wrapped(0));
        assert_eq!(cursor(&p), (2, 2));
        resize(&mut p, 4, 3, KEEP);
        assert_eq!(text(&p).0, ["abc", "def", "gh", "$ "]);
        resize(&mut p, 4, 10, KEEP);
        assert_eq!(text(&p).0, ["abcdefgh", "$ ", "", ""]);
        assert_eq!(cursor(&p), (1, 2));
        p.process(b"x");
        assert_eq!(text(&p).0[1], "$ x");
    }

    #[test]
    fn history_rewraps_and_fills_the_screen_again() {
        let mut p = screen(2, 6, "abcdef\r\nghijkl\r\nmnopqr\r\n$ ");
        assert_eq!(text(&p).1, 2);
        resize(&mut p, 2, 3, KEEP);
        let narrow = text(&p);
        assert_eq!(narrow.0, ["abc", "def", "ghi", "jkl", "mno", "pqr", "$ "]);
        assert_eq!((narrow.1, cursor(&p)), (5, (1, 2)));
        resize(&mut p, 2, 6, KEEP);
        assert_eq!(
            text(&p),
            (
                ["abcdef", "ghijkl", "mnopqr", "$ "]
                    .map(String::from)
                    .into(),
                2
            )
        );
        assert_eq!(cursor(&p), (1, 2));
    }

    #[test]
    fn history_stays_within_its_limit() {
        let mut p = screen(2, 4, &"abcd\r\n".repeat(20));
        resize(&mut p, 2, 2, 5);
        assert_eq!(text(&p).1, 5);
        assert_eq!(cursor(&p), (1, 0));
    }

    #[test]
    fn the_cursor_line_is_cut_for_its_program_to_redraw() {
        let mut p = screen(3, 10, "out\r\n$ long command");
        assert_eq!(text(&p).0, ["out", "$ long com", "mand"]);
        resize(&mut p, 3, 4, KEEP);
        assert_eq!(text(&p).0, ["out", "$ lo", "mand"]);
        assert_eq!(cursor(&p), (2, 3));
    }

    #[test]
    fn styles_wide_and_combined_characters_survive() {
        let mut p = screen(
            6,
            8,
            "\x1b[1;31mab\x1b[0;4;48;2;1;2;3mcd\x1b[m\u{4f60}\u{597d}e\u{301}\r\n\x1b[44mx\x1b[K\x1b[m\r\n",
        );
        resize(&mut p, 6, 5, KEEP);
        assert_eq!(text(&p).0[..3], ["abcd", "\u{4f60}\u{597d}e\u{301}", "x"]);
        let s = p.screen();
        assert!(s.cell(0, 0).unwrap().bold());
        assert_eq!(s.cell(0, 1).unwrap().fgcolor(), Color::Idx(1));
        assert!(s.cell(0, 2).unwrap().underline());
        assert_eq!(s.cell(0, 3).unwrap().bgcolor(), Color::Rgb(1, 2, 3));
        assert_eq!(s.cell(1, 0).unwrap().bgcolor(), Color::Default);
        let bar = s.cell(2, 4).unwrap();
        assert_eq!((bar.bgcolor(), bar.has_contents()), (Color::Idx(4), false));
        assert_eq!(s.cell(3, 0).unwrap().bgcolor(), Color::Default);
    }

    #[test]
    fn pen_modes_saved_cursor_and_a_half_read_sequence_survive() {
        let mut p = screen(
            4,
            10,
            "abcdefgh\x1b7\r\n\x1b[?1h\x1b[?2004h\x1b[?1002h\x1b[?1006h\x1b[?25l\x1b[32m$ \x1b[",
        );
        resize(&mut p, 4, 5, KEEP);
        p.process(b"1mZ");
        let s = p.screen();
        assert!(s.application_cursor() && s.bracketed_paste() && s.hide_cursor());
        assert_eq!(
            s.mouse_protocol_mode(),
            vt100::MouseProtocolMode::ButtonMotion
        );
        assert_eq!(
            s.mouse_protocol_encoding(),
            vt100::MouseProtocolEncoding::Sgr
        );
        let z = s.cell(2, 2).unwrap();
        assert_eq!((z.contents(), z.bold()), ("Z", true));
        assert_eq!(z.fgcolor(), Color::Idx(2));
        p.process(b"\x1b8!");
        assert_eq!(text(&p).0[1], "fgh!");
    }

    #[test]
    fn the_screen_under_a_full_screen_program_rewraps_too() {
        let mut p = screen(4, 10, "abcdefgh\r\n$ \x1b[?1049h\x1b[2;3Hfull screen");
        resize(&mut p, 4, 5, KEEP);
        assert!(p.screen().alternate_screen());
        assert_eq!(text(&p).0[1], "  ful");
        p.process(b"\x1b[?1049l");
        assert!(!p.screen().alternate_screen());
        assert_eq!(text(&p).0, ["abcde", "fgh", "$ ", ""]);
        assert_eq!(cursor(&p), (2, 2));
    }

    #[test]
    fn a_height_change_keeps_wrapping_and_takes_history_back() {
        let mut p = screen(4, 5, "one\r\ntwo\r\nabcdefghij");
        assert_eq!(cursor(&p), (3, 5));
        resize(&mut p, 2, 5, KEEP);
        assert_eq!(
            text(&p),
            (["one", "two", "abcde", "fghij"].map(String::from).into(), 2)
        );
        assert!(p.screen().row_wrapped(0));
        // xterm.js puts a cursor past the last column back on it.
        assert_eq!(cursor(&p), (1, 4));
        resize(&mut p, 4, 5, KEEP);
        assert_eq!((text(&p).1, cursor(&p)), (0, (3, 4)));
        assert!(p.screen().row_wrapped(2));
    }

    #[test]
    fn any_size_is_safe_and_keeps_the_cursor_on_the_screen() {
        let content =
            "ab\u{4f60}\u{597d}cdefgh\r\n\r\n\x1b[41mlonger line of text\x1b[K\r\n\x1b[m\u{4f60}$ ";
        for from in [(1, 80), (2, 2), (3, 7), (24, 80)] {
            for rows in [1, 2, 3, 30] {
                for cols in [1, 2, 3, 7, 81] {
                    for tail in ["", "\x1b[H", "\x1b[?1049hx", "\x1b[2;3r"] {
                        let mut p = screen(from.0, from.1, &format!("{content}{tail}"));
                        resize(&mut p, rows, cols, KEEP);
                        assert_eq!(p.screen().size(), (rows, cols));
                        let (row, col) = cursor(&p);
                        assert!(row < rows && col <= cols);
                        resize(&mut p, from.0, from.1, KEEP);
                    }
                }
            }
        }
    }
}

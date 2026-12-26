//! `Terminal`: a VT emulator (`vt100`) with a DOM grid renderer, replacing ui-next's xterm.js
//! `TerminalView.web.tsx`. The DOM grid keeps native text selection and copy; rows are keyed
//! by content so an output burst only rewrites the rows it changed.

mod model;
mod touch;

pub use model::{
    key_bytes, rows, snapshot_to_ansi, Run, SnapshotCell, SnapshotCursor, TerminalSnapshot,
};

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

pub const DEFAULT_SCROLLBACK: usize = 5000;

/// The emulator state behind a `Terminal` view. `Copy`; feed it from the terminal stream
/// (`write` for output, `restore` / `load_snapshot` for the attach replay).
#[derive(Clone, Copy)]
pub struct TerminalHandle {
    parser: StoredValue<vt100::Parser, LocalStorage>,
    scrollback: StoredValue<usize>,
    tick: RwSignal<u64>,
    /// Counts [`TerminalHandle::forget_typed`].
    forgotten: RwSignal<u64>,
}

impl TerminalHandle {
    pub fn new(rows: u16, cols: u16, scrollback: usize) -> Self {
        TerminalHandle {
            parser: StoredValue::new_local(vt100::Parser::new(
                rows.max(1),
                cols.max(1),
                scrollback,
            )),
            scrollback: StoredValue::new(scrollback),
            tick: RwSignal::new(0),
            forgotten: RwSignal::new(0),
        }
    }

    fn changed(&self) {
        self.tick.update(|t| *t = t.wrapping_add(1));
    }

    /// The word being typed is over: something else was sent to the program, so a correction by
    /// the keyboard can no longer rub it out. Call it when input goes past the view.
    pub fn forget_typed(&self) {
        self.forgotten.update(|n| *n = n.wrapping_add(1));
    }

    /// Program output.
    pub fn write(&self, bytes: &[u8]) {
        self.parser.update_value(|p| p.process(bytes));
        self.changed();
    }

    /// Clears everything (screen, scrollback, modes), keeping the size.
    pub fn reset(&self) {
        let sb = self.scrollback.get_value();
        self.parser.update_value(|p| {
            let (r, c) = p.screen().size();
            *p = vt100::Parser::new(r, c, sb);
        });
        self.changed();
    }

    /// The daemon's `restore` replay (ANSI bytes of the full snapshot): reset, then write.
    pub fn restore(&self, bytes: &[u8]) {
        self.reset();
        self.write(bytes);
    }

    /// Loads a structured snapshot. With the reflow flags, logical lines re-wrap at this
    /// terminal's current width.
    pub fn load_snapshot(&self, state: &TerminalSnapshot) {
        self.restore(snapshot_to_ansi(state).as_bytes());
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        self.parser
            .update_value(|p| p.screen_mut().set_size(rows.max(1), cols.max(1)));
        self.changed();
    }

    /// (rows, cols).
    pub fn size(&self) -> (u16, u16) {
        self.parser.with_value(|p| p.screen().size())
    }

    /// The visible text, rows joined by newlines (trailing blanks trimmed).
    pub fn contents(&self) -> String {
        self.parser.with_value(|p| p.screen().contents())
    }

    /// Scrolls the view into the scrollback by `delta` lines (positive = back in time).
    pub fn scroll_by(&self, delta: i32) {
        self.parser.update_value(|p| {
            let now = p.screen().scrollback() as i64;
            p.screen_mut()
                .set_scrollback((now + delta as i64).max(0) as usize);
        });
        self.changed();
    }

    pub fn scroll_to_bottom(&self) {
        let at = self.parser.with_value(|p| p.screen().scrollback());
        if at != 0 {
            self.parser
                .update_value(|p| p.screen_mut().set_scrollback(0));
            self.changed();
        }
    }

    /// Lines scrolled back from the bottom (0 = live).
    pub fn scroll_offset(&self) -> usize {
        self.tick.track();
        self.parser.with_value(|p| p.screen().scrollback())
    }

    fn with_screen<R>(&self, f: impl FnOnce(&vt100::Screen) -> R) -> R {
        self.parser.with_value(|p| f(p.screen()))
    }

    /// Styled rows for rendering; tracks changes.
    pub fn rows(&self, cursor: bool) -> Vec<Vec<Run>> {
        self.tick.track();
        self.with_screen(|s| rows(s, cursor))
    }
}

/// How much typed text stays correctable, in bytes.
const TYPED_MAX: usize = 400;

/// Scrolls on, a step per frame, until it stops, reaches an end, or `flings` has moved on.
fn run_fling(
    handle: TerminalHandle,
    mut fling: touch::Fling,
    flings: StoredValue<u64>,
    own: u64,
    line: f64,
    last: Option<f64>,
) {
    request_animation_frame(move || {
        if flings.try_get_value() != Some(own) {
            return;
        }
        let now = web_sys::window()
            .and_then(|w| w.performance())
            .map_or(0.0, |p| p.now());
        let Some(lines) = fling.step(last.map_or(16.0, |last| now - last), line) else {
            return;
        };
        if lines != 0 {
            let at = || handle.with_screen(|s| s.scrollback());
            let before = at();
            handle.scroll_by(lines);
            if at() == before {
                return;
            }
        }
        run_fling(handle, fling, flings, own, line, Some(now));
    });
}

/// The terminal view. Keys, IME text and pastes go to `on_input` as the bytes to send; the
/// grid fits its container and reports `(cols, rows)` to `on_resize` when that changes.
#[component]
pub fn Terminal(
    handle: TerminalHandle,
    #[prop(into)] on_input: Callback<String>,
    #[prop(optional, into)] on_resize: Option<Callback<(u16, u16)>>,
    /// What scrolling sends to a full-screen program, when not to `on_input`.
    #[prop(optional, into)]
    on_scroll_input: Option<Callback<String>>,
    /// Focus the terminal when mounted.
    #[prop(optional)]
    autofocus: bool,
) -> impl IntoView {
    let root = NodeRef::<html::Div>::new();
    let probe = NodeRef::<html::Span>::new();
    let input = NodeRef::<html::Textarea>::new();
    let focused = RwSignal::new(false);

    // What the hidden textarea holds and the program has: the keyboard can still correct it.
    let typed = StoredValue::new(String::new());
    let forget = move || {
        typed.set_value(String::new());
        if let Some(t) = input.get_untracked() {
            t.set_value("");
        }
    };
    Effect::new(move |_| {
        handle.forgotten.track();
        forget();
    });

    // Counts the scrolls running out: a touch, typing or a new size ends the current one.
    let flings = StoredValue::new(0u64);
    let stop_fling = move || {
        let _ = flings.try_update_value(|n| *n += 1);
    };
    let send = move |s: String| {
        stop_fling();
        handle.scroll_to_bottom();
        on_input.run(s);
    };

    // Fit the grid to the container.
    let fit = move || {
        let (Some(root), Some(probe)) = (root.get_untracked(), probe.get_untracked()) else {
            return;
        };
        let cell = probe.get_bounding_client_rect();
        let (cw, ch) = (cell.width(), cell.height());
        if cw <= 0.0 || ch <= 0.0 {
            return;
        }
        let style = web_sys::window().and_then(|w| w.get_computed_style(&root).ok().flatten());
        let pad = |side: &str| {
            style
                .as_ref()
                .and_then(|s| s.get_property_value(side).ok())
                .and_then(|v| v.trim_end_matches("px").parse::<f64>().ok())
                .unwrap_or(0.0)
        };
        let w = root.client_width() as f64 - pad("padding-left") - pad("padding-right");
        let h = root.client_height() as f64 - pad("padding-top") - pad("padding-bottom");
        // Not laid out yet (detached or hidden): shrinking now would truncate every line.
        if !root.is_connected() || w < cw * 2.0 || h < ch {
            return;
        }
        let cols = ((w / cw).floor() as u16).max(2);
        let rows = ((h / ch).floor() as u16).max(1);
        if handle.size() != (rows, cols) {
            stop_fling();
            handle.resize(rows, cols);
            if let Some(cb) = on_resize {
                cb.run((cols, rows));
            }
        }
    };

    let observer: StoredValue<Option<web_sys::ResizeObserver>, LocalStorage> =
        StoredValue::new_local(None);
    Effect::new(move |_| {
        let Some(el) = root.get() else { return };
        let cb = Closure::<dyn FnMut()>::new(fit);
        if let Ok(ro) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
            ro.observe(&el);
            observer.set_value(Some(ro));
        }
        cb.forget();
        fit();
        if let Some(i) = input.get_untracked() {
            // Not known to the view macro. A keyboard may still replace a word.
            let _ = i.set_attribute("autocorrect", "off");
        }
        if autofocus {
            if let Some(i) = input.get_untracked() {
                let _ = i.focus();
            }
        }
    });
    on_cleanup(move || {
        stop_fling();
        let _ = observer.try_with_value(|o| {
            if let Some(o) = o {
                o.disconnect();
            }
        });
    });

    let focus_input = move || {
        if let Some(i) = input.get_untracked() {
            let _ = i.focus();
        }
    };
    // Focus on click unless the user just selected text (keep the selection for copying).
    let selecting = || {
        web_sys::window()
            .and_then(|w| w.get_selection().ok().flatten())
            .is_some_and(|s| !s.is_collapsed())
    };
    let on_mouseup = move |_: web_sys::MouseEvent| {
        if !selecting() {
            focus_input();
        }
    };

    let scroll_input = on_scroll_input.unwrap_or(on_input);
    // Scrolls `lines` (positive = down) at a point: the scrollback, or what a full-screen
    // program shows.
    let scroll = move |lines: i32, x: f64, y: f64, scrollback: bool| {
        let (alt, mouse) = handle.with_screen(|s| {
            (
                s.alternate_screen(),
                s.mouse_protocol_mode() != vt100::MouseProtocolMode::None,
            )
        });
        if !alt && scrollback {
            handle.scroll_by(-lines);
        } else if mouse {
            // The cell under the pointer, in the program's own mouse encoding.
            let (rows_n, cols_n) = handle.size();
            let cell = match (root.get_untracked(), probe.get_untracked()) {
                (Some(root), Some(probe)) => {
                    let p = probe.get_bounding_client_rect();
                    let grid = root
                        .query_selector(".fr-term-rows")
                        .ok()
                        .flatten()
                        .map(|g| g.get_bounding_client_rect())
                        .unwrap_or_else(|| root.get_bounding_client_rect());
                    (p.width() > 0.0 && p.height() > 0.0).then(|| {
                        let c = ((x - grid.left()) / p.width()).floor();
                        let r = ((y - grid.top()) / p.height()).floor();
                        (
                            (r.max(0.0) as u16).min(rows_n.saturating_sub(1)),
                            (c.max(0.0) as u16).min(cols_n.saturating_sub(1)),
                        )
                    })
                }
                _ => None,
            };
            let (r, c) = cell.unwrap_or_else(|| handle.with_screen(|s| s.cursor_position()));
            let enc = handle.with_screen(|s| s.mouse_protocol_encoding());
            for _ in 0..lines.unsigned_abs() {
                scroll_input.run(model::mouse_wheel_bytes(lines < 0, r, c, enc));
            }
        } else {
            let app = handle.with_screen(|s| s.application_cursor());
            let key = if lines < 0 { "ArrowUp" } else { "ArrowDown" };
            if let Some(b) = key_bytes(key, false, false, false, false, app) {
                forget();
                scroll_input.run(b.repeat(lines.unsigned_abs() as usize));
            }
        }
    };

    let on_wheel = move |e: web_sys::WheelEvent| {
        let lines = (e.delta_y() / if e.delta_mode() == 1 { 1.0 } else { 40.0 }).round() as i32;
        let lines = if lines == 0 {
            e.delta_y().signum() as i32
        } else {
            lines
        };
        if lines == 0 {
            return;
        }
        e.prevent_default();
        stop_fling();
        let (x, y) = (e.client_x() as f64, e.client_y() as f64);
        scroll(lines, x, y, !e.shift_key());
    };

    // Touch: pointer events with capture, as a scroll redraws the row under the finger and
    // touch events end with it.
    let drag = StoredValue::new(None::<touch::Drag>);
    let line_height = move || {
        probe
            .get_untracked()
            .map_or(0.0, |p| p.get_bounding_client_rect().height())
    };
    // Lines the finger scrolled that the next frame shows, and where it is.
    let due = StoredValue::new((0i32, 0.0f64, 0.0f64));
    let on_pointerdown = move |e: web_sys::PointerEvent| {
        if e.pointer_type() != "touch" || !e.is_primary() {
            return;
        }
        stop_fling();
        let (x, y) = (e.client_x() as f64, e.client_y() as f64);
        drag.set_value(Some(touch::Drag::new(e.pointer_id(), x, y)));
        if let Some(root) = root.get_untracked() {
            let _ = root.set_pointer_capture(e.pointer_id());
        }
    };
    let on_pointermove = move |e: web_sys::PointerEvent| {
        let (x, y) = (e.client_x() as f64, e.client_y() as f64);
        let lines = drag.try_update_value(|d| {
            let d = d.as_mut().filter(|d| d.pointer == e.pointer_id())?;
            Some(d.moved(x, y, e.time_stamp(), line_height(), selecting()))
        });
        let Some(lines) = lines.flatten().filter(|n| *n != 0) else {
            return;
        };
        let waiting = due.with_value(|(n, ..)| *n != 0);
        due.update_value(|d| *d = (d.0 + lines, x, y));
        if !waiting {
            request_animation_frame(move || {
                let Some((lines, x, y)) = due.try_get_value() else {
                    return;
                };
                due.set_value((0, x, y));
                if lines != 0 {
                    scroll(-lines, x, y, true);
                }
            });
        }
    };
    let on_pointerup = move |e: web_sys::PointerEvent| {
        let ended = drag.try_update_value(|d| d.take_if(|d| d.pointer == e.pointer_id()));
        let Some(ended) = ended.flatten().filter(touch::Drag::scrolls) else {
            return;
        };
        // In a full-screen program it would go on sending keys after the finger is gone.
        let alt = handle.with_screen(|s| s.alternate_screen());
        let still = web_sys::window()
            .and_then(|w| {
                w.match_media("(prefers-reduced-motion: reduce)")
                    .ok()
                    .flatten()
            })
            .is_some_and(|m| m.matches());
        if alt || still || e.type_() != "pointerup" {
            return;
        }
        let Some(fling) = touch::Fling::new(ended.speed(e.time_stamp())) else {
            return;
        };
        stop_fling();
        run_fling(
            handle,
            fling,
            flings,
            flings.get_value(),
            line_height(),
            None,
        );
    };
    // A swipe back must not start in the middle of a scroll.
    let on_touchmove = move |e: web_sys::TouchEvent| {
        if drag.with_value(|d| d.as_ref().is_some_and(touch::Drag::scrolls)) {
            e.stop_propagation();
        }
    };

    let on_keydown = move |e: web_sys::KeyboardEvent| {
        if e.is_composing() {
            return;
        }
        let key = e.key();
        // Copy: Ctrl+Shift+C or Cmd+C with a selection.
        let copy_combo = (e.ctrl_key() && e.shift_key() && key.eq_ignore_ascii_case("c"))
            || (e.meta_key() && key.eq_ignore_ascii_case("c"));
        if copy_combo {
            if let Some(sel) = web_sys::window().and_then(|w| w.get_selection().ok().flatten()) {
                let text: String = sel.to_string().into();
                if !text.is_empty() {
                    crate::code::copy_text(&text);
                    e.prevent_default();
                }
            }
            return;
        }
        // Shift+PageUp/PageDown page the scrollback on the normal buffer.
        if e.shift_key() && (key == "PageUp" || key == "PageDown") {
            let (alt, rows) = handle.with_screen(|s| (s.alternate_screen(), s.size().0 as i32));
            if !alt {
                e.prevent_default();
                handle.scroll_by(if key == "PageUp" { rows - 1 } else { 1 - rows });
                return;
            }
        }
        // The textarea has the word: the edit there sends the rubout.
        let plain = !(e.ctrl_key() || e.alt_key() || e.meta_key());
        if key == "Backspace" && plain && typed.with_value(|t| !t.is_empty()) {
            return;
        }
        let app = handle.with_screen(|s| s.application_cursor());
        if let Some(bytes) = key_bytes(
            &key,
            e.ctrl_key(),
            e.alt_key(),
            e.shift_key(),
            e.meta_key(),
            app,
        ) {
            e.prevent_default();
            forget();
            send(bytes);
        }
    };

    // Printable text (and IME commits) arrives as input on the hidden textarea. It stays there,
    // so that a keyboard that corrects or completes the word finds it: what changed is sent,
    // with a rubout for each character it replaced.
    let on_input_ev = move |_: web_sys::Event| {
        let Some(t) = input.get_untracked() else {
            return;
        };
        let v = t.value();
        let change = typed.with_value(|had| model::correction(had, &v));
        typed.set_value(v.clone());
        if v.contains('\n') || v.len() > TYPED_MAX {
            forget();
        }
        if !change.is_empty() {
            send(change);
        }
    };
    let on_compositionend =
        move |_: web_sys::CompositionEvent| on_input_ev(web_sys::Event::new("x").unwrap());

    let on_paste = move |e: web_sys::ClipboardEvent| {
        let Some(text) = e
            .clipboard_data()
            .and_then(|d| d.get_data("text/plain").ok())
        else {
            return;
        };
        e.prevent_default();
        if text.is_empty() {
            return;
        }
        forget();
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        let bracketed = handle.with_screen(|s| s.bracketed_paste());
        send(if bracketed {
            format!("\x1b[200~{text}\x1b[201~")
        } else {
            text
        });
    };

    let grid = move || {
        let rows = handle.rows(true);
        rows.into_iter().enumerate().collect::<Vec<_>>()
    };

    view! {
        <div
            class="fr-term"
            class:focused=move || focused.get()
            node_ref=root
            on:wheel=on_wheel
            on:mouseup=on_mouseup
            on:pointerdown=on_pointerdown
            on:pointermove=on_pointermove
            on:pointerup=on_pointerup
            on:pointercancel=on_pointerup
            on:touchmove=on_touchmove
        >
            <div class="fr-term-rows">
                <For
                    each=grid
                    key=|(n, runs)| (*n, runs.clone())
                    children=move |(_, runs)| {
                        view! {
                            <div class="fr-term-row">
                                {runs
                                    .into_iter()
                                    .map(|r| {
                                        if r.class.is_empty() && r.style.is_empty() {
                                            r.text.into_any()
                                        } else {
                                            view! { <span class=r.class style=r.style>{r.text}</span> }.into_any()
                                        }
                                    })
                                    .collect_view()}
                                "\u{200b}"
                            </div>
                        }
                    }
                />
            </div>
            <span class="fr-term-probe" node_ref=probe aria-hidden="true">"W"</span>
            <textarea
                class="fr-term-input"
                node_ref=input
                aria-label="Terminal input"
                autocapitalize="off"
                autocomplete="off"
                spellcheck="false"
                on:keydown=on_keydown
                on:input=on_input_ev
                on:compositionend=on_compositionend
                on:paste=on_paste
                on:focus=move |_| focused.set(true)
                on:blur=move |_| {
                    focused.set(false);
                    forget();
                }
            ></textarea>
        </div>
    }
}

#[cfg(test)]
mod tests;

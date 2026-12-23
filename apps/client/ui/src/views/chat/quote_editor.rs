//! The composer's editor while its text holds a quote. A textarea cannot indent wrapped lines or
//! draw a bar, so a plain-text contenteditable takes its place, drawn from the markdown: a div
//! per line holding only the visible text, quote lines grouped in one block. The `> ` prefixes
//! live in the model, never in the DOM.
//!
//! The textarea stays, unseen, as the composer's handle on its text: while this editor is up the
//! textarea's focus and selection members lead here, and every edit is written to it and
//! announced with an `input` event. Nothing else in the composer knows which one is showing.
//!
//! Typing inside a line is the browser's and read back; anything that changes the lines
//! themselves is applied to the model and redrawn.
use super::mentions::{byte_of_utf16, utf16_of_byte};
use super::quote::{self, Edit, Row};
use leptos::prelude::*;
use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use wasm_bindgen::prelude::*;
use web_sys::{HtmlElement, HtmlTextAreaElement, Node};

type Sel = (usize, usize);

/// Typing within this long of the last edit undoes together with it.
const UNDO_JOIN_MS: f64 = 800.0;

pub struct Editor {
    root: HtmlElement,
    area: HtmlTextAreaElement,
    active: Cell<bool>,
    composing: Cell<bool>,
    model: RefCell<String>,
    /// The lines as drawn; behind `model` only while an IME composes.
    drawn: RefCell<Vec<Row>>,
    /// The selection, in the model's UTF-16 offsets.
    sel: Cell<Sel>,
    undo: RefCell<Vec<(String, Sel)>>,
    redo: RefCell<Vec<(String, Sel)>>,
    edited: Cell<f64>,
    shadows: RefCell<Vec<(&'static str, js_sys::Object)>>,
    _closures: RefCell<Vec<JsValue>>,
}

fn units(s: &str) -> usize {
    s.encode_utf16().count()
}

fn text_of(n: &Node) -> String {
    n.text_content().unwrap_or_default().replace('\n', "")
}

fn focused(el: &HtmlElement) -> bool {
    document().active_element().as_ref() == Some(el.as_ref())
}

fn contents(n: &Node) -> Option<web_sys::Range> {
    let r = document().create_range().ok()?;
    r.select_node_contents(n).ok()?;
    Some(r)
}

impl Editor {
    fn new(root: HtmlElement, area: HtmlTextAreaElement) -> Rc<Self> {
        let ed = Rc::new(Self {
            root,
            area,
            active: Cell::new(false),
            composing: Cell::new(false),
            model: RefCell::default(),
            drawn: RefCell::default(),
            sel: Cell::new((0, 0)),
            undo: RefCell::default(),
            redo: RefCell::default(),
            edited: Cell::new(0.0),
            shadows: RefCell::default(),
            _closures: RefCell::default(),
        });
        ed.make_shadows();
        ed
    }

    fn make_shadows(self: &Rc<Self>) {
        let shadow = |name: &'static str, field: &str, f: JsValue| {
            let d = js_sys::Object::new();
            let _ = js_sys::Reflect::set(&d, &"configurable".into(), &true.into());
            let _ = js_sys::Reflect::set(&d, &field.into(), &f);
            self.shadows.borrow_mut().push((name, d));
            self._closures.borrow_mut().push(f);
        };
        let w: Weak<Self> = Rc::downgrade(self);
        let end = |w: Weak<Self>, second: bool| {
            Closure::<dyn Fn() -> u32>::new(move || {
                let s = w.upgrade().map_or((0, 0), |e| e.selection());
                (if second { s.1 } else { s.0 }) as u32
            })
            .into_js_value()
        };
        shadow("selectionStart", "get", end(w.clone(), false));
        shadow("selectionEnd", "get", end(w.clone(), true));
        let e = w.clone();
        shadow(
            "setSelectionRange",
            "value",
            Closure::<dyn Fn(u32, u32)>::new(move |a: u32, b: u32| {
                if let Some(e) = e.upgrade() {
                    e.select((a as usize, b as usize));
                }
            })
            .into_js_value(),
        );
        shadow(
            "focus",
            "value",
            Closure::<dyn Fn()>::new(move || {
                if let Some(e) = w.upgrade() {
                    e.focus();
                }
            })
            .into_js_value(),
        );
    }

    fn focus(&self) {
        let s = self.sel.get();
        let _ = self.root.focus();
        self.select(s);
    }

    /// Follows the composer's text: takes over when a quote appears, hands back when the last
    /// one goes, redraws when something else changed the text.
    fn follow(&self, text: &str) {
        let quoted = quote::has_quote(text);
        let same = *self.model.borrow() == text;
        let end = units(text);
        let host = self.area.parent_element();
        if quoted && !self.active.get() {
            let sel = (
                self.area.selection_start().ok().flatten(),
                self.area.selection_end().ok().flatten(),
            );
            let had_focus = focused(&self.area);
            self.sel.set((
                sel.0.map_or(end, |v| (v as usize).min(end)),
                sel.1.map_or(end, |v| (v as usize).min(end)),
            ));
            self.undo.borrow_mut().clear();
            self.redo.borrow_mut().clear();
            *self.model.borrow_mut() = text.to_owned();
            self.active.set(true);
            for (name, d) in self.shadows.borrow().iter() {
                js_sys::Object::define_property(&self.area, &(*name).into(), d);
            }
            self.area.set_tab_index(-1);
            if let Some(h) = host {
                let _ = h.class_list().add_1("quoting");
            }
            self.draw();
            if had_focus {
                self.focus();
            }
        } else if !quoted && self.active.get() {
            let had_focus = focused(&self.root);
            let sel = if same { self.selection() } else { (end, end) };
            self.active.set(false);
            self.composing.set(false);
            for (name, _) in self.shadows.borrow().iter() {
                let _ = js_sys::Reflect::delete_property(&self.area, &(*name).into());
            }
            let _ = self.area.remove_attribute("tabindex");
            if self.area.value() != text {
                self.area.set_value(text);
            }
            if had_focus {
                let _ = self.area.focus();
                let _ = self.area.set_selection_range(sel.0 as u32, sel.1 as u32);
            }
            if let Some(h) = host {
                let _ = h.class_list().remove_1("quoting");
            }
            self.root.set_text_content(None);
            self.model.borrow_mut().clear();
        } else if quoted && !same {
            self.remember(true);
            *self.model.borrow_mut() = text.to_owned();
            self.draw();
            self.select((end, end));
        }
    }

    fn draw(&self) {
        let text = self.model.borrow().clone();
        let rows = quote::rows(&text);
        let top = self.root.scroll_top();
        self.root.set_text_content(None);
        let div = |class: &str| {
            let d = document().create_element("div").ok()?;
            d.set_class_name(class);
            Some(d)
        };
        let mut block: Option<web_sys::Element> = None;
        for (i, r) in rows.iter().enumerate() {
            let gap = quote::is_gap(&rows, i);
            let Some(line) = div(if gap { "cq-line cq-gap" } else { "cq-line" }) else {
                return;
            };
            let body = r.body(&text);
            if body.is_empty() {
                if let Ok(br) = document().create_element("br") {
                    let _ = line.append_child(&br);
                }
            } else {
                line.set_text_content(Some(body));
            }
            if !r.quote() {
                block = None;
                let _ = self.root.append_child(&line);
                continue;
            }
            if block.is_none() {
                block = div("cq-block");
                if let Some(b) = &block {
                    let _ = self.root.append_child(b);
                }
            }
            if let Some(b) = &block {
                let _ = b.append_child(&line);
            }
        }
        self.root.set_scroll_top(top);
        *self.drawn.borrow_mut() = rows;
    }

    fn lines(&self) -> Vec<Node> {
        let Ok(l) = self.root.query_selector_all(".cq-line") else {
            return Vec::new();
        };
        (0..l.length()).filter_map(|i| l.get(i)).collect()
    }

    fn prefix(&self, i: usize) -> usize {
        self.drawn.borrow().get(i).map_or(0, |r| r.prefix)
    }

    /// A DOM point as a model offset.
    fn offset_of(&self, node: &Node, at: u32) -> usize {
        let lines = self.lines();
        let inside = lines.iter().position(|l| l.contains(Some(node)));
        let (line, col) = match inside {
            Some(i) => {
                let col = contents(&lines[i])
                    .and_then(|r| {
                        r.set_end(node, at).ok()?;
                        Some(r.to_string().length() as usize)
                    })
                    .unwrap_or(0);
                (i, col)
            }
            // Between lines: the end of the one before the point, else the first one after it.
            None => {
                let before = at.checked_sub(1).and_then(|i| node.child_nodes().get(i));
                let hit = before
                    .and_then(|b| lines.iter().rposition(|l| b.contains(Some(l))))
                    .map(|i| (i, usize::MAX));
                hit.unwrap_or_else(|| {
                    let i = lines.iter().position(|l| node.contains(Some(l)));
                    (i.unwrap_or(0), 0)
                })
            }
        };
        let mut n = 0;
        for (i, l) in lines.iter().enumerate() {
            let len = units(&text_of(l));
            if i == line {
                return n + self.prefix(i) + col.min(len);
            }
            n += self.prefix(i) + len + 1;
        }
        n
    }

    fn point_of(&self, offset: usize) -> Option<(Node, u32)> {
        let lines = self.lines();
        let mut n = 0;
        for (i, l) in lines.iter().enumerate() {
            let len = units(&text_of(l));
            let from = n + self.prefix(i);
            if offset <= from + len || i + 1 == lines.len() {
                let mut col = offset.saturating_sub(from).min(len) as u32;
                // Typing can leave a line in several text nodes.
                let kids = l.child_nodes();
                for t in (0..kids.length()).filter_map(|k| kids.get(k)) {
                    let have = units(&t.text_content().unwrap_or_default()) as u32;
                    if t.node_type() == Node::TEXT_NODE && col <= have {
                        return Some((t, col));
                    }
                    col = col.saturating_sub(have);
                }
                return Some((l.clone(), 0));
            }
            n = from + len + 1;
        }
        None
    }

    fn selection(&self) -> Sel {
        let live = window().get_selection().ok().flatten().and_then(|s| {
            let (a, f) = (s.anchor_node()?, s.focus_node()?);
            (self.root.contains(Some(&a)) && self.root.contains(Some(&f))).then(|| {
                let a = self.offset_of(&a, s.anchor_offset());
                let f = self.offset_of(&f, s.focus_offset());
                (a.min(f), a.max(f))
            })
        });
        if let Some(s) = live {
            self.sel.set(s);
        }
        self.sel.get()
    }

    fn select(&self, s: Sel) {
        self.sel.set(s);
        if !focused(&self.root) {
            // A stale selection left in here would win over `sel` when next read.
            if let Ok(Some(live)) = window().get_selection() {
                if live
                    .anchor_node()
                    .is_some_and(|a| self.root.contains(Some(&a)))
                {
                    let _ = live.remove_all_ranges();
                }
            }
            return;
        }
        let (Some(a), Some(b)) = (self.point_of(s.0), self.point_of(s.1)) else {
            return;
        };
        if let Ok(Some(live)) = window().get_selection() {
            let _ = live.set_base_and_extent(&a.0, a.1, &b.0, b.1);
        }
        self.reveal(&b.0, b.1);
    }

    /// Scrolls the caret into view; the browser does so only for its own edits.
    fn reveal(&self, node: &Node, at: u32) {
        let Ok(r) = document().create_range() else {
            return;
        };
        let _ = r.set_start(node, at);
        r.collapse_with_to_start(true);
        let mut c = r.get_bounding_client_rect();
        if c.height() == 0.0 {
            if let Some(el) = node.dyn_ref::<web_sys::Element>() {
                c = el.get_bounding_client_rect();
            }
        }
        let v = self.root.get_bounding_client_rect();
        let by = if c.bottom() > v.bottom() {
            c.bottom() - v.bottom()
        } else if c.top() < v.top() {
            c.top() - v.top()
        } else {
            return;
        };
        self.root
            .set_scroll_top(self.root.scroll_top() + by.ceil() as i32);
    }

    /// The selection as byte offsets. All of the visible text means all of the text.
    fn bytes(&self) -> Sel {
        let (a, b) = self.selection();
        let m = self.model.borrow();
        let a = if a != b && a <= self.prefix(0) && b >= units(&m) {
            0
        } else {
            a
        };
        (byte_of_utf16(&m, a), byte_of_utf16(&m, b))
    }

    /// Keeps the state before an edit for undo.
    fn remember(&self, apart: bool) {
        let now = js_sys::Date::now();
        if apart || now - self.edited.get() > UNDO_JOIN_MS || self.undo.borrow().is_empty() {
            let mut u = self.undo.borrow_mut();
            u.push((self.model.borrow().clone(), self.sel.get()));
            if u.len() > 200 {
                u.remove(0);
            }
        }
        self.edited.set(if apart { 0.0 } else { now });
        self.redo.borrow_mut().clear();
    }

    /// Hands the model to the composer through the textarea.
    fn announce(&self) {
        let text = self.model.borrow().clone();
        self.area.set_value(&text);
        let init = web_sys::EventInit::new();
        init.set_bubbles(true);
        if let Ok(e) = web_sys::Event::new_with_event_init_dict("input", &init) {
            let _ = self.area.dispatch_event(&e);
        }
    }

    fn put(&self, text: String, sel: Sel) {
        *self.model.borrow_mut() = text;
        self.draw();
        self.select(sel);
        self.announce();
    }

    fn apply(&self, (text, caret): Edit) {
        self.remember(true);
        let at = utf16_of_byte(&text, caret);
        self.put(text, (at, at));
    }

    fn step(&self, back: bool) {
        let (from, to) = if back {
            (&self.undo, &self.redo)
        } else {
            (&self.redo, &self.undo)
        };
        let Some((text, sel)) = from.borrow_mut().pop() else {
            return;
        };
        to.borrow_mut()
            .push((self.model.borrow().clone(), self.selection()));
        self.edited.set(0.0);
        self.put(text, sel);
    }

    fn splice(&self, insert: &str) {
        let e = quote::splice(&self.model.borrow(), self.bytes(), insert);
        self.apply(e);
    }

    fn in_quote(&self) -> bool {
        let at = self.bytes().0;
        let rows = quote::rows(&self.model.borrow());
        rows[quote::row_at(&rows, at)].quote()
    }

    /// Enter: `more` adds a line (to the quote when in one); otherwise it leaves the quote.
    /// False when a plain Enter falls outside a quote.
    fn enter(&self, more: bool) -> bool {
        let sel = self.bytes();
        let e = {
            let m = self.model.borrow();
            match (self.in_quote(), more) {
                (true, true) => quote::continue_quote(&m, sel),
                (true, false) => {
                    quote::exit_quote(&m, sel.1).or_else(|| quote::exit_quote(&m, sel.0))
                }
                (false, true) => Some(quote::splice(&m, sel, "\n")),
                (false, false) => None,
            }
        };
        e.map(|e| self.apply(e)).is_some()
    }

    /// The composer's keys this editor owns; true when it used one.
    pub fn key(&self, ev: &web_sys::KeyboardEvent, locked: bool) -> bool {
        if !self.active.get() || self.composing.get() || ev.is_composing() {
            return false;
        }
        let ctrl = (ev.ctrl_key() || ev.meta_key()) && !ev.alt_key();
        let key = ev.key();
        let used = match key.as_str() {
            "Enter" if locked => self.in_quote(),
            "Enter" => self.enter(ctrl || ev.shift_key()),
            "z" | "Z" | "y" | "Y" if ctrl => {
                if !locked {
                    self.step(key.eq_ignore_ascii_case("z") && !ev.shift_key());
                }
                true
            }
            _ => false,
        };
        if used {
            ev.prevent_default();
        }
        used
    }

    fn before_input(&self, ev: &web_sys::InputEvent) {
        let kind = ev.input_type();
        if self.composing.get() {
            // Phone keyboards compose every word, and Enter can arrive before the word ends.
            if !matches!(kind.as_str(), "insertParagraph" | "insertLineBreak") {
                return;
            }
            self.composing.set(false);
            self.sync();
        }
        let stop = |e: Option<Edit>| {
            ev.prevent_default();
            if let Some(e) = e {
                self.apply(e);
            }
        };
        let (a, b) = self.bytes();
        let m = self.model.borrow().clone();
        match kind.as_str() {
            "insertParagraph" | "insertLineBreak" => {
                ev.prevent_default();
                if !self.enter(kind == "insertLineBreak") {
                    self.splice("\n");
                }
                return;
            }
            "insertFromPaste" | "insertFromDrop" => {
                let t = ev
                    .data_transfer()
                    .and_then(|d| d.get_data("text/plain").ok())
                    .or_else(|| ev.data())
                    .unwrap_or_default();
                stop(Some(quote::paste(&m, (a, b), &t)));
                return;
            }
            "historyUndo" | "historyRedo" => {
                ev.prevent_default();
                self.step(kind == "historyUndo");
                return;
            }
            // Spelling fixes stay within a line.
            "insertReplacementText" => return,
            _ => {}
        }
        if a != b {
            if kind.starts_with("delete") {
                stop(Some(quote::splice(&m, (a, b), "")));
            } else if kind.starts_with("insert") && kind != "insertCompositionText" {
                stop(Some(quote::splice(
                    &m,
                    (a, b),
                    &ev.data().unwrap_or_default(),
                )));
            }
            return;
        }
        if !kind.starts_with("delete") {
            return;
        }
        let rows = quote::rows(&m);
        let i = quote::row_at(&rows, a);
        let r = rows[i];
        if kind.contains("Backward") && a <= r.start + r.prefix {
            if r.quote() {
                stop(quote::remove_prefix(&m, r.start + r.prefix));
            } else if i > 0 {
                stop(Some(quote::splice(&m, (r.start - 1, r.start), "")));
            }
        } else if kind.contains("Forward") && a == r.end {
            if let Some(n) = rows.get(i + 1) {
                stop(Some(quote::splice(&m, (a, n.start + n.prefix), "")));
            }
        }
    }

    /// Reads back what the browser typed.
    fn sync(&self) {
        let lines = self.lines();
        let mut text = String::new();
        for (i, l) in lines.iter().enumerate() {
            let body = text_of(l);
            if i > 0 {
                text.push('\n');
            }
            if self.prefix(i) == 1 && !body.is_empty() {
                // A quote's blank `>` line that got text.
                self.drawn.borrow_mut()[i].prefix = 2;
            }
            text.push_str(["", ">", "> "][self.prefix(i).min(2)]);
            text.push_str(&body);
        }
        if lines.is_empty() {
            text = self.root.text_content().unwrap_or_default();
        }
        if text != *self.model.borrow() {
            self.remember(false);
        }
        let sel = self.selection();
        let rows = quote::rows(&text);
        let gaps = |rs: &[Row]| {
            (0..rs.len())
                .map(|i| quote::is_gap(rs, i))
                .collect::<Vec<_>>()
        };
        let redraw = {
            let d = self.drawn.borrow();
            d.len() != rows.len()
                || lines.len() != rows.len()
                || d.iter().zip(&rows).any(|(a, b)| a.prefix != b.prefix)
                || gaps(&d) != gaps(&rows)
        };
        *self.model.borrow_mut() = text;
        // Redrawing would end an IME composition; its end syncs again.
        if !self.composing.get() {
            if redraw {
                self.draw();
                self.select(sel);
            } else {
                *self.drawn.borrow_mut() = rows;
            }
        }
        self.announce();
    }
}

/// The live editor, for the composer's key handler.
pub type EditorRef = StoredValue<Option<Rc<Editor>>, LocalStorage>;

#[component]
pub fn QuoteEditor(
    text: RwSignal<String>,
    /// The composer's textarea, a sibling of this editor.
    input: NodeRef<leptos::html::Textarea>,
    /// The highlight layer under both, scrolled along.
    hl: NodeRef<leptos::html::Div>,
    editor: EditorRef,
    /// No edits while a send is on its way.
    #[prop(into)]
    locked: Signal<bool>,
) -> impl IntoView {
    let root = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        let (Some(r), Some(a)) = (root.get(), input.get()) else {
            return;
        };
        if editor.with_value(Option::is_none) {
            editor.set_value(Some(Editor::new(r.into(), a)));
        }
        let t = text.get();
        if let Some(e) = editor.get_value() {
            e.follow(&t);
        }
    });
    let with = move |f: &dyn Fn(&Editor)| {
        if let Some(e) = editor.get_value().filter(|e| e.active.get()) {
            f(&e);
        }
    };
    view! {
        <div
            class="composer-input composer-quote"
            node_ref=root
            role="textbox"
            aria-multiline="true"
            aria-label="Message"
            contenteditable="plaintext-only"
            on:beforeinput=move |ev| {
                if locked.get_untracked() {
                    ev.prevent_default();
                } else {
                    with(&|e| e.before_input(&ev));
                }
            }
            on:input=move |_| with(&|e| e.sync())
            on:compositionstart=move |_| with(&|e| e.composing.set(true))
            on:compositionend=move |_| with(&|e| {
                e.composing.set(false);
                e.sync();
            })
            on:paste=move |ev| {
                // Pictures are the composer's to attach.
                if !super::composer::paste_pictures(&ev).is_empty() {
                    return;
                }
                ev.prevent_default();
                let t = ev
                    .clipboard_data()
                    .and_then(|d| d.get_data("text/plain").ok())
                    .unwrap_or_default();
                if !t.is_empty() && !locked.get_untracked() {
                    with(&|e| {
                        let edit = quote::paste(&e.model.borrow(), e.bytes(), &t);
                        e.apply(edit);
                    });
                }
            }
            on:scroll=move |_| {
                if let (Some(r), Some(h)) = (root.get_untracked(), hl.get_untracked()) {
                    h.set_scroll_top(r.scroll_top());
                }
            }
        ></div>
    }
}

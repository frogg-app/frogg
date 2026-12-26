//! Streamed reply text reveal per the `textReveal` pref.
//!
//! One reveal runs down the reply, top to bottom. A pacer moves through the text that has arrived,
//! faster the further behind it is, and only what it has passed is rendered: `stream_prefix` sees
//! to it that markdown shows only once it is markdown, so nothing is laid out, marked or styled
//! ahead of the reveal. After each render, and before the browser paints it, a pass over the DOM
//! finds what is new and animates it: words in spans, and whole things (list markers, code spans
//! and lines, rows, images) on their own element. Everything has a position, counted in rendered
//! characters, so a block that is rendered again picks its animations up where they were. Once
//! all is still, the spans go and the reply is plain again.
//!
//! Text there at mount is history and never animates, unless the row is `fresh`. No motion (the
//! app's setting, reduced motion, a scripted page) turns every mode off.
//!
//! Modes: `fade` and `blur` go by word, `glow` and `type` by character, `slide` and `wipe` by what
//! one step brings, `scramble` settles noise glyphs over each word, and `caret` leads the text
//! with a block that blinks once the stream pauses.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use frogg_render::markdown::stream_prefix;
use frogg_render::Markdown;
use leptos::prelude::*;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::JsCast;

/// How long each piece animates, in ms; composer.css has the same numbers.
const FADE: f64 = 140.0;
const BLUR: f64 = 180.0;
const SCRAMBLE: f64 = 200.0;
const WIPE: f64 = 220.0;
const SLIDE: f64 = 150.0;
const TYPE_FADE: f64 = 50.0;
const GLOW: f64 = 450.0;
/// Whole elements fade, whatever the mode.
const ELEMENT: f64 = 140.0;
/// The slowest the reveal goes, in characters a second.
const MIN_CPS: f64 = 120.0;
/// How much of what is waiting it shows a second, on top: any backlog is gone in about a second.
const CATCH_UP: f64 = 6.0;
/// Time between renders, and at most (when rendering is slow). What one brings starts spread
/// over the time to the next, so it reads as one movement.
const STEP_MS: f64 = 32.0;
const STEP_MAX_MS: f64 = 120.0;
/// With no new text for this long, the last word shows even if more may follow.
const QUIET_MS: u64 = 300;
const CARET_IDLE: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    None,
    Fade,
    Blur,
    Caret,
    Scramble,
    Wipe,
    Slide,
    Type,
    Glow,
}

impl Mode {
    pub fn parse(s: &str) -> Self {
        match s {
            "fade" => Mode::Fade,
            "blur" => Mode::Blur,
            "caret" => Mode::Caret,
            "scramble" => Mode::Scramble,
            "wipe" => Mode::Wipe,
            "slide" => Mode::Slide,
            "type" => Mode::Type,
            "glow" => Mode::Glow,
            _ => Mode::None,
        }
    }

    fn class(self) -> &'static str {
        match self {
            Mode::Fade => "rv-fade",
            Mode::Blur => "rv-blur",
            Mode::Scramble => "rv-scr",
            Mode::Wipe => "rv-wipe",
            Mode::Slide => "rv-slide",
            Mode::Type => "rv-type",
            Mode::Glow => "rv-glow",
            Mode::None | Mode::Caret => "",
        }
    }

    /// Whether new text gets animated spans (caret and none draw none).
    fn spans(self) -> bool {
        !matches!(self, Mode::None | Mode::Caret)
    }

    fn base_ms(self) -> f64 {
        match self {
            Mode::Fade => FADE,
            Mode::Blur => BLUR,
            Mode::Scramble => SCRAMBLE,
            Mode::Wipe => WIPE,
            Mode::Slide => SLIDE,
            Mode::Type => TYPE_FADE,
            Mode::Glow => GLOW,
            Mode::None | Mode::Caret => 0.0,
        }
    }
}

/// A range of positions `[from, to)` whose animation starts at `born`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    pub from: usize,
    pub to: usize,
    pub born: f64,
}

/// How a run of new text is cut: by character, by word, or whole. Whitespace is left out.
pub fn cuts(mode: Mode, text: &[char]) -> Vec<(usize, usize)> {
    match mode {
        Mode::None | Mode::Caret => Vec::new(),
        Mode::Slide | Mode::Wipe => {
            let from = text.iter().position(|c| !c.is_whitespace());
            let to = text.iter().rposition(|c| !c.is_whitespace());
            from.zip(to).map(|(a, b)| (a, b + 1)).into_iter().collect()
        }
        Mode::Glow | Mode::Type => (0..text.len())
            .filter(|i| !text[*i].is_whitespace())
            .map(|i| (i, i + 1))
            .collect(),
        Mode::Fade | Mode::Blur | Mode::Scramble => {
            let mut out = Vec::new();
            let mut start = None;
            for (i, c) in text.iter().enumerate() {
                match (c.is_whitespace(), start) {
                    (true, Some(a)) => {
                        out.push((a, i));
                        start = None;
                    }
                    (false, None) => start = Some(i),
                    _ => {}
                }
            }
            out.extend(start.map(|a| (a, text.len())));
            out
        }
    }
}

/// How far the reveal gets in `ms`, with `behind` characters waiting.
pub fn advance(behind: f64, ms: f64) -> f64 {
    // Solves v = MIN_CPS + CATCH_UP * behind, so the pace does not depend on the frame rate.
    let rest = MIN_CPS / CATCH_UP;
    let left = (behind + rest) * (-CATCH_UP * ms / 1000.0).exp() - rest;
    behind - left.max(0.0)
}

const GLYPHS: &[char] = &[
    '▓', '▒', '░', '<', '>', '/', '\\', '[', ']', '{', '}', '=', '+', '*', '#', '_', '0', '1',
];

fn hash(i: usize, tick: u32) -> u32 {
    let a = (i as u32).wrapping_add(1).wrapping_mul(2_654_435_761);
    let b = tick.wrapping_add(7).wrapping_mul(40_503);
    a ^ b
}

/// Noise for the unsettled part of a scrambling word (whitespace kept).
pub fn noise_of(text: &[char], from: usize, tick: u32) -> String {
    text.iter()
        .enumerate()
        .map(|(i, c)| {
            if c.is_whitespace() {
                *c
            } else {
                GLYPHS[hash(from + i, tick) as usize % GLYPHS.len()]
            }
        })
        .collect()
}

fn now() -> f64 {
    web_sys::window()
        .and_then(|w| js_sys::Reflect::get(&w, &"performance".into()).ok())
        .and_then(|p| p.dyn_into::<web_sys::Performance>().ok())
        .map(|p| p.now())
        .unwrap_or_else(js_sys::Date::now)
}

/// What the DOM pass remembers between updates.
#[derive(Default)]
struct Arrivals {
    /// Positions seen so far; `None` before the first pass (history).
    seen: Option<usize>,
    pieces: Vec<Piece>,
    /// Text nodes taken out, each with what stands in for it.
    split: Vec<(web_sys::Text, Vec<web_sys::Node>)>,
    /// Elements with an animation on them.
    marked: Vec<web_sys::HtmlElement>,
}

/// Something with a position in the reply.
struct Unit {
    start: usize,
    len: usize,
    what: What,
}

enum What {
    Text(web_sys::Text, Vec<char>),
    /// An element animated whole.
    Element(web_sys::HtmlElement),
}

/// Whether an element is animated itself, and whether what is in it is too.
fn role(el: &web_sys::Element) -> (bool, bool) {
    let has = |c: &str| el.class_list().contains(c);
    match el.tag_name().as_str() {
        "LI" | "TR" | "BLOCKQUOTE" => (true, true),
        "HR" | "IMG" | "CODE" => (true, false),
        _ if has("fr-md-table") => (true, true),
        _ if has("fr-fence")
            || has("fr-md-path")
            || has("agent-chip-wrap")
            || has("fr-md-pic")
            || has("fr-md-img-slot")
            || has("fr-md-img-failed")
            || has("fr-md-img-missing") =>
        {
            (true, false)
        }
        _ => (false, true),
    }
}

/// Collects what the reply is made of, in order, with positions.
fn collect(root: &web_sys::Node, out: &mut Vec<Unit>, total: &mut usize) {
    fn push(out: &mut Vec<Unit>, total: &mut usize, what: What, len: usize) {
        out.push(Unit {
            start: *total,
            len,
            what,
        });
        *total += len;
    }
    let mut child = root.first_child();
    while let Some(n) = child {
        child = n.next_sibling();
        if let Some(t) = n.dyn_ref::<web_sys::Text>() {
            let chars: Vec<char> = t.data().chars().collect();
            let len = chars.len();
            push(out, total, What::Text(t.clone(), chars), len);
        } else if let Some(el) = n.dyn_ref::<web_sys::HtmlElement>() {
            if el.class_list().contains("rv") {
                // `data-n`: the span's own characters (a scramble overlay adds more).
                *total += el
                    .get_attribute("data-n")
                    .and_then(|n| n.parse::<usize>().ok())
                    .unwrap_or(0);
                continue;
            }
            let (whole, inside) = role(el);
            if whole {
                push(out, total, What::Element(el.clone()), 1);
            }
            if inside {
                collect(&n, out, total);
            } else if let Ok(lines) = el.query_selector_all(".fr-code-line") {
                for i in 0..lines.length() {
                    if let Some(l) = lines.item(i).and_then(|l| l.dyn_into().ok()) {
                        push(out, total, What::Element(l), 1);
                    }
                }
            }
        }
    }
}

/// A scramble overlay settling: (overlay, host span, word, born).
type Scrambling = (web_sys::Element, web_sys::Element, Vec<char>, f64);

thread_local! {
    /// Scramble overlays settling: (overlay, host span, word, born).
    static SCRAMBLES: RefCell<Vec<Scrambling>> =
        const { RefCell::new(Vec::new()) };
}

fn scramble_frame() {
    let t = now();
    let more = SCRAMBLES.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(over, host, word, born)| {
            // A word whose turn has not come is all noise.
            let p = ((t - born) / SCRAMBLE).clamp(0.0, 1.0);
            if p >= 1.0 || !host.is_connected() {
                over.remove();
                let _ = host.class_list().remove_1("rv-ghost");
                return false;
            }
            let keep = (p * word.len() as f64).floor() as usize;
            let head: String = word[..keep].iter().collect();
            let tail = noise_of(&word[keep..], keep, (p * 40.0).floor() as u32);
            over.set_text_content(Some(&format!("{head}{tail}")));
            true
        });
        !s.is_empty()
    });
    if more {
        request_animation_frame(scramble_frame);
    }
}

fn start_scramble(over: web_sys::Element, host: web_sys::Element, word: Vec<char>, born: f64) {
    let idle = SCRAMBLES.with(|s| {
        let mut s = s.borrow_mut();
        s.push((over, host, word, born));
        s.len() == 1
    });
    if idle {
        request_animation_frame(scramble_frame);
    }
}

/// Splits one text node into animated spans for the pieces in it, and plain text between them.
/// Returns what stands in for the node, which is taken out.
fn split(
    doc: &web_sys::Document,
    node: &web_sys::Text,
    chars: &[char],
    start: usize,
    pieces: &[Piece],
    mode: Mode,
    at: f64,
) -> Option<Vec<web_sys::Node>> {
    let end = start + chars.len();
    let parent = node.parent_node()?;
    let text = |a: usize, b: usize| chars[a..b].iter().collect::<String>();
    let mut out: Vec<web_sys::Node> = Vec::new();
    let mut done = 0;
    for p in pieces.iter().filter(|p| p.to > start && p.from < end) {
        let (a, b) = (p.from.max(start) - start, p.to.min(end) - start);
        if a < done {
            continue;
        }
        let span = doc.create_element("span").ok()?;
        if a > done {
            out.push(doc.create_text_node(&text(done, a)).into());
        }
        let _ = span.set_attribute("class", &format!("rv {}", mode.class()));
        // Rendered again, it goes on from where it was.
        let _ = span.set_attribute("style", &format!("--rv-d:{:.0}ms", p.born - at));
        let _ = span.set_attribute("data-n", &(b - a).to_string());
        span.set_text_content(Some(&text(a, b)));
        if mode == Mode::Scramble {
            if let Ok(over) = doc.create_element("span") {
                let _ = over.set_attribute("class", "rv-over");
                let _ = over.set_attribute("aria-hidden", "true");
                let _ = span.append_child(&over);
                let _ = span.class_list().add_1("rv-ghost");
                start_scramble(over, span.clone(), chars[a..b].to_vec(), p.born);
            }
        }
        out.push(span.into());
        done = b;
    }
    if out.is_empty() {
        return None;
    }
    if done < chars.len() {
        out.push(doc.create_text_node(&text(done, chars.len())).into());
    }
    for n in &out {
        let _ = parent.insert_before(n, Some(node));
    }
    let _ = parent.remove_child(node);
    Some(out)
}

const MARKS: [&str; 2] = ["rv-el", "rv-li"];

/// Animates what is new since the last pass. `spread` is the time over which it starts.
fn pass(root: &web_sys::Element, track: &mut Arrivals, mode: Mode, spread: f64) {
    let mut units = Vec::new();
    let mut total = 0;
    collect(root, &mut units, &mut total);
    let t = now();
    let Some(seen) = track.seen.replace(total) else {
        return;
    };
    let life = mode.base_ms().max(ELEMENT);
    track.pieces.retain(|p| t < p.born + life && p.to <= total);
    if total > seen && mode.spans() {
        let new = (total - seen) as f64;
        for u in units.iter().filter(|u| u.start + u.len > seen) {
            let skip = seen.saturating_sub(u.start);
            let mut add = |a: usize, b: usize| {
                let from = u.start + a;
                track.pieces.push(Piece {
                    from,
                    to: u.start + b,
                    born: t + from.saturating_sub(seen) as f64 / new * spread,
                });
            };
            match &u.what {
                What::Text(_, chars) => cuts(mode, &chars[skip..])
                    .into_iter()
                    .for_each(|(a, b)| add(a + skip, b + skip)),
                What::Element(_) => add(0, 1),
            }
        }
    }
    if track.pieces.is_empty() {
        return;
    }
    let Some(doc) = web_sys::window().and_then(|w| w.document()) else {
        return;
    };
    for u in units {
        match u.what {
            What::Text(node, chars) => {
                let new = split(&doc, &node, &chars, u.start, &track.pieces, mode, t);
                track.split.extend(new.map(|n| (node, n)));
            }
            What::Element(el) => {
                let classes = el.class_list();
                let Some(p) = track.pieces.iter().find(|p| p.from == u.start) else {
                    continue;
                };
                if MARKS.iter().any(|c| classes.contains(c)) {
                    continue;
                }
                let _ = el
                    .style()
                    .set_property("--rv-d", &format!("{:.0}ms", p.born - t));
                let _ = classes.add_1(MARKS[usize::from(el.tag_name() == "LI")]);
                track.marked.push(el);
            }
        }
    }
}

/// Puts the reply back as it was rendered, once nothing moves in it any more.
fn settle(track: &mut Arrivals) {
    track.pieces.clear();
    for (node, parts) in track.split.drain(..) {
        let Some(parent) = parts.first().and_then(web_sys::Node::parent_node) else {
            continue;
        };
        let _ = parent.insert_before(&node, parts.first());
        for p in parts {
            if let Some(parent) = p.parent_node() {
                let _ = parent.remove_child(&p);
            }
        }
    }
    for el in track.marked.drain(..) {
        let _ = el.class_list().remove_2(MARKS[0], MARKS[1]);
        let _ = el.style().remove_property("--rv-d");
    }
}

/// Whether the user has text selected: moving nodes about would drop it.
fn selecting() -> bool {
    window()
        .get_selection()
        .ok()
        .flatten()
        .is_some_and(|s| !s.is_collapsed())
}

/// One reply being revealed.
struct Reveal {
    text: Signal<String>,
    streaming: Signal<bool>,
    mode: Memo<Mode>,
    /// The markdown rendered now.
    shown: RwSignal<String>,
    body: NodeRef<leptos::html::Div>,
    /// The text as last seen, how far into it the reveal is, and what `shown` covers.
    src: RefCell<String>,
    pos: Cell<f64>,
    cut: Cell<usize>,
    /// No new text for a while: show the last word too.
    quiet: Cell<bool>,
    running: Cell<bool>,
    last: Cell<f64>,
    step: Cell<f64>,
    timer: Cell<Option<TimeoutHandle>>,
    settling: Cell<Option<TimeoutHandle>>,
    track: RefCell<Arrivals>,
    watch: RefCell<Option<(web_sys::MutationObserver, Closure<dyn FnMut()>)>>,
}

fn after(ms: u64, f: impl FnOnce() + 'static) -> Option<TimeoutHandle> {
    set_timeout_with_handle(f, std::time::Duration::from_millis(ms)).ok()
}

impl Reveal {
    /// The text, the mode or whether it streams changed.
    fn update(self: &Rc<Self>) {
        let full = self.text.get();
        let mode = self.mode.get();
        self.streaming.track();
        let same = full.get(..self.cut.get()) == self.src.borrow().get(..self.cut.get());
        if mode == Mode::None || !same {
            // Off, or a different text altogether: nothing to reveal.
            self.pos.set(full.len() as f64);
            self.cut.set(full.len());
            if self.shown.with_untracked(|s| *s != full) {
                self.shown.set(full.clone());
            }
        }
        if *self.src.borrow() != full {
            self.quiet.set(false);
            *self.src.borrow_mut() = full;
        }
        if mode == Mode::None {
            self.stop();
            return;
        }
        if self.shown.with_untracked(|s| *s != *self.src.borrow()) {
            self.start(mode);
        }
    }

    fn start(self: &Rc<Self>, mode: Mode) {
        if self.running.replace(true) {
            return;
        }
        if mode.spans() {
            self.observe();
        }
        // The first step is due at once.
        self.last.set(now() - self.step.get());
        self.frame();
    }

    fn frame(self: &Rc<Self>) {
        let me = self.clone();
        request_animation_frame(move || me.tick());
    }

    fn tick(self: &Rc<Self>) {
        let t = now();
        let (Some(mode), Some(streaming), false) = (
            self.mode.try_get_untracked(),
            self.streaming.try_get_untracked(),
            self.shown.is_disposed(),
        ) else {
            return;
        };
        if !self.running.get() {
            return;
        }
        let ms = t - self.last.get();
        // Half a frame early is on time.
        if ms < self.step.get() - 8.0 {
            self.frame();
            return;
        }
        self.last.set(t);
        let src = self.src.borrow();
        let len = src.len();
        let behind = (len as f64 - self.pos.get()).max(0.0);
        let pos = self.pos.get() + advance(behind, ms);
        let end = len as f64 - pos < 0.5;
        self.pos.set(if end { len as f64 } else { pos });
        let done = !streaming || self.quiet.get();
        let at = if end { len } else { pos as usize };
        let (out, cut) = stream_prefix(&src, at, done, mode != Mode::Type, self.cut.get());
        drop(src);
        self.cut.set(cut);
        if self.shown.with_untracked(|s| *s != out) {
            self.shown.set(out);
        }
        if !end {
            self.frame();
            return;
        }
        self.running.set(false);
        if !done {
            let me = self.clone();
            self.wait(after(QUIET_MS, move || {
                if !me.shown.is_disposed() && !me.running.get() {
                    me.quiet.set(true);
                    me.start(me.mode.get_untracked());
                }
            }));
        }
    }

    fn wait(&self, h: Option<TimeoutHandle>) {
        if let Some(old) = self.timer.replace(h) {
            old.clear();
        }
    }

    /// Runs the pass on every render, before it is painted.
    fn observe(self: &Rc<Self>) {
        let Some(el) = self.body.try_get_untracked().flatten() else {
            return;
        };
        if self.watch.borrow().is_some() {
            return;
        }
        // Where history ends.
        if self.track.borrow().seen.is_none() {
            pass(&el, &mut self.track.borrow_mut(), Mode::None, 0.0);
        }
        let me = Rc::downgrade(self);
        let cb = Closure::<dyn FnMut()>::new(move || {
            if let Some(me) = me.upgrade() {
                me.rendered();
            }
        });
        let Ok(watch) = web_sys::MutationObserver::new(cb.as_ref().unchecked_ref()) else {
            return;
        };
        let init = web_sys::MutationObserverInit::new();
        init.set_child_list(true);
        init.set_subtree(true);
        init.set_character_data(true);
        let _ = watch.observe_with_options(&el, &init);
        *self.watch.borrow_mut() = Some((watch, cb));
    }

    /// Our own changes to the reply are not news.
    fn forget(&self) {
        if let Some((w, _)) = &*self.watch.borrow() {
            w.take_records();
        }
    }

    fn rendered(self: &Rc<Self>) {
        let (Some(el), Some(mode)) = (
            self.body.try_get_untracked().flatten(),
            self.mode.try_get_untracked(),
        ) else {
            return;
        };
        pass(&el, &mut self.track.borrow_mut(), mode, self.step.get());
        self.forget();
        if self.running.get() {
            // Leave most of the time to the rest of the app where rendering is slow.
            let cost = now() - self.last.get();
            self.step.set((cost * 4.0).clamp(STEP_MS, STEP_MAX_MS));
        }
        let ms = mode.base_ms().max(ELEMENT) + self.step.get() + 60.0;
        self.settle_in(ms as u64);
    }

    fn settle_in(self: &Rc<Self>, ms: u64) {
        let me = self.clone();
        let h = after(ms, move || {
            if me.body.is_disposed() {
                return;
            }
            if selecting() {
                me.settle_in(1000);
                return;
            }
            settle(&mut me.track.borrow_mut());
            me.forget();
        });
        if let Some(old) = self.settling.replace(h) {
            old.clear();
        }
    }

    fn stop(&self) {
        self.running.set(false);
        self.wait(None);
        if let Some(h) = self.settling.take() {
            h.clear();
        }
        if let Some((w, _)) = self.watch.borrow_mut().take() {
            w.disconnect();
        }
        settle(&mut self.track.borrow_mut());
        // Should a mode be turned on later, what is there by then is history.
        self.track.borrow_mut().seen = None;
    }
}

/// The assistant reply body: markdown with the reveal on newly streamed text.
#[component]
pub fn RevealReply(
    #[prop(into)] text: Signal<String>,
    #[prop(into)] streaming: Signal<bool>,
    on_link: Callback<String>,
    /// The reply arrived just now, so what it starts with is revealed too.
    #[prop(optional)]
    fresh: bool,
) -> impl IntoView {
    let prefs = crate::state::get().prefs;
    let reduced = crate::components::presence::reduced_motion();
    let mode = Memo::new(move |_| {
        if reduced || !crate::state::look::animate(prefs) {
            Mode::None
        } else {
            Mode::parse(&prefs.text("textReveal"))
        }
    });
    let fresh = fresh && mode.get_untracked() != Mode::None;
    let src = text.get_untracked();
    let (first, cut) = if fresh {
        (String::new(), 0)
    } else if mode.get_untracked() == Mode::None {
        (src.clone(), src.len())
    } else {
        stream_prefix(&src, src.len(), !streaming.get_untracked(), true, 0)
    };
    let shown = RwSignal::new(first);
    let body = NodeRef::<leptos::html::Div>::new();
    let reveal = Rc::new(Reveal {
        text,
        streaming,
        mode,
        shown,
        body,
        pos: Cell::new(cut as f64),
        cut: Cell::new(cut),
        src: RefCell::new(src),
        quiet: Cell::new(false),
        running: Cell::new(false),
        last: Cell::new(0.0),
        step: Cell::new(STEP_MS),
        timer: Cell::new(None),
        settling: Cell::new(None),
        track: RefCell::new(Arrivals {
            seen: fresh.then_some(0),
            ..Arrivals::default()
        }),
        watch: RefCell::new(None),
    });
    let held = StoredValue::new_local(reveal.clone());
    on_cleanup(move || {
        held.try_with_value(|r| {
            r.running.set(false);
            r.wait(None);
            if let Some(h) = r.settling.take() {
                h.clear();
            }
            if let Some((w, _)) = r.watch.borrow_mut().take() {
                w.disconnect();
            }
        });
    });
    Effect::new(move |_| reveal.update());

    // Caret mode: solid while text flows, blinking once it pauses.
    let idle = RwSignal::new(false);
    let timer = StoredValue::new_local(None::<TimeoutHandle>);
    let clear = move || {
        if let Some(h) = timer.try_update_value(Option::take).flatten() {
            h.clear();
        }
    };
    Effect::new(move |_| {
        clear();
        if mode.get() != Mode::Caret || !streaming.get() {
            return;
        }
        shown.track();
        idle.set(false);
        timer.set_value(after(CARET_IDLE, move || {
            idle.try_set(true);
        }));
    });
    on_cleanup(clear);
    let caret = move || mode.get() == Mode::Caret && streaming.get();
    view! {
        <div
            class="tl-reply-body rv-body"
            class:rv-caret=caret
            class:idle=move || caret() && idle.get()
            node_ref=body
        >
            <Markdown text=shown on_link=on_link on_path=super::item::on_path() path_title=super::item::path_title() text_view=super::mentions::markdown_text() />
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(s: &str) -> Vec<char> {
        s.chars().collect()
    }

    #[test]
    fn text_is_cut_by_mode() {
        let t = chars(" hello  big world");
        assert_eq!(cuts(Mode::Fade, &t), [(1, 6), (8, 11), (12, 17)]);
        assert_eq!(cuts(Mode::Scramble, &t), cuts(Mode::Fade, &t));
        assert_eq!(cuts(Mode::Slide, &t), [(1, 17)]);
        assert_eq!(cuts(Mode::Glow, &chars("a b")), [(0, 1), (2, 3)]);
        assert!(cuts(Mode::Wipe, &chars("  ")).is_empty());
        assert!(cuts(Mode::Caret, &t).is_empty());
    }

    /// How long `behind` characters take, in ms.
    fn drain(mut behind: f64, frame: f64) -> f64 {
        let mut ms = 0.0;
        while behind > 0.5 {
            behind -= advance(behind, frame);
            ms += frame;
        }
        ms
    }

    #[test]
    fn a_backlog_never_takes_long() {
        assert!(drain(40.0, 16.0) < 250.0);
        assert!(drain(400.0, 16.0) < 600.0);
        assert!(drain(4000.0, 16.0) < 1000.0);
        // The same pace on a slow screen.
        assert!((drain(400.0, 8.0) - drain(400.0, 64.0)).abs() <= 64.0);
        // Back from a hidden page, all of it.
        assert_eq!(advance(500.0, 60_000.0), 500.0);
        assert_eq!(advance(0.0, 32.0), 0.0);
    }

    #[test]
    fn noise_keeps_whitespace() {
        let n = noise_of(&chars("ab c"), 0, 3);
        assert_eq!(n.chars().count(), 4);
        assert_eq!(n.chars().nth(2), Some(' '));
        assert_ne!(
            noise_of(&chars("abcd"), 0, 1),
            noise_of(&chars("abcd"), 0, 2)
        );
    }

    #[test]
    fn modes_parse() {
        assert_eq!(Mode::parse("glow"), Mode::Glow);
        assert_eq!(Mode::parse("bogus"), Mode::None);
    }
}

//! Bottom follow and scroll lock for a timeline scroller (ui-next `useBottomAnchor`), shared by
//! the main thread and the subagent detail view (#145, #149).
//!
//! Pinned (at or near the end), the view follows new content. Scrolled up, it is locked: an
//! element crossing the top edge is the anchor, and any layout change (rows above growing,
//! streaming text, images) shifts scrollTop by the anchor's drift so what is on screen stays
//! put. Done by hand rather than with `overflow-anchor` (unsupported in WebKit, and it fights
//! the pin to the end).
//!
//! The scroller's first child is the body; its children are the rows.

use leptos::prelude::*;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::JsCast;

/// Within this distance of the bottom the view follows new content.
pub const PIN_PX: i32 = 48;
/// Within this many px of the end a resize keeps the view at the end.
pub const SLACK_PX: i32 = 24;
/// How deep the anchor descends from a row towards the element at the top edge.
const ANCHOR_DEPTH: usize = 24;

/// Whole-pixel scrollTop correction that puts an anchor drifted from `saved` to `now` (both
/// offsets from the scroller's top edge) back where it was.
pub fn anchor_drift(saved: f64, now: f64) -> i32 {
    (now - saved).round() as i32
}

/// Whether the view is pinned after a scroll event. Only a move up unpins: the scroll event
/// from our own jump to the end lands a frame later, after streamed content has grown again, so
/// its gap can exceed PIN_PX without the user having moved; reading that as "scrolled away"
/// stopped the view following.
pub fn pinned_after_scroll(pinned: bool, gap: i32, top: i32, prev_top: i32) -> bool {
    if gap < PIN_PX {
        true
    } else if top < prev_top {
        false
    } else {
        pinned
    }
}

/// Whether a resize (content or viewport) should jump to the end rather than hold the anchor.
pub fn follow_on_resize(pinned: bool, gap_before: i32) -> bool {
    pinned || gap_before <= SLACK_PX
}

/// Layout top in document coordinates: the offsetTop chain, which ignores transforms (a row's
/// enter animation slides it a few px without moving anything else) and scroll positions.
fn layout_top(el: &web_sys::HtmlElement) -> f64 {
    let mut y = 0.0;
    let mut cur = Some(el.clone());
    while let Some(c) = cur {
        y += f64::from(c.offset_top());
        cur = c
            .offset_parent()
            .and_then(|p| p.dyn_into::<web_sys::HtmlElement>().ok());
    }
    y
}

/// False for absolutely positioned, fixed and sticky elements (beams, sweeps, overlays): they
/// do not move with the content around them, so they make poor anchors.
fn in_flow(el: &web_sys::HtmlElement) -> bool {
    let Some(style) = web_sys::window().and_then(|w| w.get_computed_style(el).ok().flatten())
    else {
        return true;
    };
    !matches!(
        style.get_property_value("position").as_deref(),
        Ok("absolute" | "fixed" | "sticky")
    )
}

type Observer = (web_sys::ResizeObserver, Closure<dyn FnMut()>);

/// The lock state of one scroller. `Copy`: hand it to closures freely.
#[derive(Clone, Copy)]
pub struct ScrollLock {
    pub scroller: NodeRef<leptos::html::Div>,
    pinned: StoredValue<bool>,
    restore_from_bottom: StoredValue<Option<i32>>,
    last_top: StoredValue<i32>,
    /// A path from the top-level row down to the deepest in-flow element crossing the top
    /// edge, with each element's offset from it; held by the deepest entry still in the
    /// document, so growth inside a tall row above the fold moves it.
    anchor: StoredValue<Vec<(web_sys::HtmlElement, f64)>, LocalStorage>,
}

impl ScrollLock {
    /// A pinned lock with a resize observer on the scroller and its body. Call in a component.
    pub fn new() -> Self {
        let this = Self {
            scroller: NodeRef::new(),
            pinned: StoredValue::new(true),
            restore_from_bottom: StoredValue::new(None),
            last_top: StoredValue::new(0),
            anchor: StoredValue::new_local(Vec::new()),
        };
        this.observe_resizes();
        this
    }

    fn capture_anchor(&self, el: &web_sys::HtmlElement) {
        let base = layout_top(el) + f64::from(el.scroll_top());
        let mut path = Vec::new();
        let mut row = el
            .first_element_child()
            .and_then(|b| b.first_element_child());
        while let Some(r) = row {
            let next = r.next_element_sibling();
            let Ok(h) = r.dyn_into::<web_sys::HtmlElement>() else {
                row = next;
                continue;
            };
            let off = layout_top(&h) - base;
            if h.offset_height() > 0 && off + f64::from(h.offset_height()) > 0.0 && in_flow(&h) {
                row = h.first_element_child();
                path.push((h, off));
                if path.len() >= ANCHOR_DEPTH {
                    break;
                }
            } else {
                row = next;
            }
        }
        let _ = self.anchor.try_set_value(path);
    }

    /// Applies the anchor's drift; true when it moved the view.
    fn hold_anchor(&self, el: &web_sys::HtmlElement) -> bool {
        let Some((r, off)) = self
            .anchor
            .try_with_value(|p| p.iter().rev().find(|(r, _)| r.is_connected()).cloned())
            .flatten()
        else {
            self.capture_anchor(el);
            return false;
        };
        let now = layout_top(&r) - layout_top(el) - f64::from(el.scroll_top());
        let drift = anchor_drift(off, now);
        if drift != 0 {
            el.set_scroll_top(el.scroll_top() + drift);
            let _ = self.last_top.try_set_value(el.scroll_top());
        }
        self.capture_anchor(el);
        drift != 0
    }

    /// The scroller's `on:scroll` handler.
    pub fn on_scroll(&self) {
        let Some(el) = self.scroller.get_untracked() else {
            return;
        };
        let top = el.scroll_top();
        let gap = el.scroll_height() - top - el.client_height();
        let prev = self.last_top.try_get_value().unwrap_or(top);
        let pinned = pinned_after_scroll(self.pinned.get_value(), gap, top, prev);
        self.pinned.set_value(pinned);
        self.last_top.set_value(top);
        if pinned {
            self.anchor.set_value(Vec::new());
        } else if top == prev && self.anchor.with_value(|a| !a.is_empty()) {
            // The event from our own correction lands a frame later, possibly after more
            // layout change (a clamp settling, a streamed delta). Re-baselining here would
            // swallow that change; hold it instead.
            self.hold_anchor(&el);
        } else {
            self.capture_anchor(&el);
        }
    }

    /// Before rows are added above (load earlier): the next `settle` keeps the distance from
    /// the end.
    pub fn keep_place(&self) {
        if let Some(el) = self.scroller.get_untracked() {
            self.restore_from_bottom
                .set_value(Some(el.scroll_height() - el.scroll_top()));
        }
    }

    /// After the content changed: on the next frame, follow the end when pinned, else hold the
    /// anchor. Call from an effect that tracks the content.
    pub fn settle(&self) {
        let this = *self;
        request_animation_frame(move || {
            let Some(el) = this.scroller.try_get_untracked().flatten() else {
                return;
            };
            if let Some(from_bottom) = this
                .restore_from_bottom
                .try_update_value(Option::take)
                .flatten()
            {
                el.set_scroll_top(el.scroll_height() - from_bottom);
                this.capture_anchor(&el);
            } else if this.pinned.try_get_value().unwrap_or(false) {
                el.set_scroll_top(el.scroll_height());
            } else {
                this.hold_anchor(&el);
            }
        });
    }

    /// Content that grows after layout (images loading, clamps opening) and a viewport that
    /// shrinks (composer growing, keyboard up): within SLACK of the end, or pinned, the view
    /// stays at the end; locked, what is on screen stays where it is.
    fn observe_resizes(&self) {
        let this = *self;
        let last = StoredValue::new((0i32, 0i32));
        let observer = StoredValue::new_local(None::<Observer>);
        Effect::new(move |_| {
            let Some(el) = this.scroller.get() else {
                return;
            };
            // A new scroller replaces the observer; the old one must stop calling a dropped closure.
            if let Some((ro, _)) = observer.try_update_value(Option::take).flatten() {
                ro.disconnect();
            }
            let body = el.first_element_child();
            let el2 = el.clone();
            let cb = Closure::<dyn FnMut()>::new(move || {
                let (h, content) = (el2.client_height(), el2.scroll_height());
                // Delivered after a frame: the view may be gone by then.
                let Some((ph, pc)) = last.try_get_value() else {
                    return;
                };
                if ph != 0 && (h != ph || content != pc) {
                    let gap = (pc - ph - el2.scroll_top()).max(0);
                    if follow_on_resize(this.pinned.try_get_value().unwrap_or(false), gap) {
                        el2.set_scroll_top(content);
                    } else {
                        this.hold_anchor(&el2);
                    }
                }
                let _ = last.try_set_value((el2.client_height(), el2.scroll_height()));
            });
            if let Ok(ro) = web_sys::ResizeObserver::new(cb.as_ref().unchecked_ref()) {
                ro.observe(&el);
                if let Some(b) = body {
                    ro.observe(&b);
                }
                observer.set_value(Some((ro, cb)));
            }
        });
        on_cleanup(move || {
            if let Some((ro, _)) = observer.try_update_value(Option::take).flatten() {
                ro.disconnect();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drift_compensates_growth_above() {
        // A row above grew by 40px: the anchor sits 40px lower, scroll down by 40.
        assert_eq!(anchor_drift(-12.0, 28.0), 40);
        assert_eq!(anchor_drift(10.0, 4.4), -6);
        assert_eq!(anchor_drift(5.0, 5.2), 0);
    }

    #[test]
    fn near_the_end_pins() {
        assert!(pinned_after_scroll(false, PIN_PX - 1, 500, 900));
    }

    #[test]
    fn only_a_move_up_unpins() {
        assert!(!pinned_after_scroll(true, 400, 100, 300));
        // Our own jump to the end, read a frame late after more growth: still pinned.
        assert!(pinned_after_scroll(true, 400, 300, 300));
        assert!(pinned_after_scroll(true, 400, 350, 300));
        // Locked stays locked when scrolling down short of the end.
        assert!(!pinned_after_scroll(false, 400, 350, 300));
    }

    #[test]
    fn resize_follows_only_near_end_or_pinned() {
        assert!(follow_on_resize(true, 1_000));
        assert!(follow_on_resize(false, SLACK_PX));
        assert!(!follow_on_resize(false, SLACK_PX + 1));
    }
}

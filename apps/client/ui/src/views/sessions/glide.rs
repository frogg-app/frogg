//! The session list's motion: rows that moved glide from where they were, new rows ease in, rows
//! that left fade out. All of it runs here through the Web Animations API, never as a CSS
//! animation on the row: reordering moves a row's node, and a moved node replays its CSS
//! animations, so a fade-in there blanks every row that changes place.

use std::collections::{HashMap, HashSet};

use leptos::html;
use leptos::prelude::*;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::HtmlElement;

/// A tagged element at its last measure, in the list's scroll content.
struct Spot {
    el: HtmlElement,
    top: f64,
    left: f64,
    width: f64,
}

/// Everything tagged `data-k` (rows and headers) at the last measure.
#[derive(Default)]
pub struct Spots(HashMap<String, Spot>);

const GLIDE_MS: u32 = 420;
const EASE: &str = "cubic-bezier(.2,.7,.2,1)";
/// More rows than this leaving at once is a filter or scope change, not sessions finishing.
const MAX_LEAVING: usize = 8;

fn animate(el: &HtmlElement, frames: &str, opts: &str) -> Option<JsValue> {
    let f = js_sys::Reflect::get(el, &"animate".into()).ok()?;
    let frames = js_sys::JSON::parse(frames).ok()?;
    let opts = js_sys::JSON::parse(opts).ok()?;
    f.dyn_ref::<js_sys::Function>()?
        .call2(el, &frames, &opts)
        .ok()
}

/// Where an element is laid out inside `list`, ignoring scroll and any running animation.
/// `None` while it isn't displayed (a collapsed group).
fn layout(el: &HtmlElement, list: &HtmlElement) -> Option<(f64, f64)> {
    let (mut top, mut left) = (el.offset_top(), el.offset_left());
    let mut parent = el.offset_parent()?;
    while !parent.is_same_node(Some(list)) {
        let p = parent.dyn_into::<HtmlElement>().ok()?;
        top += p.offset_top() + p.client_top();
        left += p.offset_left() + p.client_left();
        parent = p.offset_parent()?;
    }
    Some((f64::from(top), f64::from(left)))
}

/// How far a running glide still holds the element from its place.
fn in_flight(el: &HtmlElement) -> f64 {
    window()
        .get_computed_style(el)
        .ok()
        .flatten()
        .and_then(|s| s.get_property_value("transform").ok())
        .map_or(0.0, |t| translate_y(&t))
}

/// The vertical offset of a computed `transform` (`none` or `matrix(a, b, c, d, x, y)`).
fn translate_y(transform: &str) -> f64 {
    transform
        .strip_prefix("matrix(")
        .and_then(|t| t.strip_suffix(')'))
        .and_then(|t| t.rsplit(',').next())
        .and_then(|y| y.trim().parse().ok())
        .unwrap_or(0.0)
}

/// Fades a copy of a row that left, where it was.
fn leave(list: &HtmlElement, was: &Spot) {
    let Some(ghost) = was
        .el
        .clone_node_with_deep(true)
        .ok()
        .and_then(|n| n.dyn_into::<HtmlElement>().ok())
    else {
        return;
    };
    let _ = ghost.remove_attribute("data-k");
    let _ = ghost.remove_attribute("tabindex");
    let _ = ghost.set_attribute("aria-hidden", "true");
    let _ = ghost.set_attribute(
        "style",
        &format!(
            "position:absolute;top:{}px;left:{}px;width:{}px;margin:0;box-sizing:border-box;\
             pointer-events:none",
            was.top, was.left, was.width
        ),
    );
    if list.append_child(&ghost).is_err() {
        return;
    }
    let _ = animate(
        &ghost,
        r#"[{"opacity":1},{"opacity":0}]"#,
        r#"{"duration":180,"easing":"ease-out","fill":"forwards"}"#,
    );
    set_timeout(
        move || ghost.remove(),
        std::time::Duration::from_millis(180),
    );
}

/// One coordinate of the glide's `cubic-bezier(.2,.7,.2,1)` at curve parameter `s`.
fn bezier(p1: f64, p2: f64, s: f64) -> f64 {
    let u = 1.0 - s;
    3.0 * u * u * s * p1 + 3.0 * u * s * s * p2 + s * s * s
}

/// Milliseconds into a glide until it has covered `progress` (0..=1) of its distance.
fn glide_time(progress: f64) -> f64 {
    if progress <= 0.0 {
        return 0.0;
    }
    if progress >= 1.0 {
        return f64::from(GLIDE_MS);
    }
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..40 {
        let mid = (lo + hi) / 2.0;
        if bezier(0.7, 1.0, mid) < progress {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    bezier(0.2, 0.2, hi) * f64::from(GLIDE_MS)
}

/// When a new row spanning `top..bottom` may start easing in. Rows below it that make room (a
/// project header under a session whose subagents just appeared) start their glide above their
/// place, right over the new row's slot; the row stays hidden until every one of them has
/// cleared its bottom edge, so it never paints over a sibling still moving. `glides` holds
/// each moving element's settled top and its starting offset (negative = drawn above).
fn entrance_delay(top: f64, bottom: f64, glides: impl Iterator<Item = (f64, f64)>) -> usize {
    let wait = glides
        .filter(|&(at, d)| d < -1.0 && at >= top)
        .map(|(at, d)| {
            // Drawn at `at + d * (1 - p)`: clear once that reaches `bottom`.
            let gap = (at - bottom).max(0.0);
            glide_time(1.0 - gap / -d)
        })
        .fold(0.0_f64, f64::max);
    if wait > 0.0 {
        wait.ceil() as usize
    } else {
        130
    }
}

/// Measures the list and plays what changed since the last measure. `motion` off only records.
pub fn play(list: NodeRef<html::Div>, spots: StoredValue<Spots, LocalStorage>, motion: bool) {
    let Some(list) = list.try_get_untracked().flatten() else {
        return;
    };
    let list: &HtmlElement = list.as_ref();
    let reduced = window()
        .match_media("(prefers-reduced-motion: reduce)")
        .ok()
        .flatten()
        .is_some_and(|m| m.matches());
    let motion = motion && !reduced;
    let Ok(found) = list.query_selector_all("[data-k]") else {
        return;
    };
    let Some(old) = spots.try_update_value(|s| std::mem::take(&mut s.0)) else {
        return;
    };
    let mut now: HashMap<String, Spot> = HashMap::new();
    let mut present: HashSet<String> = HashSet::new();
    let mut fresh = Vec::new();
    let mut glides = Vec::new();
    for i in 0..found.length() {
        let Some(el) = found.item(i).and_then(|n| n.dyn_into::<HtmlElement>().ok()) else {
            continue;
        };
        let Some(tag) = el.get_attribute("data-k") else {
            continue;
        };
        // Grouped by label, a session lists once per label.
        let mut k = tag.clone();
        let mut n = 1;
        while !present.insert(k.clone()) {
            n += 1;
            k = format!("{tag}#{n}");
        }
        let Some((top, left)) = layout(&el, list) else {
            continue;
        };
        match old.get(&k) {
            None => fresh.push((el.clone(), top, top + f64::from(el.offset_height()))),
            Some(was) if (was.top - top).abs() > 1.0 => {
                // From where it is drawn now, so a change mid-glide carries on smoothly.
                let d = was.top + in_flight(&el) - top;
                if d.abs() < 1200.0 {
                    glides.push((el.clone(), top, d));
                }
            }
            Some(_) => {}
        }
        let width = f64::from(el.offset_width());
        now.insert(
            k,
            Spot {
                el,
                top,
                left,
                width,
            },
        );
    }
    if motion {
        let first = old.is_empty();
        for (i, (el, top, bottom)) in fresh.iter().enumerate() {
            // New rows settle under their parent (a short drop, never from above it) once the
            // rows making room have cleared their slot; several arrive staggered.
            let (frames, delay) = if first {
                (r#"[{"opacity":0},{"opacity":1}]"#, 0)
            } else {
                (
                    r#"[{"opacity":0,"transform":"translateY(-2px)"},{"opacity":1,"transform":"none"}]"#,
                    entrance_delay(*top, *bottom, glides.iter().map(|(_, at, d)| (*at, *d)))
                        + 55 * i.min(8),
                )
            };
            let _ = animate(
                el,
                frames,
                &format!(
                    r#"{{"duration":300,"delay":{delay},"fill":"backwards","easing":"{EASE}"}}"#
                ),
            );
        }
        for (el, _, d) in glides {
            let _ = animate(
                &el,
                &format!(r#"[{{"transform":"translateY({d}px)"}},{{"transform":"none"}}]"#),
                &format!(r#"{{"duration":{GLIDE_MS},"easing":"{EASE}"}}"#),
            );
        }
        let left: Vec<&Spot> = old
            .iter()
            .filter(|(k, s)| !present.contains(*k) && !s.el.is_connected())
            .map(|(_, s)| s)
            .filter(|s| s.el.class_list().contains("srow2"))
            .collect();
        if left.len() <= MAX_LEAVING {
            for s in left {
                leave(list, s);
            }
        }
    }
    let _ = spots.try_update_value(|s| s.0 = now);
}

#[cfg(test)]
mod tests {
    use super::{entrance_delay, glide_time, translate_y, GLIDE_MS};

    #[test]
    fn new_rows_wait_until_their_slot_is_clear() {
        // Nothing moving, or rows above / moving up: a prompt entrance.
        assert_eq!(entrance_delay(100.0, 140.0, [].into_iter()), 130);
        assert_eq!(
            entrance_delay(100.0, 140.0, [(140.0, 40.0)].into_iter()),
            130
        );
        assert_eq!(
            entrance_delay(100.0, 140.0, [(20.0, -40.0)].into_iter()),
            130
        );
        // A header right below, pushed down 80px: hidden for the whole glide.
        assert_eq!(
            entrance_delay(100.0, 140.0, [(140.0, -80.0)].into_iter()),
            GLIDE_MS as usize
        );
        // Further below, it may start once the header has crossed its bottom edge.
        let d = entrance_delay(100.0, 140.0, [(180.0, -80.0)].into_iter());
        assert!(d > 0 && d < GLIDE_MS as usize, "{d}");
        assert!(glide_time(0.5) < glide_time(0.9));
    }

    #[test]
    fn reads_the_offset_of_a_running_glide() {
        assert_eq!(translate_y("none"), 0.0);
        assert_eq!(translate_y("matrix(1, 0, 0, 1, 0, -42.5)"), -42.5);
    }

    #[test]
    fn rows_have_no_css_entrance() {
        // A CSS animation on the row replays whenever reordering moves its node, blanking it.
        let css = include_str!("../../../styles/session-list.css");
        let start = css
            .find("[data-session-list=\"clean\"] .slist .srow2 {")
            .expect("row rule");
        let rule = &css[start..start + css[start..].find('}').unwrap()];
        assert!(!rule.contains("animation"), "{rule}");
    }
}

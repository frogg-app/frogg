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

/// When new rows start easing in. Rows below that make room (a project header under a
/// session whose subagents just appeared) start a whole glide above their place, right over the
/// new rows' spots, so the entrance waits until those glides are mostly done (the ease covers
/// ~90% of the distance by 60% of its time); with nothing making room it starts promptly.
fn entrance_delay(glides: impl Iterator<Item = f64>) -> usize {
    let room = glides.fold(0.0_f64, |m, d| m.max(-d));
    if room > 1.0 {
        GLIDE_MS as usize * 3 / 5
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
            None => fresh.push(el.clone()),
            Some(was) if (was.top - top).abs() > 1.0 => {
                // From where it is drawn now, so a change mid-glide carries on smoothly.
                let d = was.top + in_flight(&el) - top;
                if d.abs() < 1200.0 {
                    glides.push((el.clone(), d));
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
        let base = entrance_delay(glides.iter().map(|(_, d)| *d));
        for (i, el) in fresh.iter().enumerate() {
            // New rows settle under their parent (a short drop, never from above it) once the
            // rows making room are mostly out of the way; several arrive staggered.
            let (frames, delay) = if first {
                (r#"[{"opacity":0},{"opacity":1}]"#, 0)
            } else {
                (
                    r#"[{"opacity":0,"transform":"translateY(-2px)"},{"opacity":1,"transform":"none"}]"#,
                    base + 55 * i.min(8),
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
        for (el, d) in glides {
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
    use super::{entrance_delay, translate_y, GLIDE_MS};

    #[test]
    fn new_rows_wait_for_rows_making_room() {
        assert_eq!(entrance_delay([].into_iter()), 130);
        // Rows moving up (one left) never hold an entrance back.
        assert_eq!(entrance_delay([40.0].into_iter()), 130);
        // A header pushed down by new rows starts above its place: wait until it has cleared.
        assert_eq!(
            entrance_delay([-96.0, 12.0].into_iter()),
            GLIDE_MS as usize * 3 / 5
        );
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

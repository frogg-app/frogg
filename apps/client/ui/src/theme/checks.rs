//! What a theme has to keep to be usable: text and status colours readable on every surface. The
//! built-in themes are tested with these and the theme studio runs them on what it makes.

use std::collections::BTreeMap;

use super::themes::{base_of, is_hex, ThemeSpec};

/// (text, surfaces, least contrast): body text 4.5:1; icons, short labels and button labels 3:1.
const PAIRS: &[(&[&str], &[&str], f64)] = &[
    (
        &["text", "muted", "faint"],
        &["bg", "bg2", "panel", "raise"],
        4.5,
    ),
    (
        &["cyan", "cyan2", "mint", "amber", "coral", "violet"],
        &["bg", "panel", "raise"],
        3.0,
    ),
    (&["onAccent"], &["cyan"], 3.0),
    (&["onWarn"], &["amber"], 3.0),
];

/// A pair of colours too close to read.
#[derive(Debug, Clone, PartialEq)]
pub struct Faint {
    pub fg: &'static str,
    pub bg: &'static str,
    pub ratio: f64,
    pub least: f64,
}

fn channels(hex: &str) -> Option<[f64; 3]> {
    if !is_hex(hex) {
        return None;
    }
    let c = |i: usize| {
        u8::from_str_radix(&hex[i..i + 2], 16)
            .ok()
            .map(|v| f64::from(v) / 255.0)
    };
    Some([c(1)?, c(3)?, c(5)?])
}

fn luminance(c: [f64; 3]) -> f64 {
    let l = |v: f64| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * l(c[0]) + 0.7152 * l(c[1]) + 0.0722 * l(c[2])
}

/// The contrast of two `#rrggbb` colours; `None` for anything else.
pub fn ratio(a: &str, b: &str) -> Option<f64> {
    let (a, b) = (luminance(channels(a)?), luminance(channels(b)?));
    Some((a.max(b) + 0.05) / (a.min(b) + 0.05))
}

/// Every pair that is too faint in a palette. Colours that aren't `#rrggbb` can't be judged.
pub fn contrast<'a>(get: impl Fn(&str) -> Option<&'a str>) -> Vec<Faint> {
    let mut out = Vec::new();
    for (fgs, bgs, least) in PAIRS {
        for fg in *fgs {
            for bg in *bgs {
                let Some(r) = get(fg).zip(get(bg)).and_then(|(a, b)| ratio(a, b)) else {
                    continue;
                };
                if r < *least {
                    out.push(Faint {
                        fg,
                        bg,
                        ratio: r,
                        least: *least,
                    });
                }
            }
        }
    }
    out
}

/// A spec's colours over those of the theme it builds on.
pub fn palette(spec: &ThemeSpec) -> BTreeMap<String, String> {
    let mut p: BTreeMap<String, String> = base_of(spec)
        .palette
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    p.extend(spec.colors.clone());
    p
}

pub fn contrast_of(spec: &ThemeSpec) -> Vec<Faint> {
    let p = palette(spec);
    contrast(|k| p.get(k).map(String::as_str))
}

fn mix(hex: &str, to: f64, k: f64) -> Option<String> {
    let c = channels(hex)?.map(|v| ((v + (to - v) * k) * 255.0).round() as u8);
    Some(format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]))
}

/// Moves each colour that is too faint towards white or black, whichever gets there, just until it
/// reads. Returns the keys it changed. Surfaces stay as they are; a palette whose surfaces differ
/// too much for one text colour keeps what can't be solved.
pub fn repair(spec: &mut ThemeSpec) -> Vec<&'static str> {
    let mut changed = Vec::new();
    for (fgs, bgs, least) in PAIRS {
        for fg in *fgs {
            // Read again each time: the accent a button label sits on may have just moved.
            let p = palette(spec);
            let Some(from) = p.get(*fg) else { continue };
            let worst = |hex: &str| {
                bgs.iter()
                    .filter_map(|bg| ratio(hex, p.get(*bg)?))
                    .fold(f64::INFINITY, f64::min)
            };
            if worst(from) >= *least {
                continue;
            }
            let best = (1..=25)
                .flat_map(|step| [1.0, 0.0].map(|to| mix(from, to, f64::from(step) * 0.04)))
                .flatten()
                .find(|hex| worst(hex) >= *least);
            if let Some(hex) = best {
                spec.colors.insert((*fg).to_owned(), hex);
                changed.push(*fg);
            }
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(colors: &[(&str, &str)]) -> ThemeSpec {
        let mut s: ThemeSpec =
            serde_json::from_value(serde_json::json!({ "id": "x", "label": "X" })).unwrap();
        s.colors = colors
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        s
    }

    #[test]
    fn finds_and_repairs_faint_text_and_leaves_the_rest() {
        let mut s = spec(&[
            ("faint", "#333333"),
            ("cyan", "#ff88aa"),
            ("onAccent", "#ff99bb"),
        ]);
        let bad = contrast_of(&s);
        assert!(bad.iter().any(|f| f.fg == "faint" && f.bg == "panel"));
        assert!(bad.iter().any(|f| f.fg == "onAccent"));
        let changed = repair(&mut s);
        assert_eq!(changed, ["faint", "onAccent"]);
        assert_eq!(contrast_of(&s), []);
        assert_eq!(s.colors["cyan"], "#ff88aa");
        assert!(repair(&mut s).is_empty());
    }

    #[test]
    fn known_ratios() {
        assert!((ratio("#000000", "#ffffff").unwrap() - 21.0).abs() < 0.01);
        assert_eq!(ratio("rgba(0,0,0,1)", "#ffffff"), None);
    }
}

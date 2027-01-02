//! Pane sizes the user dragged, per layout, kept on this device. They go over the layout's own.

use std::cell::RefCell;
use std::collections::BTreeMap;

use super::layouts::LayoutDef;
use crate::state::storage;

const KEY: &str = "frogg.next.paneSizes";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    List,
    Aside,
    Chat,
}

impl Pane {
    const ALL: [Self; 3] = [Self::List, Self::Aside, Self::Chat];

    fn id(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Aside => "aside",
            Self::Chat => "chat",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::List => "Resize the list",
            Self::Aside => "Resize the changes and terminals pane",
            Self::Chat => "Resize the conversation",
        }
    }

    fn least(self) -> f64 {
        match self {
            Self::List => 200.0,
            Self::Aside => 140.0,
            Self::Chat => 420.0,
        }
    }

    /// Within the pane's least size and `most`; a window too small for both keeps the least.
    pub fn clamp(self, px: f64, most: f64) -> f64 {
        px.min(most).max(self.least()).round()
    }
}

/// Layout id, then pane id.
type Sizes = BTreeMap<String, BTreeMap<String, f64>>;

thread_local! {
    static SIZES: RefCell<Option<Sizes>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut Sizes) -> T) -> T {
    SIZES.with(|s| {
        f(s.borrow_mut()
            .get_or_insert_with(|| storage::get_json(KEY).unwrap_or_default()))
    })
}

fn chosen(l: &LayoutDef, pane: Pane) -> Option<f64> {
    with(|s| s.get(l.id)?.get(pane.id()).copied()).filter(|px| px.is_finite())
}

/// The size a pane has in a layout: the user's, else the layout's.
pub fn shown(l: &LayoutDef, pane: Pane) -> f64 {
    chosen(l, pane).unwrap_or_else(|| {
        f64::from(match pane {
            Pane::List => l.column_w,
            Pane::Aside => l.aside_w,
            Pane::Chat => l.timeline_w,
        })
    })
}

/// Sizes a pane (`None`: as the layout has it). `keep` saves it; a drag saves once, at its end.
pub fn set(l: &LayoutDef, pane: Pane, px: Option<f64>, keep: bool) {
    with(|s| {
        let mine = s.entry(l.id.to_owned()).or_default();
        match px {
            Some(px) => mine.insert(pane.id().to_owned(), px),
            None => mine.remove(pane.id()),
        };
        s.retain(|_, m| !m.is_empty());
    });
    super::apply_layout(l);
    if keep {
        save();
    }
}

pub fn save() {
    with(|s| storage::set_json(KEY, s));
}

/// The CSS variables for a layout's dragged sizes, over the ones it set itself. Capped by the
/// window, which may be smaller than when they were dragged.
pub fn vars(l: &LayoutDef) -> Vec<(&'static str, String)> {
    Pane::ALL
        .into_iter()
        .filter_map(|p| Some((p, p.clamp(chosen(l, p)?, f64::INFINITY))))
        .flat_map(|(p, px)| match p {
            Pane::List => vec![("--side-w", format!("min({px}px, 45vw)"))],
            Pane::Aside => vec![("--aside-w", format!("{px}px"))],
            Pane::Chat => vec![
                ("--tl-w", format!("{px}px")),
                ("--composer-w", format!("{}px", px + 32.0)),
            ],
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_keeps_a_usable_size() {
        assert_eq!(Pane::List.clamp(20.0, 900.0), 200.0);
        assert_eq!(Pane::List.clamp(1200.0, 900.0), 900.0);
        assert_eq!(Pane::Aside.clamp(300.4, 900.0), 300.0);
        // No room for both: the pane's least wins over the main pane's.
        assert_eq!(Pane::Chat.clamp(500.0, 100.0), 420.0);
    }
}

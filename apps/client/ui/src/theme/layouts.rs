//! Layouts: registered, named arrangements of the app's shared panels. A layout only says where
//! each slot goes (tool switcher, sessions list, tool panels, header, timeline, composer, status);
//! the panels themselves are the same components in every layout, so no layout reimplements
//! behaviour. A theme lists the layouts it supports (`Look::layouts`, first is its default); the
//! user picks one per theme in Settings → Appearance. The shell builds its tree from
//! [`Frame::of`], and CSS reads `data-layout`, `data-nav`, `data-sessions`, `data-header` and
//! `data-composer` on `<html>`. Plugins and users add their own as a [`LayoutSpec`]: every
//! combination of its values mounts every required slot, so none can hide part of the app.

use std::collections::BTreeMap;

use super::look::variant;

variant!(
    /// Where the tool switcher lives: an icon rail at the window edge, the head of the sessions
    /// column, a bar along the top, a floating dock at the bottom, or only the command palette
    /// (Ctrl+K, and the column's search box).
    Nav { Rail = "rail", Sidebar = "sidebar", Top = "top", Dock = "dock", Palette = "palette" } default Rail
);
variant!(
    /// Where the sessions list and tool panels sit on wide windows: a column beside the main
    /// pane, a drawer over it opened from the header (focus layouts), or tabs across the top for
    /// the recent sessions with the drawer for everything else.
    SessionsPlace { Column = "column", Overlay = "overlay", Tabs = "tabs" } default Column
);
variant!(
    /// The window edge the rail, the column and the drawer sit at.
    Side { Left = "left", Right = "right" } default Left
);
variant!(
    /// Where the changes / terminals pane sits: beside the conversation or under it.
    AsidePlace { Right = "right", Bottom = "bottom" } default Right
);
variant!(
    /// Panes meet at a hairline, or float as separate cards with a gap between them.
    Surface { Flush = "flush", Islands = "islands" } default Flush
);
variant!(
    /// The session header: a title bar with crumbs and status, a breadcrumb line, or a centred
    /// title with actions at the right.
    Header { Bar = "bar", Breadcrumb = "breadcrumb", Centered = "centered" } default Bar
);
variant!(
    /// The composer: a full-width bar docked to the bottom, a rounded card floating over the
    /// timeline, or flush with the timeline column under a hairline.
    Composer { Docked = "docked", Floating = "floating", Inline = "inline" } default Docked
);
variant!(
    /// Where the usage meters (context, session usage, provider limits) sit: in the session
    /// header or in the composer's bar. Both hosts exist in every layout; this picks the one shown.
    UsagePlace { Composer = "composer", Header = "header" } default Composer
);
variant!(
    /// The shared panels a layout places. Every layout must mount all of `REQUIRED`.
    Slot {
        Nav = "nav",
        Sessions = "sessions",
        Panels = "panels",
        Header = "header",
        Timeline = "timeline",
        Composer = "composer",
        Status = "status",
        Usage = "usage",
        Aside = "aside",
    } default Timeline
);

impl Slot {
    /// Slots no layout may drop: dropping one would hide functionality.
    pub const REQUIRED: &'static [Slot] = &[
        Slot::Nav,
        Slot::Sessions,
        Slot::Panels,
        Slot::Header,
        Slot::Timeline,
        Slot::Composer,
        Slot::Status,
        Slot::Usage,
    ];
}

/// Window widths where the form factor changes (px).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Breakpoints {
    /// Phone below this.
    pub tablet: f64,
    /// At or above this the column docks beside the main pane instead of sliding over it.
    pub docked: f64,
    /// Desktop at or above this.
    pub desktop: f64,
}

impl Breakpoints {
    pub const DEFAULT: Self = Self {
        tablet: 700.0,
        docked: 900.0,
        desktop: 1100.0,
    };
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayoutDef {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub nav: Nav,
    pub sessions: SessionsPlace,
    pub side: Side,
    /// Sessions column width (px).
    pub column_w: u16,
    /// Icon rail width (px) when `nav` is `Rail`.
    pub rail_w: u16,
    /// Timeline column max width including both gutters (px); 0 is fluid.
    pub timeline_w: u16,
    pub gutter: u16,
    pub header: Header,
    pub composer: Composer,
    /// Where the status line goes: its own bar under everything, or the foot of the column.
    pub status_in_column: bool,
    /// A search box (the command palette) heads the column.
    pub column_search: bool,
    /// A second pane with the session's changes or terminals.
    pub aside: bool,
    /// That pane's width, or its height when it is at the bottom (px).
    pub aside_w: u16,
    pub aside_place: AsidePlace,
    pub surface: Surface,
    pub usage: UsagePlace,
    pub breakpoints: Breakpoints,
}

/// The original arrangement: icon rail, tool panel column, main pane, status bar.
pub const CLASSIC: LayoutDef = LayoutDef {
    id: "classic",
    label: "Rail and panel",
    description: "Icon rail, the tool's panel beside the main pane, status bar along the bottom.",
    nav: Nav::Rail,
    sessions: SessionsPlace::Column,
    side: Side::Left,
    column_w: 340,
    rail_w: 58,
    timeline_w: 860,
    gutter: 24,
    header: Header::Bar,
    composer: Composer::Docked,
    status_in_column: false,
    column_search: false,
    aside: false,
    aside_w: 0,
    aside_place: AsidePlace::Right,
    surface: Surface::Flush,
    usage: UsagePlace::Composer,
    breakpoints: Breakpoints::DEFAULT,
};

/// One sidebar holding the tools, recents and host; a centred column with a floating composer.
pub const SIDEBAR: LayoutDef = LayoutDef {
    id: "sidebar",
    label: "Sidebar",
    description: "One sidebar with tools, recent sessions and the host; a centred conversation.",
    nav: Nav::Sidebar,
    sessions: SessionsPlace::Column,
    side: Side::Left,
    column_w: 288,
    rail_w: 0,
    timeline_w: 768,
    gutter: 24,
    header: Header::Centered,
    composer: Composer::Floating,
    status_in_column: true,
    column_search: false,
    aside: false,
    aside_w: 0,
    aside_place: AsidePlace::Right,
    surface: Surface::Flush,
    usage: UsagePlace::Composer,
    breakpoints: Breakpoints::DEFAULT,
};

/// The sidebar layout without the sidebar: it opens as a drawer from the header.
pub const FOCUS: LayoutDef = LayoutDef {
    id: "focus",
    label: "Focus",
    description: "Just the conversation. The sidebar opens over it from the header.",
    sessions: SessionsPlace::Overlay,
    ..SIDEBAR
};

/// A slim icon rail and a session list, a narrow timeline with the composer inline under it.
pub const RAIL: LayoutDef = LayoutDef {
    id: "rail",
    label: "Icon rail",
    description: "Slim icon rail, a session list, and a narrow timeline with an inline composer.",
    nav: Nav::Rail,
    sessions: SessionsPlace::Column,
    side: Side::Left,
    column_w: 248,
    rail_w: 52,
    timeline_w: 736,
    gutter: 28,
    header: Header::Breadcrumb,
    composer: Composer::Inline,
    status_in_column: true,
    column_search: true,
    aside: false,
    aside_w: 0,
    aside_place: AsidePlace::Right,
    surface: Surface::Flush,
    usage: UsagePlace::Header,
    breakpoints: Breakpoints::DEFAULT,
};

/// The rail layout without the rail: tools are reached from the command palette.
pub const PALETTE: LayoutDef = LayoutDef {
    id: "palette",
    label: "Command palette",
    description: "No rail. Switch tools from the command palette (Ctrl+K) or the list's search.",
    nav: Nav::Palette,
    ..RAIL
};

/// Two panes: the conversation and, at the right, the session's changes or terminals; rail and
/// session list at the left.
pub const SPLIT: LayoutDef = LayoutDef {
    id: "split",
    label: "Split",
    description:
        "The conversation beside the session's changes or terminals; rail and list at the left.",
    nav: Nav::Rail,
    sessions: SessionsPlace::Column,
    side: Side::Left,
    column_w: 280,
    rail_w: 58,
    timeline_w: 0,
    gutter: 24,
    header: Header::Breadcrumb,
    composer: Composer::Docked,
    status_in_column: false,
    column_search: false,
    aside: true,
    aside_w: 420,
    aside_place: AsidePlace::Right,
    surface: Surface::Flush,
    usage: UsagePlace::Header,
    // The right pane needs room: below this the window keeps one pane and a drawer.
    breakpoints: Breakpoints {
        tablet: 700.0,
        docked: 1180.0,
        desktop: 1100.0,
    },
};

/// An editor's arrangement: list at the left, the conversation, terminals or changes under it.
pub const WORKBENCH: LayoutDef = LayoutDef {
    id: "workbench",
    label: "Workbench",
    description: "Like a code editor: rail, list, and changes or terminals under the conversation.",
    column_w: 300,
    timeline_w: 860,
    aside_w: 260,
    aside_place: AsidePlace::Bottom,
    breakpoints: Breakpoints::DEFAULT,
    ..SPLIT
};

/// The tools along the top with their names, the list under them.
pub const TOPBAR: LayoutDef = LayoutDef {
    id: "topbar",
    label: "Top bar",
    description: "Tools by name along the top, the list at the left, a wide conversation.",
    nav: Nav::Top,
    column_w: 300,
    rail_w: 0,
    timeline_w: 860,
    header: Header::Breadcrumb,
    usage: UsagePlace::Header,
    ..CLASSIC
};

/// Browser-style session tabs; no column at all.
pub const TABS: LayoutDef = LayoutDef {
    id: "tabs",
    label: "Session tabs",
    description: "Recent sessions as tabs across the top, like a browser. The full list opens over the conversation.",
    nav: Nav::Rail,
    sessions: SessionsPlace::Tabs,
    column_w: 340,
    header: Header::Breadcrumb,
    composer: Composer::Docked,
    usage: UsagePlace::Header,
    ..CLASSIC
};

/// A floating dock of tools under a centred conversation.
pub const DOCK: LayoutDef = LayoutDef {
    id: "dock",
    label: "Dock",
    description:
        "Tools in a floating dock at the bottom, the list in a floating sidebar, a centred conversation.",
    nav: Nav::Dock,
    sessions: SessionsPlace::Overlay,
    column_w: 340,
    status_in_column: true,
    ..SIDEBAR
};

/// Separate cards on a shared background.
pub const ISLANDS: LayoutDef = LayoutDef {
    id: "islands",
    label: "Islands",
    description: "The list and the conversation as separate cards with space around them.",
    surface: Surface::Islands,
    column_w: 300,
    timeline_w: 800,
    header: Header::Centered,
    composer: Composer::Floating,
    status_in_column: true,
    ..CLASSIC
};

/// Everything on the other side.
pub const MIRROR: LayoutDef = LayoutDef {
    id: "mirror",
    label: "Right hand",
    description: "Rail and list at the right, the conversation first.",
    side: Side::Right,
    column_w: 320,
    header: Header::Breadcrumb,
    usage: UsagePlace::Header,
    ..CLASSIC
};

/// A wide list for running many sessions, with the changes beside the conversation.
pub const CONTROL: LayoutDef = LayoutDef {
    id: "control",
    label: "Control room",
    description:
        "For many sessions at once: tools on top, a wide list, and changes beside the conversation.",
    nav: Nav::Top,
    column_w: 420,
    rail_w: 0,
    aside_w: 380,
    breakpoints: Breakpoints {
        tablet: 700.0,
        docked: 1320.0,
        desktop: 1100.0,
    },
    ..SPLIT
};

pub const LAYOUTS: &[&LayoutDef] = &[
    &CLASSIC, &SIDEBAR, &TOPBAR, &TABS, &WORKBENCH, &SPLIT, &CONTROL, &ISLANDS, &DOCK, &MIRROR,
    &RAIL, &FOCUS, &PALETTE,
];

/// Most layouts a user can keep.
pub const MAX_USER_LAYOUTS: usize = 24;

thread_local! {
    /// Layouts added by plugins and the user, with the spec each came from.
    static EXTRA: std::cell::RefCell<Vec<(&'static LayoutDef, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Built-ins, then registered layouts.
pub fn all() -> Vec<&'static LayoutDef> {
    let mut v = LAYOUTS.to_vec();
    EXTRA.with(|e| v.extend(e.borrow().iter().map(|(l, _)| *l)));
    v
}

pub fn find_layout(id: &str) -> Option<&'static LayoutDef> {
    all().into_iter().find(|l| l.id == id)
}

/// A layout as a plugin (`contributes.layouts[]`) or a user writes it. Everything but the id and
/// label is optional and comes from `extends` (a built-in id, default `classic`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LayoutSpec {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<String>,
    /// Placement by name (`nav`, `sessions`, `side`, `header`, `composer`, `usage`, `asidePlace`,
    /// `surface`), switches (`aside`, `columnSearch`, `statusInColumn`) and sizes in px
    /// (`columnWidth`, `railWidth`, `timelineWidth`, `gutter`, `asideWidth`).
    #[serde(flatten)]
    pub values: BTreeMap<String, serde_json::Value>,
}

/// Size keys with the range that keeps every pane usable.
const SIZES: &[(&str, u16, u16)] = &[
    ("columnWidth", 220, 520),
    ("railWidth", 48, 80),
    ("timelineWidth", 560, 1600),
    ("gutter", 12, 64),
    ("asideWidth", 200, 640),
];

/// The layout a spec describes. Unknown names and values are ignored and the base's stand; sizes
/// are held to [`SIZES`] (`timelineWidth` 0 fills the pane).
pub fn from_spec(id: &'static str, spec: &LayoutSpec, leak: fn(&str) -> &'static str) -> LayoutDef {
    let base = spec
        .extends
        .as_deref()
        .and_then(|b| LAYOUTS.iter().find(|l| l.id == b))
        .copied()
        .unwrap_or(&CLASSIC);
    let mut l = *base;
    l.id = id;
    l.label = leak(spec.label.trim());
    l.description = leak(if spec.description.trim().is_empty() {
        base.description
    } else {
        spec.description.trim()
    });
    for (k, v) in &spec.values {
        if let Some(t) = v.as_str() {
            macro_rules! put {
                ($field:ident, $ty:ty) => {
                    if let Some(v) = <$ty>::parse(t) {
                        l.$field = v;
                    }
                };
            }
            match k.as_str() {
                "nav" => put!(nav, Nav),
                "sessions" => put!(sessions, SessionsPlace),
                "side" => put!(side, Side),
                "header" => put!(header, Header),
                "composer" => put!(composer, Composer),
                "usage" => put!(usage, UsagePlace),
                "asidePlace" => put!(aside_place, AsidePlace),
                "surface" => put!(surface, Surface),
                _ => {}
            }
        } else if let Some(on) = v.as_bool() {
            match k.as_str() {
                "aside" => l.aside = on,
                "columnSearch" => l.column_search = on,
                "statusInColumn" => l.status_in_column = on,
                _ => {}
            }
        } else if let (Some(n), Some((_, lo, hi))) =
            (v.as_f64(), SIZES.iter().find(|(name, ..)| name == k))
        {
            let px = n.clamp(f64::from(*lo), f64::from(*hi)) as u16;
            match k.as_str() {
                "columnWidth" => l.column_w = px,
                "railWidth" => l.rail_w = px,
                "timelineWidth" => l.timeline_w = if n == 0.0 { 0 } else { px },
                "gutter" => l.gutter = px,
                "asideWidth" => l.aside_w = px,
                _ => {}
            }
        }
    }
    l.settle();
    l
}

/// `def` as a spec that builds it again over `classic`.
pub fn to_spec(def: &LayoutDef) -> LayoutSpec {
    use serde_json::json;
    let values = [
        ("nav", json!(def.nav.as_str())),
        ("sessions", json!(def.sessions.as_str())),
        ("side", json!(def.side.as_str())),
        ("header", json!(def.header.as_str())),
        ("composer", json!(def.composer.as_str())),
        ("usage", json!(def.usage.as_str())),
        ("asidePlace", json!(def.aside_place.as_str())),
        ("surface", json!(def.surface.as_str())),
        ("aside", json!(def.aside)),
        ("columnSearch", json!(def.column_search)),
        ("statusInColumn", json!(def.status_in_column)),
        ("columnWidth", json!(def.column_w)),
        ("railWidth", json!(def.rail_w)),
        ("timelineWidth", json!(def.timeline_w)),
        ("gutter", json!(def.gutter)),
        ("asideWidth", json!(def.aside_w)),
    ];
    LayoutSpec {
        id: def.id.rsplit('.').next().unwrap_or(def.id).to_owned(),
        label: def.label.to_owned(),
        description: def.description.to_owned(),
        extends: Some(CLASSIC.id.to_owned()),
        // A rail or pane the layout doesn't have has no size to keep.
        values: values
            .into_iter()
            .filter(|(k, v)| *v != json!(0) || *k == "timelineWidth")
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
    }
}

/// Registers a layout under `<owner>.<id>` and returns that id. The same spec again is free; a
/// changed one replaces the old entry (what it leaks is a few hundred bytes).
pub fn register(owner: &str, spec: &LayoutSpec) -> Option<String> {
    use super::themes::{leak, safe_name};
    if !safe_name(owner) || !safe_name(&spec.id) || spec.label.trim().is_empty() {
        return None;
    }
    let id = format!("{owner}.{}", spec.id);
    let key = serde_json::to_string(spec).ok()?;
    if EXTRA.with(|e| e.borrow().iter().any(|(l, k)| l.id == id && *k == key)) {
        return Some(id);
    }
    let def: &'static LayoutDef = Box::leak(Box::new(from_spec(leak(&id), spec, leak)));
    EXTRA.with(|e| {
        let mut e = e.borrow_mut();
        match e.iter_mut().find(|(l, _)| l.id == id) {
            Some(slot) => *slot = (def, key),
            None => e.push((def, key)),
        }
    });
    Some(id)
}

/// Drops registered layouts not in `keep`.
pub fn retain_registered(keep: &[String]) {
    EXTRA.with(|e| {
        e.borrow_mut()
            .retain(|(l, _)| keep.iter().any(|k| k == l.id))
    });
}

impl LayoutDef {
    /// Session rows drop their chrome where the column is meant to recede.
    pub fn quiet_list(&self) -> bool {
        self.column_search || matches!(self.nav, Nav::Sidebar | Nav::Dock)
    }

    /// Settings and other fixed-width pages sit in the middle where no column beside them sets
    /// their left edge, or where the conversation is centred too.
    pub fn centred_pages(&self) -> bool {
        self.header == Header::Centered
            || self.sessions != SessionsPlace::Column
            || self.nav == Nav::Top
    }

    /// Settles what the values leave open: a shown rail or pane has a size, and a pane beside the
    /// conversation only docks in a window that fits list, conversation and pane.
    fn settle(&mut self) {
        if self.nav == Nav::Rail && self.rail_w == 0 {
            self.rail_w = CLASSIC.rail_w;
        }
        if self.aside && self.aside_w == 0 {
            self.aside_w = if self.aside_place == AsidePlace::Bottom {
                WORKBENCH.aside_w
            } else {
                SPLIT.aside_w
            };
        }
        let beside = self.aside && self.aside_place == AsidePlace::Right;
        let column = self.sessions == SessionsPlace::Column;
        let mut need = Breakpoints::DEFAULT.docked;
        if column {
            need = need.max(f64::from(self.column_w) + f64::from(self.rail_w) + 480.0);
        }
        if beside {
            let list = if column { self.column_w } else { 0 };
            need = need.max(f64::from(list + self.rail_w + self.aside_w) + 420.0);
        }
        self.breakpoints = Breakpoints {
            docked: need,
            ..Breakpoints::DEFAULT
        };
    }
}

/// The layout to use for a theme: `chosen` when it exists, else the theme's default. Every theme
/// works with every layout; `offered` only says which come first and which is the default.
pub fn pick(offered: &[&'static str], chosen: Option<&str>) -> &'static LayoutDef {
    chosen
        .and_then(find_layout)
        .or_else(|| offered.first().and_then(|d| find_layout(d)))
        .unwrap_or(&CLASSIC)
}

/// What the shell mounts for a layout on a tablet or desktop window. The shell renders exactly
/// these parts, each of which hosts shared panels; [`Frame::slots`] says which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    /// Icon rail (tool switcher).
    pub rail: bool,
    /// Tools along the top of the window.
    pub top_nav: bool,
    /// Tools in a floating dock over the bottom of the window.
    pub dock: bool,
    /// Recent sessions as tabs over the main pane.
    pub tabs: bool,
    /// Rail, column and drawer at the right.
    pub right: bool,
    /// Column beside the main pane with the active tool's panel (sessions list for Sessions).
    pub column: bool,
    /// The column's head carries the tool switcher (new session, tools) and its foot the host.
    pub column_nav: bool,
    /// Drawer over the main pane holding the column; opened from the header.
    pub drawer: bool,
    /// Status bar along the bottom.
    pub status_bar: bool,
    /// Status in the column's (or drawer's) foot.
    pub status_in_column: bool,
    /// A palette search box heads the column.
    pub column_search: bool,
    /// The command palette lists the tools (always mounted, Ctrl+K).
    pub palette_nav: bool,
    /// Pane with the session's changes / terminals (docked windows only).
    pub aside: bool,
    /// That pane is under the conversation rather than beside it.
    pub aside_bottom: bool,
    /// Which host shows the usage meters; the main pane mounts both.
    pub usage: UsagePlace,
}

impl Frame {
    /// `docked`: the window is wide enough to keep the column beside the main pane; narrower
    /// windows slide it over the main pane as a drawer whatever the layout.
    pub fn of(l: &LayoutDef, docked: bool) -> Self {
        let column = docked && l.sessions == SessionsPlace::Column;
        Self {
            rail: l.nav == Nav::Rail,
            top_nav: l.nav == Nav::Top,
            dock: l.nav == Nav::Dock,
            tabs: l.sessions == SessionsPlace::Tabs,
            right: l.side == Side::Right,
            column,
            column_nav: l.nav == Nav::Sidebar,
            drawer: !column,
            status_bar: !l.status_in_column,
            status_in_column: l.status_in_column,
            column_search: l.column_search,
            palette_nav: true,
            aside: docked && l.aside,
            aside_bottom: l.aside_place == AsidePlace::Bottom,
            usage: l.usage,
        }
    }

    /// The slots this frame mounts. The main pane always hosts the header, timeline and composer
    /// (the chat view).
    pub fn slots(&self) -> Vec<Slot> {
        // The chat view: header, timeline, composer, and the usage host in header or composer.
        let mut out = vec![Slot::Header, Slot::Timeline, Slot::Composer, Slot::Usage];
        if self.aside {
            out.push(Slot::Aside);
        }
        if self.column || self.drawer {
            out.extend([Slot::Sessions, Slot::Panels]);
        }
        if self.rail
            || self.top_nav
            || self.dock
            || ((self.column || self.drawer) && self.column_nav)
            || self.palette_nav
        {
            out.push(Slot::Nav);
        }
        if self.status_bar || ((self.column || self.drawer) && self.status_in_column) {
            out.push(Slot::Status);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layout_mounts_every_required_slot() {
        for l in LAYOUTS {
            for docked in [true, false] {
                let slots = Frame::of(l, docked).slots();
                for s in Slot::REQUIRED {
                    assert!(
                        slots.contains(s),
                        "layout {} (docked {docked}) drops slot {}",
                        l.id,
                        s.as_str()
                    );
                }
            }
        }
    }

    #[test]
    fn split_adds_the_right_pane_only_when_docked() {
        assert!(Frame::of(&SPLIT, true).slots().contains(&Slot::Aside));
        assert!(!Frame::of(&SPLIT, false).aside);
        assert!(!Frame::of(&CLASSIC, true).aside);
    }

    #[test]
    fn layout_ids_unique() {
        for (i, l) in LAYOUTS.iter().enumerate() {
            assert!(LAYOUTS[i + 1..].iter().all(|o| o.id != l.id), "{}", l.id);
        }
    }

    #[test]
    fn pick_falls_back_to_theme_default() {
        let offered = &["sidebar", "focus"];
        assert_eq!(pick(offered, Some("focus")).id, "focus");
        assert_eq!(pick(offered, Some("rail")).id, "rail");
        assert_eq!(pick(offered, Some("gone.layout")).id, "sidebar");
        assert_eq!(pick(offered, None).id, "sidebar");
        assert_eq!(pick(&[], None).id, "classic");
    }

    #[test]
    fn focus_and_palette_drop_their_column_or_rail() {
        let f = Frame::of(&FOCUS, true);
        assert!(!f.column && f.drawer && !f.rail);
        let p = Frame::of(&PALETTE, true);
        assert!(p.column && !p.rail);
        let c = Frame::of(&CLASSIC, true);
        assert!(c.rail && c.column && c.status_bar);
    }

    fn leak(s: &str) -> &'static str {
        Box::leak(s.to_owned().into_boxed_str())
    }

    #[test]
    fn a_spec_takes_valid_values_and_holds_sizes_to_usable_ranges() {
        let spec: LayoutSpec = serde_json::from_str(
            r#"{"id":"x","label":"X","extends":"sidebar","nav":"dock","side":"up","aside":true,
                "columnWidth":9000,"timelineWidth":0,"gutter":1,"nope":3}"#,
        )
        .unwrap();
        let l = from_spec("a.x", &spec, leak);
        assert_eq!((l.nav, l.side), (Nav::Dock, Side::Left));
        assert_eq!(l.composer, Composer::Floating, "from the base");
        assert_eq!((l.column_w, l.timeline_w, l.gutter), (520, 0, 12));
        assert!(l.aside && l.aside_w > 0, "a shown pane has a size");
    }

    #[test]
    fn every_combination_keeps_every_slot_and_a_way_to_the_tools() {
        for nav in Nav::ALL {
            for sessions in SessionsPlace::ALL {
                for status_in_column in [true, false] {
                    let l = LayoutDef {
                        nav: *nav,
                        sessions: *sessions,
                        status_in_column,
                        ..CLASSIC
                    };
                    for docked in [true, false] {
                        let f = Frame::of(&l, docked);
                        let slots = f.slots();
                        assert!(Slot::REQUIRED.iter().all(|s| slots.contains(s)), "{f:?}");
                        assert!(f.column != f.drawer);
                    }
                }
            }
        }
    }

    #[test]
    fn specs_round_trip() {
        for def in LAYOUTS {
            let back = from_spec(def.id, &to_spec(def), leak);
            assert_eq!(
                LayoutDef {
                    breakpoints: def.breakpoints,
                    rail_w: def.rail_w,
                    ..back
                },
                **def
            );
        }
    }

    #[test]
    fn registered_layouts_can_be_picked_and_go_away() {
        let spec = LayoutSpec {
            id: "one".into(),
            label: "One".into(),
            ..Default::default()
        };
        let id = register("acme", &spec).unwrap();
        assert_eq!(pick(&["sidebar"], Some(&id)).label, "One");
        retain_registered(&[]);
        assert_eq!(pick(&["sidebar"], Some(&id)).id, "sidebar");
        assert!(register(
            "acme",
            &LayoutSpec {
                id: "a b".into(),
                ..spec
            }
        )
        .is_none());
    }
}

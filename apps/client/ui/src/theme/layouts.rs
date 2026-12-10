//! Layouts: registered, named arrangements of the app's shared panels. A layout only says where
//! each slot goes (tool switcher, sessions list, tool panels, header, timeline, composer, status);
//! the panels themselves are the same components in every layout, so no layout reimplements
//! behaviour. A theme lists the layouts it supports (`Look::layouts`, first is its default); the
//! user picks one per theme in Settings → Appearance. The shell builds its tree from
//! [`Frame::of`], and CSS reads `data-layout`, `data-nav`, `data-sessions`, `data-header` and
//! `data-composer` on `<html>`.

use super::look::variant;

variant!(
    /// Where the tool switcher lives: an icon rail at the window edge, the head of the sessions
    /// column, or only the command palette (Ctrl+K, and the column's search box).
    Nav { Rail = "rail", Sidebar = "sidebar", Palette = "palette" } default Rail
);
variant!(
    /// Where the sessions list and tool panels sit on wide windows: a column beside the main
    /// pane, or a drawer over it opened from the header (focus layouts).
    SessionsPlace { Column = "column", Overlay = "overlay" } default Column
);
variant!(Side { Left = "left", Right = "right" } default Left);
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
    /// A second pane at the right with the session's changes or terminals.
    pub aside: bool,
    /// Right pane width (px) when `aside`.
    pub aside_w: u16,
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
    usage: UsagePlace::Header,
    // The right pane needs room: below this the window keeps one pane and a drawer.
    breakpoints: Breakpoints {
        tablet: 700.0,
        docked: 1180.0,
        desktop: 1100.0,
    },
};

pub const LAYOUTS: &[&LayoutDef] = &[&CLASSIC, &SIDEBAR, &FOCUS, &RAIL, &PALETTE, &SPLIT];

pub fn find_layout(id: &str) -> Option<&'static LayoutDef> {
    LAYOUTS.iter().copied().find(|l| l.id == id)
}

/// The layout to use for a theme: `chosen` when the theme offers it, else the theme's default.
pub fn pick(offered: &[&'static str], chosen: Option<&str>) -> &'static LayoutDef {
    chosen
        .filter(|c| offered.contains(c))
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
    /// Right pane with the session's changes / terminals (docked windows only).
    pub aside: bool,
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
            column,
            column_nav: l.nav == Nav::Sidebar,
            drawer: !column,
            status_bar: !l.status_in_column,
            status_in_column: l.status_in_column,
            column_search: l.column_search,
            palette_nav: true,
            aside: docked && l.aside,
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
        if self.rail || ((self.column || self.drawer) && self.column_nav) || self.palette_nav {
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
        assert_eq!(pick(offered, Some("rail")).id, "sidebar");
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
}

//! Theme contract v2, the typed half: component variants and the theme's look defaults. A theme
//! picks one value per component; `apply` writes each as a `data-*` attribute on `<html>`, so
//! styling stays in CSS (`:root[data-button="hairline"] .btn …`) and no Rust ever branches on a
//! theme id. Layouts (where the panels go) live in `theme::layouts`. Contract: styles/THEMING.md.

/// Declares a variant enum with its attribute spelling, `ALL`, `parse` and a default.
macro_rules! variant {
    ($(#[$m:meta])* $name:ident { $($v:ident = $s:literal),+ $(,)? } default $d:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($v),+ }
        impl $name {
            pub const ALL: &'static [Self] = &[$(Self::$v),+];
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$v => $s),+ }
            }
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some(Self::$v),)+ _ => None }
            }
        }
        impl Default for $name {
            fn default() -> Self { Self::$d }
        }
    };
}
pub(crate) use variant;

variant!(
    /// Base spacing rhythm (`--sp-1..6`, `--row-h`). The theme's default; the user's density
    /// pref wins when set.
    Density { Compact = "compact", Comfortable = "comfortable", Airy = "airy" } default Comfortable
);
variant!(ButtonVariant { Filled = "filled", Tonal = "tonal", Hairline = "hairline", Ghost = "ghost" } default Filled);
variant!(
    /// Corner shape for buttons, chips, fields and menus.
    Shape { Cut = "cut", Round = "round", Pill = "pill" } default Cut
);
variant!(SelectVariant { Field = "field", Chip = "chip", InlineText = "inline-text" } default Chip);
variant!(
    /// How a select's options read: one line each, or a title over a description.
    SelectMenu { List = "list", Cards = "cards" } default List
);
variant!(MenuStyle { Plain = "plain", Grouped = "grouped", WithHints = "with-hints" } default WithHints);
variant!(CardVariant { Outlined = "outlined", Raised = "raised", Flat = "flat" } default Outlined);
variant!(TabsVariant { Underline = "underline", Pill = "pill", Segmented = "segmented" } default Pill);
variant!(ChipVariant { Outline = "outline", Soft = "soft", Text = "text" } default Soft);
variant!(RowHover { Wash = "wash", Bar = "bar", None = "none" } default Bar);
variant!(MsgUser { Bubble = "bubble", Bar = "bar", Plain = "plain" } default Bar);
variant!(MsgAssistant { Card = "card", Unboxed = "unboxed" } default Unboxed);
variant!(
    /// Whether an assistant reply carries a provider head (name and mark).
    Author { Head = "head", None = "none" } default Head
);
variant!(Prose { Sans = "sans", Serif = "serif" } default Sans);
variant!(ToolRow { Boxed = "boxed", Line = "line", Compact = "compact" } default Boxed);
variant!(
    /// The usage meter's gauges: rings or short bars.
    Meter { Rings = "rings", Bars = "bars" } default Rings
);
variant!(
    /// The session list's look (#217): Clean (v9 baseline: status icon, title over account,
    /// host and project as plain headers) or Tech (boxed rows, chamfers, mono meta).
    SessionList { Clean = "clean", Tech = "tech" } default Clean
);
variant!(
    /// Session list row density (#217): two-line Comfortable rows or one-line Compact rows.
    ListDensity { Comfortable = "comfortable", Compact = "compact" } default Comfortable
);
variant!(
    /// Built-in status icon preset (`--status-icon-*` masks): `bang` = "!" for needs-you,
    /// `diamond` = the boxed diamond. Single icons stay overridable as tokens.
    StatusIcons { Bang = "bang", Diamond = "diamond" } default Bang
);

/// One choice per component; each becomes `data-<attr>` on `<html>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Components {
    pub button: ButtonVariant,
    pub shape: Shape,
    pub select: SelectVariant,
    pub select_menu: SelectMenu,
    pub menu: MenuStyle,
    pub card: CardVariant,
    pub tabs: TabsVariant,
    pub chip: ChipVariant,
    pub row_hover: RowHover,
    pub msg_user: MsgUser,
    pub msg_assistant: MsgAssistant,
    pub author: Author,
    pub prose: Prose,
    pub tool_row: ToolRow,
    pub meter: Meter,
    pub session_list: SessionList,
    pub list_density: ListDensity,
    pub status_icons: StatusIcons,
}

impl Components {
    /// The Bracket look every theme had before contract v2 (Material, Graphite, Blue Tech).
    pub const BRACKET: Self = Self {
        button: ButtonVariant::Filled,
        shape: Shape::Cut,
        select: SelectVariant::Chip,
        select_menu: SelectMenu::List,
        menu: MenuStyle::WithHints,
        card: CardVariant::Outlined,
        tabs: TabsVariant::Pill,
        chip: ChipVariant::Soft,
        row_hover: RowHover::Bar,
        msg_user: MsgUser::Bar,
        msg_assistant: MsgAssistant::Unboxed,
        author: Author::Head,
        prose: Prose::Sans,
        tool_row: ToolRow::Boxed,
        meter: Meter::Rings,
        session_list: SessionList::Clean,
        list_density: ListDensity::Comfortable,
        status_icons: StatusIcons::Bang,
    };

    /// `(attribute, value)` for every component, attribute without the `data-` prefix.
    pub fn attrs(&self) -> [(&'static str, &'static str); 18] {
        [
            ("button", self.button.as_str()),
            ("shape", self.shape.as_str()),
            ("select", self.select.as_str()),
            ("select-menu", self.select_menu.as_str()),
            ("menu", self.menu.as_str()),
            ("card", self.card.as_str()),
            ("tabs", self.tabs.as_str()),
            ("chip", self.chip.as_str()),
            ("row-hover", self.row_hover.as_str()),
            ("msg-user", self.msg_user.as_str()),
            ("msg-assistant", self.msg_assistant.as_str()),
            ("author", self.author.as_str()),
            ("prose", self.prose.as_str()),
            ("tool-row", self.tool_row.as_str()),
            ("meter", self.meter.as_str()),
            ("session-list", self.session_list.as_str()),
            ("list-density", self.list_density.as_str()),
            ("status-icons", self.status_icons.as_str()),
        ]
    }

    /// Sets one component from its attribute name and value (plugin manifests). Returns false,
    /// leaving `self` untouched, for an unknown name or value.
    pub fn set(&mut self, attr: &str, value: &str) -> bool {
        macro_rules! put {
            ($field:ident, $ty:ty) => {
                match <$ty>::parse(value) {
                    Some(v) => {
                        self.$field = v;
                        true
                    }
                    None => false,
                }
            };
        }
        match attr {
            "button" => put!(button, ButtonVariant),
            "shape" => put!(shape, Shape),
            "select" => put!(select, SelectVariant),
            "select-menu" | "selectMenu" => put!(select_menu, SelectMenu),
            "menu" => put!(menu, MenuStyle),
            "card" => put!(card, CardVariant),
            "tabs" => put!(tabs, TabsVariant),
            "chip" => put!(chip, ChipVariant),
            "row-hover" | "rowHover" => put!(row_hover, RowHover),
            "msg-user" | "msgUser" => put!(msg_user, MsgUser),
            "msg-assistant" | "msgAssistant" => put!(msg_assistant, MsgAssistant),
            "author" => put!(author, Author),
            "prose" => put!(prose, Prose),
            "tool-row" | "toolRow" => put!(tool_row, ToolRow),
            "meter" => put!(meter, Meter),
            "session-list" | "sessionList" => put!(session_list, SessionList),
            "list-density" | "listDensity" => put!(list_density, ListDensity),
            "status-icons" | "statusIcons" => put!(status_icons, StatusIcons),
            _ => false,
        }
    }
}

impl Default for Components {
    fn default() -> Self {
        Self::BRACKET
    }
}

/// A theme's structural choices: component variants, base density, and the layouts it offers
/// (registered ids from `theme::layouts`; the first is the default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub components: Components,
    pub density: Density,
    pub layouts: &'static [&'static str],
}

impl Look {
    pub const BRACKET: Self = Self {
        components: Components::BRACKET,
        density: Density::Comfortable,
        layouts: &[
            super::layouts::CLASSIC.id,
            super::layouts::SPLIT.id,
            super::layouts::RAIL.id,
            super::layouts::FOCUS.id,
        ],
    };

    pub fn default_layout(&self) -> &'static str {
        self.layouts
            .first()
            .copied()
            .unwrap_or(super::layouts::CLASSIC.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variants_round_trip() {
        for v in ButtonVariant::ALL {
            assert_eq!(ButtonVariant::parse(v.as_str()), Some(*v));
        }
        for v in ToolRow::ALL {
            assert_eq!(ToolRow::parse(v.as_str()), Some(*v));
        }
        assert_eq!(Shape::parse("blob"), None);
        assert_eq!(SessionList::default(), SessionList::Clean);
        assert_eq!(StatusIcons::default(), StatusIcons::Bang);
    }

    #[test]
    fn set_validates() {
        let mut c = Components::BRACKET;
        assert!(c.set("button", "hairline"));
        assert_eq!(c.button, ButtonVariant::Hairline);
        assert!(c.set("msgUser", "bubble"));
        assert_eq!(c.msg_user, MsgUser::Bubble);
        assert!(!c.set("button", "neon"));
        assert!(!c.set("nope", "filled"));
        assert_eq!(c.button, ButtonVariant::Hairline);
    }

    #[test]
    fn attrs_are_unique() {
        let a = Components::BRACKET.attrs();
        for (i, (k, _)) in a.iter().enumerate() {
            assert!(a[i + 1..].iter().all(|(o, _)| o != k), "{k} twice");
        }
    }
}

//! Themes (apps/ui-next/src/theme/themes.ts, extended): named palettes, per-token colour
//! overrides, the derived colours computed from the palette unless a theme pins them, plus the
//! non-colour tokens (shape, type, depth, motion) and optional raw CSS. Built-ins are `const`;
//! plugin themes are registered at runtime (`register`). Contract: styles/THEMING.md.

use std::collections::BTreeMap;

use super::look::{
    self, Author, ButtonVariant, CardVariant, ChipVariant, Components, Density, Look, MenuStyle,
    Meter, MsgAssistant, MsgUser, Prose, RowHover, SelectMenu, SelectVariant, Shape, TabsVariant,
    ToolRow,
};

pub type Pairs = &'static [(&'static str, &'static str)];

pub struct ThemeDef {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    /// "dark" or "light".
    pub scheme: &'static str,
    /// Palette keys (camelCase, as in themes.ts) plus any pinned derived tokens.
    pub palette: Pairs,
    pub label_tint: Option<Pairs>,
    pub syntax: Pairs,
    pub terminal: Pairs,
    /// Non-colour tokens over the base defaults in styles/theme.css: CSS custom property names
    /// without `--` (`r-card`, `font-body`, `glow`, …), plus `corners` (`cut` | `round`) and
    /// `ornaments` (`on` | `off`), which become `data-corners` / `data-ornaments` on `<html>`.
    pub tokens: Pairs,
    /// Raw CSS injected after the base styles while this theme is active. Scope rules to
    /// `:root[data-theme="<id>"]`.
    pub css: &'static str,
    /// The theme's peer-message bubble (a message from another agent): every key in
    /// [`PEER_TOKENS`], written like `tokens`. Defaults live in styles/theme.css.
    pub peer: Pairs,
    /// Component variants, base density and the layouts the theme offers (contract v2).
    pub look: Look,
}

const LABEL_TINT: Pairs = &[
    ("violet", "#a392d5"),
    ("sky", "#6aa6ce"),
    ("emerald", "#6cae96"),
    ("orange", "#cc8f64"),
    ("pink", "#d87da3"),
    ("indigo", "#9299d5"),
    ("teal", "#6cacab"),
    ("red", "#d88381"),
    ("amber", "#b29d64"),
    ("blue", "#7ba1d5"),
];

/// Material 3 structure over the Bracket defaults: pill controls, segmented tabs, raised cards,
/// outlined assist chips and a wash state layer on rows. Primary actions stay filled.
const MATERIAL_LOOK: Look = Look {
    components: Components {
        shape: Shape::Pill,
        card: CardVariant::Raised,
        tabs: TabsVariant::Segmented,
        chip: ChipVariant::Outline,
        row_hover: RowHover::Wash,
        ..Components::BRACKET
    },
    ..Look::BRACKET
};

/// Graphite is the quiet Bracket: cut shapes kept, but hairline buttons and outline chips,
/// underline tabs, compact tool rows and a compact rhythm.
const GRAPHITE_LOOK: Look = Look {
    components: Components {
        button: ButtonVariant::Hairline,
        tabs: TabsVariant::Underline,
        chip: ChipVariant::Outline,
        tool_row: ToolRow::Compact,
        ..Components::BRACKET
    },
    density: Density::Compact,
    ..Look::BRACKET
};

/// Blue Tech is the Bracket HUD itself: cut shapes, filled gradient buttons, boxed tools and
/// author heads stay; model options read as titled cards, like a HUD readout.
const BLUE_TECH_LOOK: Look = Look {
    components: Components {
        select_menu: SelectMenu::Cards,
        session_list: look::SessionList::Tech,
        ..Components::BRACKET
    },
    ..Look::BRACKET
};

/// The peer-message bubble standard: every built-in theme sets each of these.
pub const PEER_TOKENS: &[&str] = &[
    "peer-bubble-bg",
    "peer-bubble-fg",
    "peer-name",
    "peer-avatar-bg",
    "peer-avatar-fg",
    "peer-bubble-radius",
    "peer-bubble-border",
];

pub const GRAPHITE: ThemeDef = ThemeDef {
    id: "graphite",
    label: "High Tech",
    description: "Bracket shapes on neutral graphite with a calm blue accent.",
    scheme: "dark",
    palette: &[
        ("bg", "#16181b"),
        ("bg2", "#1a1d20"),
        ("panel", "#1d2024"),
        ("raise", "#25292d"),
        ("text", "#eceff1"),
        ("muted", "#a3abb2"),
        ("faint", "#879098"),
        ("cyan", "#82aaff"),
        ("cyan2", "#b0c9ff"),
        ("deep", "#3f5fa8"),
        ("mint", "#8fcf96"),
        ("violet", "#c3a6ef"),
        ("amber", "#ffcb6b"),
        ("coral", "#f07178"),
        ("onAccent", "#0f1a2e"),
        ("onWarn", "#1f1600"),
        ("addText", "#c2e6c6"),
        ("delText", "#ffc4c8"),
        ("ink", "#ffffff"),
        ("shadow", "#000000"),
        ("line", "rgba(255,255,255,0.07)"),
        ("line2", "rgba(255,255,255,0.14)"),
        ("scrim", "rgba(10,11,13,0.6)"),
    ],
    label_tint: None,
    syntax: &[
        ("keyword", "#c792ea"),
        ("comment", "#6c757d"),
        ("string", "#c3e88d"),
        ("number", "#f78c6c"),
        ("literal", "#f78c6c"),
        ("function", "#82aaff"),
        ("definition", "#82aaff"),
        ("class", "#ffcb6b"),
        ("type", "#ffcb6b"),
        ("tag", "#f07178"),
        ("attribute", "#c792ea"),
        ("property", "#b2ccd6"),
        ("variable", "#eceff1"),
        ("operator", "#89ddff"),
        ("punctuation", "#a3abb2"),
        ("regexp", "#89ddff"),
        ("escape", "#f78c6c"),
        ("meta", "#6c757d"),
        ("heading", "#82aaff"),
        ("link", "#80cbc4"),
    ],
    terminal: &[
        ("black", "#1d2024"),
        ("blue", "#82aaff"),
        ("white", "#d5dade"),
        ("brightRed", "#ff9aa0"),
        ("brightGreen", "#c3e88d"),
        ("brightYellow", "#ffd98e"),
        ("brightBlue", "#a8c4ff"),
        ("brightMagenta", "#d6b8f5"),
        ("brightWhite", "#ffffff"),
    ],
    tokens: &[],
    css: "",
    peer: &[
        ("peer-bubble-bg", "var(--raise)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--violet)"),
        (
            "peer-avatar-bg",
            "color-mix(in srgb, var(--violet) 16%, transparent)",
        ),
        ("peer-avatar-fg", "var(--violet)"),
        ("peer-bubble-radius", "var(--r-card)"),
        ("peer-bubble-border", "2px solid var(--violet)"),
    ],
    look: GRAPHITE_LOOK,
};

pub const GRAPHITE_LIGHT: ThemeDef = ThemeDef {
    id: "graphite-light",
    label: "High Tech Light",
    description: "Bracket shapes on light paper surfaces, the same calm blue accent.",
    scheme: "light",
    palette: &[
        ("bg", "#f5f6f8"),
        ("bg2", "#eceef2"),
        ("panel", "#ffffff"),
        ("raise", "#e9ecf0"),
        ("text", "#1a1f26"),
        ("muted", "#4a535e"),
        ("faint", "#5f6873"),
        ("cyan", "#2557c2"),
        ("cyan2", "#1d4aa6"),
        ("deep", "#173a85"),
        ("mint", "#1b7a3a"),
        ("violet", "#6a3fc0"),
        ("amber", "#8a5800"),
        ("coral", "#c0283a"),
        ("onAccent", "#ffffff"),
        ("onWarn", "#ffffff"),
        ("addText", "#18652f"),
        ("delText", "#a01f2e"),
        ("ink", "#0b1220"),
        ("shadow", "#3a4556"),
        ("line", "rgba(11,18,32,0.11)"),
        ("line2", "rgba(11,18,32,0.2)"),
        ("wash", "rgba(11,18,32,0.03)"),
        ("wash2", "rgba(11,18,32,0.05)"),
        ("wash3", "rgba(11,18,32,0.09)"),
        ("scrim", "rgba(26,31,38,0.32)"),
    ],
    label_tint: Some(&[
        ("violet", "#6a4fb0"),
        ("sky", "#1f6a9a"),
        ("emerald", "#1e7356"),
        ("orange", "#9a5413"),
        ("pink", "#a8336b"),
        ("indigo", "#4650a8"),
        ("teal", "#17706e"),
        ("red", "#a8343a"),
        ("amber", "#7a6100"),
        ("blue", "#2f5ea8"),
    ]),
    syntax: &[
        ("keyword", "#7a3cb8"),
        ("comment", "#5f6873"),
        ("string", "#1b6b33"),
        ("number", "#9a4a00"),
        ("literal", "#9a4a00"),
        ("function", "#2050b0"),
        ("definition", "#2050b0"),
        ("class", "#8a5800"),
        ("type", "#8a5800"),
        ("tag", "#b0263a"),
        ("attribute", "#7a3cb8"),
        ("property", "#265f80"),
        ("variable", "#1a1f26"),
        ("operator", "#0b6a80"),
        ("punctuation", "#4a535e"),
        ("regexp", "#0b6a80"),
        ("escape", "#9a4a00"),
        ("meta", "#5f6873"),
        ("heading", "#2050b0"),
        ("link", "#1d6f6a"),
    ],
    terminal: &[
        ("black", "#1a1f26"),
        ("blue", "#2557c2"),
        ("white", "#5f6873"),
        ("brightRed", "#a01f2e"),
        ("brightGreen", "#18652f"),
        ("brightYellow", "#7a4e00"),
        ("brightBlue", "#1d4aa6"),
        ("brightMagenta", "#5a32a8"),
        ("brightWhite", "#4a535e"),
    ],
    tokens: &[],
    css: "",
    peer: &[
        ("peer-bubble-bg", "var(--raise)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--violet)"),
        (
            "peer-avatar-bg",
            "color-mix(in srgb, var(--violet) 16%, transparent)",
        ),
        ("peer-avatar-fg", "var(--violet)"),
        ("peer-bubble-radius", "var(--r-card)"),
        ("peer-bubble-border", "2px solid var(--violet)"),
    ],
    look: GRAPHITE_LOOK,
};

/// Shape, type and depth of the Material themes: rounded, flat, no glow or gradients.
macro_rules! material_tokens {
    ($container:expr, $on_container:expr) => {
        &[
            ("corners", "round"),
            ("ornaments", "off"),
            ("r-sm", "6px"),
            ("r-md", "8px"),
            ("r-card", "12px"),
            ("r-menu", "8px"),
            ("r-button", "999px"),
            ("r-field", "8px"),
            ("r-chip", "6px"),
            ("r-row", "8px"),
            ("r-cut", "12px"),
            ("glow", "0"),
            ("accent-container", $container),
            ("on-accent-container", $on_container),
            ("accent-fill", "var(--cyan)"),
            ("accent-bar", "var(--cyan)"),
            ("accent-soft", "var(--accent-container)"),
            ("banner-wash", "linear-gradient(transparent, transparent)"),
            ("elev-1", "0 1px 2px color-mix(in srgb, var(--shadow) 30%, transparent)"),
            (
                "elev-2",
                "0 1px 2px color-mix(in srgb, var(--shadow) 30%, transparent), 0 2px 6px 2px color-mix(in srgb, var(--shadow) 15%, transparent)",
            ),
            (
                "elev-3",
                "0 4px 8px 3px color-mix(in srgb, var(--shadow) 15%, transparent), 0 1px 3px color-mix(in srgb, var(--shadow) 30%, transparent)",
            ),
            ("elev-drop-1", "drop-shadow(0 1px 2px color-mix(in srgb, var(--shadow) 30%, transparent))"),
            ("elev-drop-2", "drop-shadow(0 2px 6px color-mix(in srgb, var(--shadow) 25%, transparent))"),
            ("elev-drop-3", "drop-shadow(0 4px 10px color-mix(in srgb, var(--shadow) 28%, transparent))"),
            (
                "font-body",
                "\"Inter\", Roboto, system-ui, -apple-system, \"Segoe UI\", sans-serif",
            ),
            ("font-display", "var(--font-body)"),
            ("font-label", "var(--font-body)"),
            ("fw-display", "500"),
            ("label-transform", "none"),
            ("label-tracking", "0.1px"),
            ("label-size", "11.5px"),
            ("label-weight", "500"),
            // Motion (M3): standard and emphasized curves; short, calm durations.
            ("ease", "cubic-bezier(0.2, 0, 0, 1)"),
            ("ease-out", "cubic-bezier(0.3, 0, 1, 1)"),
            ("ease-std", "cubic-bezier(0.2, 0, 0, 1)"),
            ("ease-enter", "cubic-bezier(0.05, 0.7, 0.1, 1)"),
            ("ease-exit", "cubic-bezier(0.3, 0, 0.8, 0.15)"),
            ("dur-short", "120ms"),
            ("dur-medium", "220ms"),
            ("dur-long", "320ms"),
            ("dur-enter", "220ms"),
            ("dur-exit", "150ms"),
            ("dur-sheet-in", "320ms"),
            ("dur-glide", "250ms"),
            ("dur-ripple", "450ms"),
            ("dur-flash", "900ms"),
        ]
    };
}

const MATERIAL_TOKENS: Pairs = material_tokens!("#004f58", "#a2eef8");
const MATERIAL_LIGHT_TOKENS: Pairs = material_tokens!("#c4f2f7", "#002f34");

/// Material details the tokens alone don't cover: solid selection markers and no accent
/// stripes on buttons.
const MATERIAL_CSS: &str = r#"
/* Selection reads as a tonal accent container, not a stripe or glow. */
:root[data-theme^="material"] .btn-bar .btn-stripe { display: none; }
:root[data-theme^="material"] .btn-outline { box-shadow: inset 0 0 0 var(--bw) var(--line2); }
:root[data-theme^="material"] .btn-tint { --cut-bg: var(--accent-container); color: var(--on-accent-container); }
:root[data-theme^="material"] .seg-pill { box-shadow: none; border-radius: var(--r-chip); background: var(--accent-container); }
:root[data-theme^="material"] .seg-opt.on { color: var(--on-accent-container); }
:root[data-theme^="material"] .ri.on, :root[data-theme^="material"] .ri-press:hover .ri.on { color: var(--on-accent-container); }
:root[data-theme^="material"] .ri.on .ri-label { color: var(--on-accent-container); }
:root[data-theme^="material"] .rail-glide { width: 3px; border-radius: 0 3px 3px 0; }
:root[data-theme^="material"] .sheet.phone { box-shadow: var(--elev-3); }
/* The running-work strip hangs off the header: square top, rounded bottom. */
:root[data-theme^="material"] .subwork { --cut-r: 0 0 var(--r-card) var(--r-card); border-radius: 0 0 var(--r-card) var(--r-card); }
/* State layers: hover 8%, press 12% of the content colour, over whatever fill a control has. */
:root[data-theme^="material"] .btn { overflow: hidden; }
:root[data-theme^="material"] .btn:not(.cut-stroke)::after {
  content: ""; position: absolute; inset: 0; z-index: -1; border-radius: inherit;
  background: currentColor; opacity: 0; pointer-events: none;
  transition: opacity calc(var(--dur-short) * var(--motion)) var(--ease);
}
:root[data-theme^="material"] .btn:not(.cut-stroke):hover::after { opacity: 0.08; }
:root[data-theme^="material"] .btn:not(.cut-stroke):active::after {
  opacity: 0.12;
  animation: m3-press calc(var(--dur-ripple) * var(--motion)) var(--ease-enter) both;
}
:root[data-theme^="material"] .btn:active { transform: scale(0.98); }
:root[data-theme^="material"] .btn {
  transition: transform calc(var(--dur-short) * var(--motion)) var(--ease);
}
@keyframes m3-press {
  from { clip-path: circle(0% at 50% 50%); }
  to { clip-path: circle(75% at 50% 50%); }
}
/* Focus: a 2px accent ring with a gap, never a glow. */
:root[data-theme^="material"] button:focus-visible,
:root[data-theme^="material"] .btn:focus-visible {
  outline: none;
  box-shadow: 0 0 0 2px var(--bg), 0 0 0 4px var(--cyan);
}
"#;

/// Material 3–style, restrained: neutral greys, one cyan accent, calm status colours.
pub const MATERIAL: ThemeDef = ThemeDef {
    id: "material",
    label: "Material",
    description: "Rounded, flat and quiet: neutral greys with one clear cyan accent.",
    scheme: "dark",
    palette: &[
        ("bg", "#111317"),
        ("bg2", "#15171b"),
        ("panel", "#1a1c21"),
        ("raise", "#212329"),
        ("text", "#e3e4e8"),
        ("muted", "#a8acb4"),
        ("faint", "#858a93"),
        ("cyan", "#4fc8d8"),
        ("cyan2", "#8ee3ee"),
        ("deep", "#004f58"),
        ("mint", "#86c09c"),
        ("violet", "#b4abd6"),
        ("amber", "#d9b36e"),
        ("coral", "#eb9a93"),
        ("onAccent", "#00363d"),
        ("onWarn", "#2e2000"),
        ("addText", "#bfe0c8"),
        ("delText", "#f3c6c3"),
        ("ink", "#ffffff"),
        ("shadow", "#000000"),
        ("line", "#2c2f35"),
        ("line2", "#42464e"),
        ("wash", "rgba(227,228,232,0.04)"),
        ("wash2", "rgba(227,228,232,0.08)"),
        ("wash3", "rgba(227,228,232,0.12)"),
        ("scrim", "rgba(0,0,0,0.5)"),
        ("cyanWash", "rgba(79,200,216,0.08)"),
        ("cyanWash2", "rgba(79,200,216,0.12)"),
        ("cyanWash3", "rgba(79,200,216,0.2)"),
    ],
    label_tint: None,
    syntax: &[
        ("keyword", "#c2a5e6"),
        ("comment", "#7c8088"),
        ("string", "#a8d4a2"),
        ("number", "#e3a679"),
        ("literal", "#e3a679"),
        ("function", "#94b4e8"),
        ("definition", "#94b4e8"),
        ("class", "#dfc07a"),
        ("type", "#dfc07a"),
        ("tag", "#e8918c"),
        ("attribute", "#c2a5e6"),
        ("property", "#b3c7d4"),
        ("variable", "#e4e5e8"),
        ("operator", "#8fc8d8"),
        ("punctuation", "#aaadb3"),
        ("regexp", "#8fc8d8"),
        ("escape", "#e3a679"),
        ("meta", "#7c8088"),
        ("heading", "#94b4e8"),
        ("link", "#88c2bc"),
    ],
    terminal: &[
        ("black", "#1c1d21"),
        ("blue", "#94b4e8"),
        ("white", "#d6d8dc"),
        ("brightRed", "#f0a9a5"),
        ("brightGreen", "#a8d4a2"),
        ("brightYellow", "#ead08f"),
        ("brightBlue", "#b5cbf0"),
        ("brightMagenta", "#d2bfee"),
        ("brightWhite", "#ffffff"),
    ],
    tokens: MATERIAL_TOKENS,
    css: MATERIAL_CSS,
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--cyan2)"),
        ("peer-avatar-bg", "var(--accent-container)"),
        ("peer-avatar-fg", "var(--on-accent-container)"),
        ("peer-bubble-radius", "4px 16px 16px 16px"),
        ("peer-bubble-border", "0"),
    ],
    look: MATERIAL_LOOK,
};

pub const MATERIAL_LIGHT: ThemeDef = ThemeDef {
    id: "material-light",
    label: "Material Light",
    description: "Material on light surfaces: the same shapes and cyan accent.",
    scheme: "light",
    palette: &[
        ("bg", "#f3f4f6"),
        ("bg2", "#f8f9fa"),
        ("panel", "#ffffff"),
        ("raise", "#eef0f3"),
        ("text", "#1b1d21"),
        ("muted", "#4f545c"),
        ("faint", "#686d76"),
        ("cyan", "#007a85"),
        ("cyan2", "#00626b"),
        ("deep", "#002f34"),
        ("mint", "#2f7a4f"),
        ("violet", "#5d5296"),
        ("amber", "#8a5d00"),
        ("coral", "#b3352d"),
        ("onAccent", "#ffffff"),
        ("onWarn", "#ffffff"),
        ("addText", "#1f6037"),
        ("delText", "#952c25"),
        ("ink", "#111317"),
        ("shadow", "#1b1d21"),
        ("line", "#dde0e5"),
        ("line2", "#b8bdc5"),
        ("wash", "rgba(27,29,33,0.04)"),
        ("wash2", "rgba(27,29,33,0.08)"),
        ("wash3", "rgba(27,29,33,0.12)"),
        ("scrim", "rgba(20,22,26,0.32)"),
        ("cyanWash", "rgba(0,122,133,0.08)"),
        ("cyanWash2", "rgba(0,122,133,0.12)"),
        ("cyanWash3", "rgba(0,122,133,0.2)"),
    ],
    label_tint: GRAPHITE_LIGHT.label_tint,
    syntax: GRAPHITE_LIGHT.syntax,
    terminal: GRAPHITE_LIGHT.terminal,
    tokens: MATERIAL_LIGHT_TOKENS,
    css: MATERIAL_CSS,
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--cyan)"),
        ("peer-avatar-bg", "var(--accent-container)"),
        ("peer-avatar-fg", "var(--on-accent-container)"),
        ("peer-bubble-radius", "4px 16px 16px 16px"),
        ("peer-bubble-border", "0"),
    ],
    look: MATERIAL_LOOK,
};

pub const BLUE_TECH: ThemeDef = ThemeDef {
    id: "blue-tech",
    label: "Blue Tech",
    description: "The original deep-teal Bracket look with cyan glow.",
    scheme: "dark",
    palette: &[
        ("bg", "#080b0d"),
        ("bg2", "#0c1114"),
        ("panel", "#0e1418"),
        ("raise", "#131b20"),
        ("text", "#f2f6f7"),
        ("muted", "#9aa6a9"),
        ("faint", "#788487"),
        ("cyan", "#25b5c8"),
        ("cyan2", "#7fd9e6"),
        ("deep", "#045b9d"),
        ("mint", "#3fcf8e"),
        ("violet", "#8b7cf6"),
        ("amber", "#f5b84a"),
        ("coral", "#ff6b6b"),
        ("onAccent", "#04161a"),
        ("onWarn", "#1a1204"),
        ("addText", "#a6ecc8"),
        ("delText", "#ffb3b3"),
        ("ink", "#ffffff"),
        ("shadow", "#000000"),
        ("line", "rgba(255,255,255,0.08)"),
        ("line2", "rgba(255,255,255,0.16)"),
        ("wash", "rgba(255,255,255,0.03)"),
        ("wash2", "rgba(255,255,255,0.05)"),
        ("wash3", "rgba(255,255,255,0.1)"),
        ("scrim", "rgba(4,8,10,0.6)"),
        ("coralWash", "rgba(255,107,107,0.08)"),
        ("cyanWash", "rgba(37,181,200,0.1)"),
        ("cyanWash2", "rgba(37,181,200,0.18)"),
        ("cyanWash3", "rgba(37,181,200,0.28)"),
        ("cyanDim", "#1e9aab"),
        ("mintDim", "#33b47a"),
    ],
    label_tint: None,
    syntax: &[
        ("keyword", "#8b7cf6"),
        ("comment", "#5f6b6e"),
        ("string", "#7fe3b2"),
        ("number", "#f5b84a"),
        ("literal", "#f5b84a"),
        ("function", "#7fd9e6"),
        ("definition", "#7fd9e6"),
        ("class", "#ffcf7a"),
        ("type", "#b1a6fa"),
        ("tag", "#7fd9e6"),
        ("attribute", "#f5b84a"),
        ("property", "#c9e6ea"),
        ("variable", "#f2f6f7"),
        ("operator", "#9aa6a9"),
        ("punctuation", "#9aa6a9"),
        ("regexp", "#7fe3b2"),
        ("escape", "#f5b84a"),
        ("meta", "#5f6b6e"),
        ("heading", "#7fd9e6"),
        ("link", "#25b5c8"),
    ],
    terminal: &[
        ("black", "#0c1114"),
        ("blue", "#4aa3df"),
        ("white", "#d6dee0"),
        ("brightRed", "#ff8f8f"),
        ("brightGreen", "#7fe3b2"),
        ("brightYellow", "#ffd27a"),
        ("brightBlue", "#7fc0ef"),
        ("brightMagenta", "#b1a6fa"),
        ("brightWhite", "#ffffff"),
    ],
    tokens: &[],
    css: "",
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--cyan)"),
        ("peer-avatar-bg", "var(--cyan-wash2)"),
        ("peer-avatar-fg", "var(--cyan2)"),
        ("peer-bubble-radius", "0px"),
        ("peer-bubble-border", "var(--bw) solid var(--line2)"),
    ],
    look: BLUE_TECH_LOOK,
};

/// Shape, type and depth shared by Clean and Claude: rounded, flat, no glow, no gradients,
/// sentence-case labels. Radii and elevation differ per family.
macro_rules! soft_tokens {
    ($r:expr, $card:expr, $chip:expr, $container:expr, $on_container:expr, $e1:expr, $e2:expr, $e3:expr) => {
        &[
            ("corners", "round"),
            ("ornaments", "off"),
            ("r-sm", "4px"),
            ("r-md", $r),
            ("r-card", $card),
            ("r-menu", $card),
            ("r-button", $r),
            ("r-field", $r),
            ("r-chip", $chip),
            ("r-row", $r),
            ("r-cut", $r),
            ("glow", "0"),
            ("accent-container", $container),
            ("on-accent-container", $on_container),
            ("accent-fill", "var(--cyan)"),
            ("accent-bar", "var(--cyan)"),
            ("accent-soft", "var(--accent-container)"),
            ("banner-wash", "linear-gradient(transparent, transparent)"),
            ("elev-1", $e1),
            ("elev-2", $e2),
            ("elev-3", $e3),
            (
                "elev-drop-1",
                "drop-shadow(0 1px 2px color-mix(in srgb, var(--shadow) 12%, transparent))",
            ),
            (
                "elev-drop-2",
                "drop-shadow(0 4px 12px color-mix(in srgb, var(--shadow) 14%, transparent))",
            ),
            (
                "elev-drop-3",
                "drop-shadow(0 8px 24px color-mix(in srgb, var(--shadow) 18%, transparent))",
            ),
            (
                "font-body",
                "\"Inter\", system-ui, -apple-system, \"Segoe UI\", Roboto, sans-serif",
            ),
            ("font-display", "var(--font-body)"),
            ("font-label", "var(--font-body)"),
            ("fw-display", "600"),
            ("fw-strong", "600"),
            ("label-transform", "none"),
            ("label-tracking", "0px"),
            ("label-size", "12px"),
            ("label-weight", "500"),
            ("ease", "cubic-bezier(0.2, 0, 0, 1)"),
            ("ease-std", "cubic-bezier(0.2, 0, 0, 1)"),
            ("dur-short", "100ms"),
            ("dur-medium", "180ms"),
            ("dur-enter", "160ms"),
            ("dur-exit", "120ms"),
            ("dur-glide", "200ms"),
        ]
    };
}

const CLEAN_FLAT: &str = "none";
const CLEAN_MENU: &str =
    "0 4px 16px color-mix(in srgb, var(--shadow) 10%, transparent), 0 0 0 1px var(--line)";
const CLEAN_TOKENS: Pairs =
    soft_tokens!("6px", "8px", "4px", "#232323", "#ededed", CLEAN_FLAT, CLEAN_FLAT, CLEAN_MENU);
const CLEAN_LIGHT_TOKENS: Pairs =
    soft_tokens!("6px", "8px", "4px", "#f0f0f0", "#111111", CLEAN_FLAT, CLEAN_FLAT, CLEAN_MENU);

/// Clean details: monochrome selection, hairlines only, no stripes.
const CLEAN_CSS: &str = r#"
:root[data-theme^="clean"] { --r-menu: 9px; --r-row: 6px; --r-field: 7px; --model-menu-w: 280px; }
:root[data-theme^="clean"] .btn-bar .btn-stripe { display: none; }
:root[data-theme^="clean"] .btn-outline { box-shadow: inset 0 0 0 var(--bw) var(--line2); }
:root[data-theme^="clean"] .btn-tint { --cut-bg: var(--accent-container); color: var(--on-accent-container); }
:root[data-theme^="clean"] .seg-pill { box-shadow: 0 0 0 var(--bw) var(--line2); border-radius: var(--r-chip); background: var(--panel); }
:root[data-theme^="clean"] .seg-opt.on { color: var(--text); }
:root[data-theme^="clean"] .ri.on, :root[data-theme^="clean"] .ri.on .ri-label { color: var(--text); }
:root[data-theme^="clean"] .rail-glide { width: 2px; border-radius: 0 2px 2px 0; }
:root[data-theme^="clean"] .composer-box:focus-within { --cut-line: var(--faint); }
:root[data-theme^="clean"] button:focus-visible,
:root[data-theme^="clean"] .btn:focus-visible { outline: none; box-shadow: 0 0 0 2px var(--bg), 0 0 0 3px var(--text); }
"#;

/// Clean structure: hairline controls, grouped menus, unboxed messages, tool calls as lines;
/// an icon rail or a palette-only layout.
const CLEAN_LOOK: Look = Look {
    components: Components {
        button: ButtonVariant::Hairline,
        shape: Shape::Round,
        select: SelectVariant::InlineText,
        select_menu: SelectMenu::List,
        menu: MenuStyle::Grouped,
        card: CardVariant::Outlined,
        tabs: TabsVariant::Underline,
        chip: ChipVariant::Text,
        row_hover: RowHover::Wash,
        msg_user: MsgUser::Plain,
        msg_assistant: MsgAssistant::Unboxed,
        author: Author::None,
        prose: Prose::Sans,
        tool_row: ToolRow::Line,
        // #217 usage bar: three labelled rings (v11).
        meter: Meter::Rings,
        ..Components::BRACKET
    },
    density: Density::Comfortable,
    layouts: &[
        super::layouts::RAIL.id,
        super::layouts::PALETTE.id,
        super::layouts::SPLIT.id,
        super::layouts::FOCUS.id,
    ],
};

/// Paseo-style minimal: neutral greys, a monochrome accent, hairlines and small radii.
pub const CLEAN: ThemeDef = ThemeDef {
    id: "clean",
    label: "Clean",
    description: "Minimal and monochrome: near-black surfaces, hairline borders, no accent colour.",
    scheme: "dark",
    palette: &[
        ("bg", "#0e0e0e"),
        ("bg2", "#0e0e0e"),
        ("panel", "#141414"),
        ("raise", "#1a1a1a"),
        ("text", "#ededed"),
        ("muted", "#a3a3a3"),
        ("faint", "#8a8a8a"),
        ("cyan", "#ededed"),
        ("cyan2", "#ffffff"),
        ("deep", "#3a3a3a"),
        ("mint", "#7cc59a"),
        ("violet", "#b0a8d8"),
        ("amber", "#d8b46a"),
        ("coral", "#ec8f88"),
        ("onAccent", "#0e0e0e"),
        ("onWarn", "#1a1204"),
        ("addText", "#b9e2c6"),
        ("delText", "#f3c3bf"),
        ("ink", "#ffffff"),
        ("shadow", "#000000"),
        ("line", "#1f1f1f"),
        ("line2", "#2e2e2e"),
        ("wash", "rgba(237,237,237,0.03)"),
        ("wash2", "rgba(237,237,237,0.06)"),
        ("wash3", "rgba(237,237,237,0.1)"),
        ("scrim", "rgba(0,0,0,0.55)"),
        ("cyanWash", "rgba(237,237,237,0.05)"),
        ("cyanWash2", "rgba(237,237,237,0.08)"),
        ("cyanWash3", "rgba(237,237,237,0.14)"),
        ("cyanDim", "#bdbdbd"),
    ],
    label_tint: None,
    syntax: MATERIAL.syntax,
    terminal: MATERIAL.terminal,
    tokens: CLEAN_TOKENS,
    css: CLEAN_CSS,
    peer: &[
        ("peer-bubble-bg", "var(--raise)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--text)"),
        ("peer-avatar-bg", "var(--wash2)"),
        ("peer-avatar-fg", "var(--muted)"),
        ("peer-bubble-radius", "var(--r-card)"),
        ("peer-bubble-border", "var(--bw) solid var(--line)"),
    ],
    look: CLEAN_LOOK,
};

pub const CLEAN_LIGHT: ThemeDef = ThemeDef {
    id: "clean-light",
    label: "Clean Light",
    description: "Clean on white: near-black accent, hairline borders.",
    scheme: "light",
    palette: &[
        ("bg", "#ffffff"),
        ("bg2", "#fafafa"),
        ("panel", "#ffffff"),
        ("raise", "#ffffff"),
        ("text", "#111111"),
        ("muted", "#5c5c5c"),
        ("faint", "#737373"),
        ("cyan", "#111111"),
        ("cyan2", "#000000"),
        ("deep", "#d4d4d4"),
        ("mint", "#2f7a4f"),
        ("violet", "#5d5296"),
        ("amber", "#8a5d00"),
        ("coral", "#b3352d"),
        ("onAccent", "#ffffff"),
        ("onWarn", "#ffffff"),
        ("addText", "#1f6037"),
        ("delText", "#952c25"),
        ("ink", "#111111"),
        ("shadow", "#000000"),
        ("line", "#ececec"),
        ("line2", "#dcdcdc"),
        ("wash", "rgba(17,17,17,0.03)"),
        ("wash2", "rgba(17,17,17,0.05)"),
        ("wash3", "rgba(17,17,17,0.09)"),
        ("scrim", "rgba(0,0,0,0.25)"),
        ("cyanWash", "rgba(17,17,17,0.04)"),
        ("cyanWash2", "rgba(17,17,17,0.06)"),
        ("cyanWash3", "rgba(17,17,17,0.1)"),
        ("cyanDim", "#3a3a3a"),
    ],
    label_tint: GRAPHITE_LIGHT.label_tint,
    syntax: GRAPHITE_LIGHT.syntax,
    terminal: GRAPHITE_LIGHT.terminal,
    tokens: CLEAN_LIGHT_TOKENS,
    css: CLEAN_CSS,
    peer: &[
        ("peer-bubble-bg", "var(--raise)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--text)"),
        ("peer-avatar-bg", "var(--wash2)"),
        ("peer-avatar-fg", "var(--muted)"),
        ("peer-bubble-radius", "var(--r-card)"),
        ("peer-bubble-border", "var(--bw) solid var(--line)"),
    ],
    look: CLEAN_LOOK,
};

const CLAUDE_E1: &str = "0 1px 2px color-mix(in srgb, var(--shadow) 6%, transparent)";
const CLAUDE_E2: &str = "0 1px 2px color-mix(in srgb, var(--shadow) 5%, transparent), 0 4px 14px color-mix(in srgb, var(--shadow) 7%, transparent)";
const CLAUDE_E3: &str = "0 2px 4px color-mix(in srgb, var(--shadow) 6%, transparent), 0 10px 30px color-mix(in srgb, var(--shadow) 12%, transparent)";
const CLAUDE_TOKENS: Pairs =
    soft_tokens!("8px", "12px", "6px", "#4a3329", "#f4d8cc", CLAUDE_E1, CLAUDE_E2, CLAUDE_E3);
const CLAUDE_LIGHT_TOKENS: Pairs =
    soft_tokens!("8px", "12px", "6px", "#f5e3da", "#7a3216", CLAUDE_E1, CLAUDE_E2, CLAUDE_E3);

/// Claude details: a soft rounded composer, assistant prose in a serif, quiet selection.
const CLAUDE_CSS: &str = r#"
:root[data-theme^="claude"] {
  --r-menu: 16px; --r-row: 10px; --r-bubble: 18px; --r-composer: 22px; --model-menu-w: 320px;
  --font-brand: "Tiempos Headline", Georgia, "Times New Roman", serif;
  --bubble: color-mix(in srgb, var(--text) 7%, var(--bg));
}
:root[data-theme^="claude"] .composer-box { --cut-r: 16px; border-radius: 16px; box-shadow: var(--elev-2); }
:root[data-theme^="claude"] .btn-bar .btn-stripe { display: none; }
:root[data-theme^="claude"] .btn-outline { box-shadow: inset 0 0 0 var(--bw) var(--line2); }
:root[data-theme^="claude"] .btn-tint { --cut-bg: var(--accent-container); color: var(--on-accent-container); }
:root[data-theme^="claude"] .seg-pill { box-shadow: var(--elev-1); border-radius: var(--r-chip); background: var(--panel); }
:root[data-theme^="claude"] .seg-opt.on { color: var(--text); }
:root[data-theme^="claude"] .ri.on, :root[data-theme^="claude"] .ri.on .ri-label { color: var(--text); }
:root[data-theme^="claude"] .rail-glide { width: 3px; border-radius: 0 3px 3px 0; }
:root[data-theme^="claude"] button:focus-visible,
:root[data-theme^="claude"] .btn:focus-visible { outline: none; box-shadow: 0 0 0 2px var(--bg), 0 0 0 4px var(--cyan); }
"#;

/// Claude structure: soft hairline controls, card-style model menu, user bubbles, serif replies
/// without a head, grouped tool cards; a sidebar or a focus layout.
const CLAUDE_LOOK: Look = Look {
    components: Components {
        button: ButtonVariant::Hairline,
        shape: Shape::Round,
        select: SelectVariant::InlineText,
        select_menu: SelectMenu::Cards,
        menu: MenuStyle::Plain,
        card: CardVariant::Outlined,
        tabs: TabsVariant::Pill,
        chip: ChipVariant::Outline,
        row_hover: RowHover::Wash,
        msg_user: MsgUser::Bubble,
        msg_assistant: MsgAssistant::Unboxed,
        author: Author::None,
        prose: Prose::Serif,
        tool_row: ToolRow::Compact,
        meter: Meter::Rings,
        ..Components::BRACKET
    },
    density: Density::Comfortable,
    layouts: &[
        super::layouts::SIDEBAR.id,
        super::layouts::FOCUS.id,
        super::layouts::SPLIT.id,
        super::layouts::PALETTE.id,
    ],
};

/// Claude desktop-style: warm paper neutrals, a terracotta accent, soft rounded surfaces.
pub const CLAUDE: ThemeDef = ThemeDef {
    id: "claude",
    label: "Claude",
    description: "Warm charcoal with a terracotta accent, soft corners and serif replies.",
    scheme: "dark",
    palette: &[
        ("bg", "#262624"),
        ("bg2", "#1f1e1d"),
        ("panel", "#2b2b29"),
        ("raise", "#30302e"),
        ("text", "#ece9e1"),
        ("muted", "#b8b4a9"),
        ("faint", "#a09c91"),
        ("cyan", "#d97757"),
        ("cyan2", "#e8957a"),
        ("deep", "#8a3f24"),
        ("mint", "#8fbf8f"),
        ("violet", "#b4a7d6"),
        ("amber", "#e0b468"),
        ("coral", "#ef8f86"),
        ("onAccent", "#1f1e1d"),
        ("onWarn", "#2a1d05"),
        ("addText", "#c3dfc0"),
        ("delText", "#f2c3bd"),
        ("ink", "#ece9e1"),
        ("shadow", "#000000"),
        ("line", "#3a3936"),
        ("line2", "#4a4844"),
        ("wash", "rgba(236,233,225,0.04)"),
        ("wash2", "rgba(236,233,225,0.07)"),
        ("wash3", "rgba(236,233,225,0.11)"),
        ("scrim", "rgba(0,0,0,0.5)"),
        ("cyanWash", "rgba(217,119,87,0.1)"),
        ("cyanWash2", "rgba(217,119,87,0.16)"),
        ("cyanWash3", "rgba(217,119,87,0.24)"),
    ],
    label_tint: None,
    syntax: MATERIAL.syntax,
    terminal: MATERIAL.terminal,
    tokens: CLAUDE_TOKENS,
    css: CLAUDE_CSS,
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--cyan2)"),
        ("peer-avatar-bg", "var(--accent-container)"),
        ("peer-avatar-fg", "var(--on-accent-container)"),
        ("peer-bubble-radius", "4px 14px 14px 14px"),
        ("peer-bubble-border", "var(--bw) solid var(--line)"),
    ],
    look: CLAUDE_LOOK,
};

pub const CLAUDE_LIGHT: ThemeDef = ThemeDef {
    id: "claude-light",
    label: "Claude Light",
    description: "Claude on warm paper: cream surfaces and a terracotta accent.",
    scheme: "light",
    palette: &[
        ("bg", "#faf9f5"),
        ("bg2", "#f3f1ea"),
        ("panel", "#ffffff"),
        ("raise", "#ffffff"),
        ("text", "#29261b"),
        ("muted", "#6b665a"),
        ("faint", "#6f6a5e"),
        ("cyan", "#c96442"),
        ("cyan2", "#a94f31"),
        ("deep", "#7a3216"),
        ("mint", "#3d7a4a"),
        ("violet", "#5d5296"),
        ("amber", "#8a5d00"),
        ("coral", "#b3352d"),
        ("onAccent", "#ffffff"),
        ("onWarn", "#ffffff"),
        ("addText", "#1f6037"),
        ("delText", "#952c25"),
        ("ink", "#29261b"),
        ("shadow", "#3d3929"),
        ("line", "#e8e5da"),
        ("line2", "#d6d2c4"),
        ("wash", "rgba(41,38,27,0.03)"),
        ("wash2", "rgba(41,38,27,0.05)"),
        ("wash3", "rgba(41,38,27,0.09)"),
        ("scrim", "rgba(41,38,27,0.3)"),
        ("cyanWash", "rgba(201,100,66,0.07)"),
        ("cyanWash2", "rgba(201,100,66,0.12)"),
        ("cyanWash3", "rgba(201,100,66,0.2)"),
    ],
    label_tint: GRAPHITE_LIGHT.label_tint,
    syntax: GRAPHITE_LIGHT.syntax,
    terminal: GRAPHITE_LIGHT.terminal,
    tokens: CLAUDE_LIGHT_TOKENS,
    css: CLAUDE_CSS,
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--cyan)"),
        ("peer-avatar-bg", "var(--accent-container)"),
        ("peer-avatar-fg", "var(--on-accent-container)"),
        ("peer-bubble-radius", "4px 14px 14px 14px"),
        ("peer-bubble-border", "var(--bw) solid var(--line)"),
    ],
    look: CLAUDE_LOOK,
};

/// The details the rounded accent themes share: no stripes, tonal selection, a ring for focus.
macro_rules! soft_css {
    ($id:literal) => {
        concat!(
            ":root[data-theme=\"", $id, "\"] .btn-bar .btn-stripe { display: none; }\n",
            ":root[data-theme=\"", $id, "\"] .btn-outline { box-shadow: inset 0 0 0 var(--bw) var(--line2); }\n",
            ":root[data-theme=\"", $id, "\"] .btn-tint { --cut-bg: var(--accent-container); color: var(--on-accent-container); }\n",
            ":root[data-theme=\"", $id, "\"] .seg-pill { box-shadow: none; border-radius: var(--r-chip); background: var(--accent-container); }\n",
            ":root[data-theme=\"", $id, "\"] .seg-opt.on { color: var(--on-accent-container); }\n",
            ":root[data-theme=\"", $id, "\"] .ri.on, :root[data-theme=\"", $id, "\"] .ri.on .ri-label { color: var(--on-accent-container); }\n",
            ":root[data-theme=\"", $id, "\"] .rail-glide { width: 3px; border-radius: 0 3px 3px 0; }\n",
            ":root[data-theme=\"", $id, "\"] button:focus-visible, :root[data-theme=\"", $id, "\"] .btn:focus-visible { outline: none; box-shadow: 0 0 0 2px var(--bg), 0 0 0 4px var(--cyan); }\n",
        )
    };
}

const SOFT_E1: &str = "0 1px 2px color-mix(in srgb, var(--shadow) 22%, transparent)";
const SOFT_E2: &str = "0 1px 2px color-mix(in srgb, var(--shadow) 20%, transparent), 0 4px 14px color-mix(in srgb, var(--shadow) 18%, transparent)";
const SOFT_E3: &str = "0 2px 4px color-mix(in srgb, var(--shadow) 20%, transparent), 0 12px 32px color-mix(in srgb, var(--shadow) 28%, transparent)";

/// Midnight structure: filled rounded controls, raised cards, user bubbles, grouped tool cards;
/// a sidebar first.
const MIDNIGHT_LOOK: Look = Look {
    components: Components {
        shape: Shape::Round,
        select: SelectVariant::InlineText,
        card: CardVariant::Raised,
        chip: ChipVariant::Soft,
        row_hover: RowHover::Wash,
        msg_user: MsgUser::Bubble,
        tool_row: ToolRow::Compact,
        meter: Meter::Bars,
        ..Components::BRACKET
    },
    density: Density::Comfortable,
    layouts: &[
        super::layouts::ISLANDS.id,
        super::layouts::SIDEBAR.id,
        super::layouts::CLASSIC.id,
        super::layouts::SPLIT.id,
        super::layouts::FOCUS.id,
    ],
};

/// Deep indigo night with a violet accent.
pub const MIDNIGHT: ThemeDef = ThemeDef {
    id: "midnight",
    label: "Midnight",
    description: "Deep indigo surfaces with a violet accent, soft corners and raised cards.",
    scheme: "dark",
    palette: &[
        ("bg", "#12121c"),
        ("bg2", "#0e0e17"),
        ("panel", "#181826"),
        ("raise", "#1f1f30"),
        ("text", "#e6e6f2"),
        ("muted", "#a9a9c2"),
        ("faint", "#8787a3"),
        ("cyan", "#9d8cff"),
        ("cyan2", "#c2b8ff"),
        ("deep", "#4b3fb0"),
        ("mint", "#7fd1a6"),
        ("violet", "#e59ad6"),
        ("amber", "#e8c06a"),
        ("coral", "#f08a94"),
        ("onAccent", "#15102e"),
        ("onWarn", "#2a1d05"),
        ("addText", "#bfe8d0"),
        ("delText", "#f6c4c9"),
        ("ink", "#e6e6f2"),
        ("shadow", "#000000"),
        ("line", "#262638"),
        ("line2", "#36364d"),
        ("wash", "rgba(230,230,242,0.04)"),
        ("wash2", "rgba(230,230,242,0.07)"),
        ("wash3", "rgba(230,230,242,0.11)"),
        ("scrim", "rgba(5,5,12,0.6)"),
        ("cyanWash", "rgba(157,140,255,0.1)"),
        ("cyanWash2", "rgba(157,140,255,0.16)"),
        ("cyanWash3", "rgba(157,140,255,0.24)"),
    ],
    label_tint: None,
    syntax: &[
        ("keyword", "#c2a5ff"),
        ("comment", "#6f6f8c"),
        ("string", "#a5e0b5"),
        ("number", "#f5b97f"),
        ("literal", "#f5b97f"),
        ("function", "#8cb8ff"),
        ("definition", "#8cb8ff"),
        ("class", "#f0d08a"),
        ("type", "#f0d08a"),
        ("tag", "#f08a94"),
        ("attribute", "#c2a5ff"),
        ("property", "#b8c4e8"),
        ("variable", "#e6e6f2"),
        ("operator", "#8fd3e8"),
        ("punctuation", "#a9a9c2"),
        ("regexp", "#8fd3e8"),
        ("escape", "#f5b97f"),
        ("meta", "#6f6f8c"),
        ("heading", "#8cb8ff"),
        ("link", "#7fd1c8"),
    ],
    terminal: &[
        ("black", "#181826"),
        ("blue", "#8cb8ff"),
        ("white", "#d5d5e6"),
        ("brightRed", "#ffb0b8"),
        ("brightGreen", "#a5e0b5"),
        ("brightYellow", "#f5dc9a"),
        ("brightBlue", "#b3d0ff"),
        ("brightMagenta", "#d8c8ff"),
        ("brightWhite", "#ffffff"),
    ],
    tokens: soft_tokens!("8px", "12px", "6px", "#2b2560", "#dcd6ff", SOFT_E1, SOFT_E2, SOFT_E3),
    css: soft_css!("midnight"),
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--violet)"),
        ("peer-avatar-bg", "var(--accent-container)"),
        ("peer-avatar-fg", "var(--on-accent-container)"),
        ("peer-bubble-radius", "4px 14px 14px 14px"),
        ("peer-bubble-border", "var(--bw) solid var(--line)"),
    ],
    look: MIDNIGHT_LOOK,
};

/// Forest structure: hairline controls, underline tabs, outline chips, tool calls as lines.
const FOREST_LOOK: Look = Look {
    components: Components {
        button: ButtonVariant::Hairline,
        shape: Shape::Round,
        menu: MenuStyle::Grouped,
        tabs: TabsVariant::Underline,
        chip: ChipVariant::Outline,
        row_hover: RowHover::Wash,
        tool_row: ToolRow::Line,
        ..Components::BRACKET
    },
    density: Density::Comfortable,
    layouts: &[
        super::layouts::TOPBAR.id,
        super::layouts::CLASSIC.id,
        super::layouts::RAIL.id,
        super::layouts::SPLIT.id,
        super::layouts::FOCUS.id,
    ],
};

/// Green-black with a leaf accent.
pub const FOREST: ThemeDef = ThemeDef {
    id: "forest",
    label: "Forest",
    description:
        "Green-black surfaces with a leaf-green accent, hairline controls and quiet tool lines.",
    scheme: "dark",
    palette: &[
        ("bg", "#111513"),
        ("bg2", "#0d110f"),
        ("panel", "#171c19"),
        ("raise", "#1e2521"),
        ("text", "#e4ebe5"),
        ("muted", "#a5b3a9"),
        ("faint", "#84948a"),
        ("cyan", "#7fc98f"),
        ("cyan2", "#a9e0b4"),
        ("deep", "#2f6b3f"),
        ("mint", "#6fcfb8"),
        ("violet", "#c0a8e0"),
        ("amber", "#e6bd6a"),
        ("coral", "#ee8f84"),
        ("onAccent", "#0c2412"),
        ("onWarn", "#2a1d05"),
        ("addText", "#bfe3c6"),
        ("delText", "#f4c5bf"),
        ("ink", "#e4ebe5"),
        ("shadow", "#000000"),
        ("line", "#232b26"),
        ("line2", "#323c36"),
        ("wash", "rgba(228,235,229,0.04)"),
        ("wash2", "rgba(228,235,229,0.07)"),
        ("wash3", "rgba(228,235,229,0.11)"),
        ("scrim", "rgba(4,8,6,0.6)"),
        ("cyanWash", "rgba(127,201,143,0.09)"),
        ("cyanWash2", "rgba(127,201,143,0.15)"),
        ("cyanWash3", "rgba(127,201,143,0.23)"),
    ],
    label_tint: None,
    syntax: &[
        ("keyword", "#d6a8e0"),
        ("comment", "#6b7a70"),
        ("string", "#b5d88a"),
        ("number", "#e8a87a"),
        ("literal", "#e8a87a"),
        ("function", "#8ec8e0"),
        ("definition", "#8ec8e0"),
        ("class", "#e6c77a"),
        ("type", "#e6c77a"),
        ("tag", "#ee8f84"),
        ("attribute", "#d6a8e0"),
        ("property", "#b5cdbd"),
        ("variable", "#e4ebe5"),
        ("operator", "#8fd0c0"),
        ("punctuation", "#a5b3a9"),
        ("regexp", "#8fd0c0"),
        ("escape", "#e8a87a"),
        ("meta", "#6b7a70"),
        ("heading", "#a9e0b4"),
        ("link", "#6fcfb8"),
    ],
    terminal: &[
        ("black", "#171c19"),
        ("blue", "#8ec8e0"),
        ("white", "#d3ddd5"),
        ("brightRed", "#f8b0a8"),
        ("brightGreen", "#b5e6bf"),
        ("brightYellow", "#f2d690"),
        ("brightBlue", "#b3dcee"),
        ("brightMagenta", "#d9c6f0"),
        ("brightWhite", "#ffffff"),
    ],
    tokens: soft_tokens!(
        "6px", "8px", "4px", "#1f3a27", "#c5eccd", CLEAN_FLAT, CLEAN_FLAT, CLEAN_MENU
    ),
    css: soft_css!("forest"),
    peer: &[
        ("peer-bubble-bg", "var(--raise)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--mint)"),
        ("peer-avatar-bg", "var(--accent-container)"),
        ("peer-avatar-fg", "var(--on-accent-container)"),
        ("peer-bubble-radius", "var(--r-card)"),
        ("peer-bubble-border", "2px solid var(--mint)"),
    ],
    look: FOREST_LOOK,
};

/// Dawn structure: pill controls, segmented tabs, raised cards and user bubbles; a sidebar first.
const DAWN_LOOK: Look = Look {
    components: Components {
        shape: Shape::Pill,
        select: SelectVariant::InlineText,
        select_menu: SelectMenu::Cards,
        card: CardVariant::Raised,
        tabs: TabsVariant::Segmented,
        chip: ChipVariant::Soft,
        row_hover: RowHover::Wash,
        msg_user: MsgUser::Bubble,
        tool_row: ToolRow::Compact,
        ..Components::BRACKET
    },
    density: Density::Comfortable,
    layouts: &[
        super::layouts::DOCK.id,
        super::layouts::SIDEBAR.id,
        super::layouts::CLASSIC.id,
        super::layouts::SPLIT.id,
        super::layouts::FOCUS.id,
    ],
};

/// Rose-tinted light with a plum accent.
pub const DAWN: ThemeDef = ThemeDef {
    id: "dawn",
    label: "Dawn",
    description: "Rose-tinted light surfaces with a plum accent, pill controls and soft shadows.",
    scheme: "light",
    palette: &[
        ("bg", "#fbf7f6"),
        ("bg2", "#f4eeee"),
        ("panel", "#ffffff"),
        ("raise", "#f6f0f1"),
        ("text", "#2a2228"),
        ("muted", "#655a62"),
        ("faint", "#73676f"),
        ("cyan", "#b0447a"),
        ("cyan2", "#8f3562"),
        ("deep", "#6e2549"),
        ("mint", "#2f7a4f"),
        ("violet", "#6a4fb0"),
        ("amber", "#8a5d00"),
        ("coral", "#b3352d"),
        ("onAccent", "#ffffff"),
        ("onWarn", "#ffffff"),
        ("addText", "#1f6037"),
        ("delText", "#952c25"),
        ("ink", "#2a2228"),
        ("shadow", "#4a2f3d"),
        ("line", "#ecdfe2"),
        ("line2", "#d9c8cd"),
        ("wash", "rgba(42,34,40,0.03)"),
        ("wash2", "rgba(42,34,40,0.05)"),
        ("wash3", "rgba(42,34,40,0.09)"),
        ("scrim", "rgba(42,34,40,0.3)"),
        ("cyanWash", "rgba(176,68,122,0.07)"),
        ("cyanWash2", "rgba(176,68,122,0.12)"),
        ("cyanWash3", "rgba(176,68,122,0.2)"),
    ],
    label_tint: GRAPHITE_LIGHT.label_tint,
    syntax: GRAPHITE_LIGHT.syntax,
    terminal: GRAPHITE_LIGHT.terminal,
    tokens: soft_tokens!(
        "10px", "14px", "8px", "#f8dbe8", "#6e2549", CLAUDE_E1, CLAUDE_E2, CLAUDE_E3
    ),
    css: soft_css!("dawn"),
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--violet)"),
        ("peer-avatar-bg", "var(--accent-container)"),
        ("peer-avatar-fg", "var(--on-accent-container)"),
        ("peer-bubble-radius", "4px 16px 16px 16px"),
        ("peer-bubble-border", "var(--bw) solid var(--line)"),
    ],
    look: DAWN_LOOK,
};

/// Phosphor structure: the Bracket HUD stripped back to hairlines and text, in a compact rhythm.
const PHOSPHOR_LOOK: Look = Look {
    components: Components {
        button: ButtonVariant::Hairline,
        tabs: TabsVariant::Underline,
        chip: ChipVariant::Text,
        tool_row: ToolRow::Line,
        meter: Meter::Bars,
        session_list: look::SessionList::Tech,
        list_density: look::ListDensity::Compact,
        ..Components::BRACKET
    },
    density: Density::Compact,
    layouts: &[
        super::layouts::WORKBENCH.id,
        super::layouts::CLASSIC.id,
        super::layouts::SPLIT.id,
        super::layouts::FOCUS.id,
    ],
};

/// Amber-on-black terminal: everything in the code face.
pub const PHOSPHOR: ThemeDef = ThemeDef {
    id: "phosphor",
    label: "Phosphor",
    description: "An amber terminal: warm black, cut corners and the code font everywhere.",
    scheme: "dark",
    palette: &[
        ("bg", "#0b0a08"),
        ("bg2", "#0f0d0a"),
        ("panel", "#14110c"),
        ("raise", "#1b1710"),
        ("text", "#f1e6cf"),
        ("muted", "#b8a988"),
        ("faint", "#8f8166"),
        ("cyan", "#ffb000"),
        ("cyan2", "#ffd06b"),
        ("deep", "#8a5a00"),
        ("mint", "#9ccc65"),
        ("violet", "#d7a8ff"),
        ("amber", "#ff8f3f"),
        ("coral", "#ff6b5e"),
        ("onAccent", "#1a1000"),
        ("onWarn", "#1f0d00"),
        ("addText", "#cfe8a8"),
        ("delText", "#ffc0b8"),
        ("ink", "#ffe9c0"),
        ("shadow", "#000000"),
        ("scrim", "rgba(5,4,2,0.65)"),
    ],
    label_tint: None,
    syntax: &[
        ("keyword", "#ffb000"),
        ("comment", "#7a6d55"),
        ("string", "#c5d86d"),
        ("number", "#ff8f3f"),
        ("literal", "#ff8f3f"),
        ("function", "#ffd06b"),
        ("definition", "#ffd06b"),
        ("class", "#e8c48a"),
        ("type", "#e8c48a"),
        ("tag", "#ff8f3f"),
        ("attribute", "#d7a8ff"),
        ("property", "#e0c9a0"),
        ("variable", "#f1e6cf"),
        ("operator", "#b8a988"),
        ("punctuation", "#b8a988"),
        ("regexp", "#c5d86d"),
        ("escape", "#ff8f3f"),
        ("meta", "#7a6d55"),
        ("heading", "#ffd06b"),
        ("link", "#9ccc65"),
    ],
    terminal: &[
        ("black", "#14110c"),
        ("blue", "#7fb4d8"),
        ("white", "#e0d4ba"),
        ("brightRed", "#ff9d94"),
        ("brightGreen", "#c5e89a"),
        ("brightYellow", "#ffd06b"),
        ("brightBlue", "#a8d0ec"),
        ("brightMagenta", "#e6c8ff"),
        ("brightWhite", "#fff7e6"),
    ],
    tokens: &[
        ("font-body", "var(--font-mono)"),
        ("font-display", "var(--font-mono)"),
        ("font-label", "var(--font-mono)"),
        ("text-scale", "0.95"),
        ("glow", "0.6"),
        ("label-tracking", "1.2px"),
    ],
    css: "",
    peer: &[
        ("peer-bubble-bg", "var(--panel)"),
        ("peer-bubble-fg", "var(--text)"),
        ("peer-name", "var(--cyan2)"),
        ("peer-avatar-bg", "var(--cyan-wash2)"),
        ("peer-avatar-fg", "var(--cyan2)"),
        ("peer-bubble-radius", "0px"),
        ("peer-bubble-border", "var(--bw) solid var(--line2)"),
    ],
    look: PHOSPHOR_LOOK,
};

pub const THEMES: &[&ThemeDef] = &[
    &MATERIAL,
    &MATERIAL_LIGHT,
    &GRAPHITE,
    &GRAPHITE_LIGHT,
    &BLUE_TECH,
    &CLEAN,
    &CLEAN_LIGHT,
    &CLAUDE,
    &CLAUDE_LIGHT,
    &MIDNIGHT,
    &FOREST,
    &DAWN,
    &PHOSPHOR,
];
/// Fresh settings start on Material; a stored choice (Clean included) is kept.
pub const DEFAULT_THEME_ID: &str = "material";

/// Keys a user can override, in the order Settings lists them.
pub const OVERRIDABLE: &[&str] = &[
    "bg", "bg2", "panel", "raise", "text", "muted", "faint", "cyan", "cyan2", "deep", "mint",
    "violet", "amber", "coral", "onAccent",
];

/// Look choices a user can pin over the theme's, stored in `ThemeChoice::overrides` under these
/// keys (component attribute names; non-hex values, so colour resolution skips them).
pub const LOOK_OVERRIDES: &[&str] = &["sessionList", "listDensity", "statusIcons"];

/// The theme's components with the user's valid look overrides over them.
pub fn components_for(def: &ThemeDef, choice: &ThemeChoice) -> Components {
    let mut c = def.look.components;
    for k in LOOK_OVERRIDES {
        if let Some(v) = choice.overrides.get(*k) {
            c.set(k, v);
        }
    }
    c
}

/// The stored choice: a theme id plus per-token overrides (`#rrggbb`) and look overrides
/// (`LOOK_OVERRIDES`).
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ThemeChoice {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

/// Colour overrides set aside per theme id.
pub type OverrideStash = BTreeMap<String, BTreeMap<String, String>>;

/// `choice` moved to theme `to`. Colour overrides belong to the theme they were made on (a dark
/// background pinned on a light theme would leave it unreadable): the current ones are set aside
/// in `stash` under the old id and `to`'s come back. Look overrides follow the user.
pub fn switch_theme(choice: &ThemeChoice, to: &str, stash: &mut OverrideStash) -> ThemeChoice {
    let from = if choice.id.is_empty() {
        DEFAULT_THEME_ID
    } else {
        choice.id.as_str()
    };
    if from == to {
        return ThemeChoice {
            id: to.to_owned(),
            overrides: choice.overrides.clone(),
        };
    }
    let (colours, mut overrides): (BTreeMap<_, _>, BTreeMap<_, _>) = choice
        .overrides
        .clone()
        .into_iter()
        .partition(|(_, v)| is_hex(v));
    if colours.is_empty() {
        stash.remove(from);
    } else {
        stash.insert(from.to_owned(), colours);
    }
    if let Some(saved) = stash.get(to) {
        overrides.extend(saved.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    ThemeChoice {
        id: to.to_owned(),
        overrides,
    }
}

/// The active choice as a theme anyone can edit and import (Settings → Appearance, or a plugin's
/// `contributes.themes`): every colour with the user's overrides in it, the tokens, the syntax
/// and terminal palettes, the component variants, the layouts and the density.
pub fn export_spec(choice: &ThemeChoice) -> ThemeSpec {
    let def = find_theme(&choice.id);
    let map = |p: Pairs| -> BTreeMap<String, String> {
        p.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let mut colors = map(def.palette);
    for (k, v) in choice.overrides.iter().filter(|(_, v)| is_hex(v)) {
        colors.insert(k.clone(), v.clone());
        // Washes and tints pinned for the old colour would be wrong for the new one.
        drop_derived(&mut colors, k);
    }
    let name = def.id.rsplit('.').next().unwrap_or(def.id);
    // The user's own theme exports as itself; any other as a copy.
    let own = def.id.starts_with(&format!("{USER_OWNER}."));
    let own_name = |id: &str| id.rsplit('.').next().unwrap_or(id).to_owned();
    ThemeSpec {
        id: if own {
            name.to_owned()
        } else {
            format!("my-{name}")
        },
        label: if own {
            def.label.to_owned()
        } else {
            format!("My {}", def.label)
        },
        description: def.description.to_owned(),
        scheme: Some(def.scheme.to_owned()),
        extends: THEMES
            .iter()
            .any(|t| t.id == def.id)
            .then(|| def.id.to_owned()),
        colors,
        tokens: map(def.tokens),
        syntax: map(def.syntax),
        terminal: map(def.terminal),
        css: String::new(),
        components: components_for(def, choice)
            .attrs()
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        layouts: def.look.layouts.iter().map(|l| own_name(l)).collect(),
        density: Some(def.look.density.as_str().to_owned()),
        custom_layouts: def
            .look
            .layouts
            .iter()
            .filter(|l| !super::layouts::LAYOUTS.iter().any(|b| b.id == **l))
            .filter_map(|l| super::layouts::find_layout(l))
            .map(super::layouts::to_spec)
            .collect(),
    }
}

/// The owner id of themes the user imported (`user.<id>`); no plugin can have it.
pub const USER_OWNER: &str = "user";
/// Most themes a user can keep.
pub const MAX_USER_THEMES: usize = 24;

/// A pasted theme, checked: JSON for one theme (or a plugin manifest's first), with an id and a
/// label. Its raw CSS is dropped: a pasted theme is not trusted the way an installed plugin is,
/// and it keeps the CSS of the theme it extends.
pub fn parse_user_theme(json: &str) -> Result<ThemeSpec, String> {
    let v: serde_json::Value =
        serde_json::from_str(json.trim()).map_err(|e| format!("Not valid JSON: {e}"))?;
    let v = v.pointer("/contributes/themes/0").cloned().unwrap_or(v);
    let mut spec: ThemeSpec = serde_json::from_value(v).map_err(|e| format!("Not a theme: {e}"))?;
    if !safe_name(&spec.id) {
        return Err("The theme's id may only use letters, digits, '-', '_' and '.'.".to_owned());
    }
    if spec.label.trim().is_empty() {
        return Err("The theme needs a label.".to_owned());
    }
    if let Some(base) = spec.extends.as_deref() {
        if !THEMES.iter().any(|t| t.id == base) {
            return Err(format!(
                "It extends \"{base}\", which is not a built-in theme."
            ));
        }
    }
    spec.css.clear();
    Ok(spec)
}

pub fn find_theme(id: &str) -> &'static ThemeDef {
    let id = if id.is_empty() { DEFAULT_THEME_ID } else { id };
    all().into_iter().find(|t| t.id == id).unwrap_or(&MATERIAL)
}

thread_local! {
    /// Themes contributed at runtime (plugins), keyed by id; registration order is kept.
    static EXTRA: std::cell::RefCell<Vec<(&'static ThemeDef, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// The same theme for the other scheme: `x` and `x-light`, one dark and one light.
pub fn counterpart(id: &str) -> Option<&'static ThemeDef> {
    let all = all();
    let me = all.iter().find(|t| t.id == id)?;
    let other = match id.strip_suffix("-light") {
        Some(dark) => dark.to_owned(),
        None => format!("{id}-light"),
    };
    all.iter()
        .copied()
        .find(|t| t.id == other && t.scheme != me.scheme)
}

/// Built-ins, then registered themes.
pub fn all() -> Vec<&'static ThemeDef> {
    let mut v: Vec<&'static ThemeDef> = THEMES.to_vec();
    EXTRA.with(|e| v.extend(e.borrow().iter().map(|(t, _)| *t)));
    v
}

/// A theme as a plugin contributes it (manifest `contributes.themes[]`, THEMING.md). Colours
/// missing from `colors` come from `extends` (a built-in id; default by scheme).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeSpec {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub scheme: Option<String>,
    #[serde(default)]
    pub extends: Option<String>,
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
    #[serde(default)]
    pub tokens: BTreeMap<String, String>,
    #[serde(default)]
    pub syntax: BTreeMap<String, String>,
    #[serde(default)]
    pub terminal: BTreeMap<String, String>,
    #[serde(default)]
    pub css: String,
    /// Contract v2: component variants by attribute (`"button": "hairline"`, `"toolRow": "line"`).
    /// Unknown names or values are ignored; the `extends` theme's value stands.
    #[serde(default)]
    pub components: BTreeMap<String, String>,
    /// Registered layout ids the theme offers, its default first. Unknown ids are dropped; none
    /// left means the `extends` theme's layouts.
    #[serde(default)]
    pub layouts: Vec<String>,
    /// Base density (`compact` | `comfortable` | `airy`); the user's pref still wins.
    #[serde(default)]
    pub density: Option<String>,
    /// Layouts a user's theme brings along; `layouts` names them by their own id. Plugins declare
    /// theirs in `contributes.layouts` instead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_layouts: Vec<super::layouts::LayoutSpec>,
}

/// The look for a contributed theme: `base`'s, with the spec's valid choices over it. A layout of
/// the same `owner` is named by its own id.
pub fn spec_look(base: Look, owner: &str, spec: &ThemeSpec) -> Look {
    let mut components = base.components;
    for (k, v) in &spec.components {
        components.set(k, v);
    }
    let layouts: Vec<&'static str> = spec
        .layouts
        .iter()
        .filter_map(|l| {
            super::layouts::find_layout(&format!("{owner}.{l}"))
                .or_else(|| super::layouts::find_layout(l))
        })
        .map(|l| l.id)
        .fold(Vec::new(), |mut acc, id| {
            if !acc.contains(&id) {
                acc.push(id);
            }
            acc
        });
    Look {
        components,
        density: spec
            .density
            .as_deref()
            .and_then(Density::parse)
            .unwrap_or(base.density),
        layouts: if layouts.is_empty() {
            base.layouts
        } else {
            Box::leak(layouts.into_boxed_slice())
        },
    }
}

/// Max raw CSS a contributed theme may carry.
pub const MAX_THEME_CSS: usize = 64 * 1024;

pub(crate) fn safe_name(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 48
        && k.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// A token value may not close the declaration or the rule it lands in.
fn safe_value(v: &str) -> bool {
    v.len() <= 400 && !v.contains([';', '{', '}', '<'])
}

pub(crate) fn leak(s: &str) -> &'static str {
    Box::leak(s.to_owned().into_boxed_str())
}

/// Derived colour tokens and the palette key each comes from (`resolve`).
const DERIVED_FROM: &[(&str, &str)] = &[
    ("line", "ink"),
    ("line2", "ink"),
    ("wash", "ink"),
    ("wash2", "ink"),
    ("wash3", "ink"),
    ("scrim", "bg"),
    ("coralWash", "coral"),
    ("cyanWash", "cyan"),
    ("cyanWash2", "cyan"),
    ("cyanWash3", "cyan"),
    ("cyanDim", "cyan"),
    ("mintDim", "mint"),
];

/// Drops the washes and tints set for an earlier value of `key`, so they follow the new one.
pub fn drop_derived(colors: &mut BTreeMap<String, String>, key: &str) {
    for (derived, from) in DERIVED_FROM {
        if *from == key {
            colors.remove(*derived);
        }
    }
}

/// A contributed theme's palette: `base`'s with `colors` over it. A derived value the base pins
/// (Material's accent washes) is dropped when the theme changes the colour it came from without
/// setting it too, so it is derived from the new colour instead of keeping the base's tint.
fn merge_palette(base: Pairs, colors: &BTreeMap<String, String>) -> Pairs {
    let stale = |k: &str| {
        DERIVED_FROM
            .iter()
            .any(|(d, from)| *d == k && colors.contains_key(*from) && !colors.contains_key(k))
    };
    let kept: Vec<(&'static str, &'static str)> =
        base.iter().copied().filter(|(k, _)| !stale(k)).collect();
    merge(Box::leak(kept.into_boxed_slice()), colors)
}

fn merge(base: Pairs, extra: &BTreeMap<String, String>) -> Pairs {
    let mut out: Vec<(&'static str, &'static str)> = base.to_vec();
    for (k, v) in extra {
        if !(safe_name(k) && safe_value(v)) {
            continue;
        }
        let (k, v) = (leak(k), leak(v));
        match out.iter_mut().find(|(n, _)| *n == k) {
            Some(slot) => slot.1 = v,
            None => out.push((k, v)),
        }
    }
    Box::leak(out.into_boxed_slice())
}

/// The built-in theme a spec builds on: the one it extends, else the default of its scheme.
pub fn base_of(spec: &ThemeSpec) -> &'static ThemeDef {
    let light = spec.scheme.as_deref() == Some("light");
    spec.extends
        .as_deref()
        .and_then(|b| THEMES.iter().copied().find(|t| t.id == b))
        .unwrap_or(if light { &MATERIAL_LIGHT } else { &MATERIAL })
}

/// Registers a contributed theme under `<owner>.<id>`; returns the full id. Re-registering the
/// same spec is free; a changed spec replaces the old entry. Leaks the strings it keeps (a few
/// KB per distinct spec).
pub fn register(owner: &str, spec: &ThemeSpec) -> Option<String> {
    if !safe_name(owner) || !safe_name(&spec.id) || spec.label.trim().is_empty() {
        return None;
    }
    let id = format!("{owner}.{}", spec.id);
    let key = serde_json::to_string(spec).ok()?;
    if EXTRA.with(|e| e.borrow().iter().any(|(t, k)| t.id == id && *k == key)) {
        return Some(id);
    }
    let scheme = match spec.scheme.as_deref() {
        Some("light") => "light",
        _ => "dark",
    };
    let base = base_of(spec);
    let css = if spec.css.len() <= MAX_THEME_CSS {
        leak(&spec.css)
    } else {
        ""
    };
    let def: &'static ThemeDef = Box::leak(Box::new(ThemeDef {
        id: leak(&id),
        label: leak(spec.label.trim()),
        description: leak(spec.description.trim()),
        scheme,
        palette: merge_palette(base.palette, &spec.colors),
        label_tint: base.label_tint,
        syntax: merge(base.syntax, &spec.syntax),
        terminal: merge(base.terminal, &spec.terminal),
        tokens: merge(base.tokens, &spec.tokens),
        css: if spec.extends.is_some() && spec.css.is_empty() {
            base.css
        } else {
            css
        },
        peer: base.peer,
        look: spec_look(base.look, owner, spec),
    }));
    EXTRA.with(|e| {
        let mut e = e.borrow_mut();
        e.retain(|(t, _)| t.id != id);
        e.push((def, key));
    });
    Some(id)
}

/// Drops every registered theme whose id is not in `keep`.
pub fn retain_registered(keep: &[String]) {
    EXTRA.with(|e| {
        e.borrow_mut()
            .retain(|(t, _)| keep.iter().any(|k| k == t.id))
    });
}

pub fn is_hex(v: &str) -> bool {
    v.len() == 7 && v.starts_with('#') && v[1..].chars().all(|c| c.is_ascii_hexdigit())
}

fn rgb(hex: &str) -> Option<(u8, u8, u8)> {
    let h = hex.trim_start_matches('#');
    let full: String = match h.len() {
        3 | 4 => h[..3].chars().flat_map(|c| [c, c]).collect(),
        n if n >= 6 => h[..6].to_owned(),
        _ => return None,
    };
    let n = u32::from_str_radix(&full, 16).ok()?;
    Some(((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

/// `#rgb` / `#rrggbb` as `rgba(r,g,b,a)`; non-hex input passes through.
pub fn alpha(hex: &str, a: f32) -> String {
    match rgb(hex) {
        Some((r, g, b)) => format!("rgba({r},{g},{b},{a})"),
        None => hex.to_owned(),
    }
}

/// Mix `hex` towards black by `k` (0–1).
fn darken(hex: &str, k: f32) -> String {
    if !hex.starts_with('#') || hex.len() < 7 {
        return hex.to_owned();
    }
    match rgb(hex) {
        Some((r, g, b)) => {
            let ch = |v: u8| ((v as f32) * (1.0 - k)).round() as u8;
            format!("#{:02x}{:02x}{:02x}", ch(r), ch(g), ch(b))
        }
        None => hex.to_owned(),
    }
}

/// Every colour token (camelCase keys) for a choice: palette, then derived, then overrides.
pub struct Resolved {
    pub def: &'static ThemeDef,
    pub color: BTreeMap<&'static str, String>,
}

impl Resolved {
    pub fn get(&self, key: &str) -> &str {
        self.color.get(key).map(String::as_str).unwrap_or("")
    }
}

pub fn resolve(choice: &ThemeChoice) -> Resolved {
    let def = find_theme(&choice.id);
    let overrides: BTreeMap<&str, &str> = choice
        .overrides
        .iter()
        .filter(|(_, v)| is_hex(v))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let pal = |k: &str| -> Option<&'static str> {
        def.palette.iter().find(|(n, _)| *n == k).map(|(_, v)| *v)
    };
    let base = |k: &str| -> String {
        overrides
            .get(k)
            .map(|s| (*s).to_owned())
            .or_else(|| pal(k).map(str::to_owned))
            .unwrap_or_default()
    };
    // A pinned derived value only stands while the base key it came from is not overridden.
    let pin = |k: &str, from: &str| -> Option<String> {
        if overrides.contains_key(from) {
            None
        } else {
            pal(k).map(str::to_owned)
        }
    };
    let mut color: BTreeMap<&'static str, String> = BTreeMap::new();
    for (k, v) in def.palette {
        color.insert(k, (*v).to_owned());
    }
    let ink = base("ink");
    let derived: [(&'static str, String); 12] = [
        (
            "line",
            pin("line", "ink").unwrap_or_else(|| alpha(&ink, 0.08)),
        ),
        (
            "line2",
            pin("line2", "ink").unwrap_or_else(|| alpha(&ink, 0.16)),
        ),
        (
            "wash",
            pin("wash", "ink").unwrap_or_else(|| alpha(&ink, 0.03)),
        ),
        (
            "wash2",
            pin("wash2", "ink").unwrap_or_else(|| alpha(&ink, 0.05)),
        ),
        (
            "wash3",
            pin("wash3", "ink").unwrap_or_else(|| alpha(&ink, 0.1)),
        ),
        (
            "scrim",
            pin("scrim", "bg").unwrap_or_else(|| alpha(&base("bg"), 0.6)),
        ),
        (
            "coralWash",
            pin("coralWash", "coral").unwrap_or_else(|| alpha(&base("coral"), 0.08)),
        ),
        (
            "cyanWash",
            pin("cyanWash", "cyan").unwrap_or_else(|| alpha(&base("cyan"), 0.1)),
        ),
        (
            "cyanWash2",
            pin("cyanWash2", "cyan").unwrap_or_else(|| alpha(&base("cyan"), 0.18)),
        ),
        (
            "cyanWash3",
            pin("cyanWash3", "cyan").unwrap_or_else(|| alpha(&base("cyan"), 0.28)),
        ),
        (
            "cyanDim",
            pin("cyanDim", "cyan").unwrap_or_else(|| darken(&base("cyan"), 0.17)),
        ),
        (
            "mintDim",
            pin("mintDim", "mint").unwrap_or_else(|| darken(&base("mint"), 0.13)),
        ),
    ];
    for (k, v) in derived {
        color.insert(k, v);
    }
    for k in OVERRIDABLE {
        if let Some(v) = overrides.get(k) {
            color.insert(k, (*v).to_owned());
        }
    }
    Resolved { def, color }
}

/// `onAccent` → `on-accent`, `cyanWash2` → `cyan-wash2`.
pub fn kebab(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 2);
    for c in key.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_from_palette_and_follows_overrides() {
        let r = resolve(&ThemeChoice {
            id: "graphite".into(),
            ..Default::default()
        });
        assert_eq!(r.def.id, "graphite");
        assert_eq!(r.get("line"), "rgba(255,255,255,0.07)");
        assert_eq!(r.get("cyanWash"), "rgba(130,170,255,0.1)");
        assert_eq!(resolve(&ThemeChoice::default()).def.id, "material");
        assert_eq!(find_theme("no-such-theme").id, "material");
        assert_eq!(find_theme("clean").id, "clean");
        assert_eq!(find_theme("material").id, "material");
        assert_eq!(find_theme("blue-tech").id, "blue-tech");
        let mut c = ThemeChoice {
            id: "blue-tech".into(),
            ..Default::default()
        };
        assert_eq!(resolve(&c).get("cyanDim"), "#1e9aab");
        c.overrides.insert("cyan".into(), "#ff0000".into());
        c.overrides.insert("mint".into(), "nope".into());
        let r = resolve(&c);
        assert_eq!(r.get("cyan"), "#ff0000");
        assert_eq!(r.get("cyanWash"), "rgba(255,0,0,0.1)");
        assert_eq!(r.get("cyanDim"), "#d40000");
        assert_eq!(r.get("mintDim"), "#33b47a");
        assert_eq!(kebab("cyanWash2"), "cyan-wash2");
    }

    #[test]
    fn registers_contributed_themes() {
        let mut spec = ThemeSpec {
            id: "paper".into(),
            label: "Paper".into(),
            description: String::new(),
            scheme: Some("light".into()),
            extends: None,
            colors: BTreeMap::from([("cyan".into(), "#ff0000".into())]),
            tokens: BTreeMap::from([
                ("r-card".into(), "2px".into()),
                ("bad;".into(), "x".into()),
                ("glow".into(), "1;}body{".into()),
            ]),
            syntax: BTreeMap::new(),
            terminal: BTreeMap::new(),
            css: ":root[data-theme=\"acme.paper\"] .tool { border-width: 2px; }".into(),
            components: BTreeMap::new(),
            layouts: Vec::new(),
            density: None,
            custom_layouts: Vec::new(),
        };
        let id = register("acme", &spec).unwrap();
        assert_eq!(id, "acme.paper");
        let t = find_theme(&id);
        assert_eq!(t.scheme, "light");
        let tok = |k: &str| t.tokens.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
        assert_eq!(tok("r-card"), Some("2px"));
        assert_eq!(tok("corners"), Some("round"));
        assert_eq!(tok("glow"), Some("0"));
        assert_eq!(tok("bad;"), None);
        let r = resolve(&ThemeChoice {
            id: id.clone(),
            ..Default::default()
        });
        assert_eq!(r.get("cyan"), "#ff0000");
        // Material Light pins its accent washes; a new accent gets washes of its own.
        assert_eq!(r.get("cyanWash"), "rgba(255,0,0,0.1)");
        assert_eq!(r.get("line"), "#dde0e5");
        assert_eq!(r.get("bg"), "#f3f4f6");
        assert_eq!(all().len(), THEMES.len() + 1);
        spec.label = "Paper 2".into();
        register("acme", &spec);
        assert_eq!(all().len(), THEMES.len() + 1);
        assert_eq!(find_theme(&id).label, "Paper 2");
        assert!(register("bad owner", &spec).is_none());
        retain_registered(&[]);
        assert_eq!(find_theme(&id).id, DEFAULT_THEME_ID);
    }

    #[test]
    fn colour_overrides_stay_with_their_theme() {
        let mut stash = OverrideStash::new();
        let mut c = ThemeChoice {
            id: "material".into(),
            ..Default::default()
        };
        c.overrides.insert("bg".into(), "#000000".into());
        c.overrides.insert("sessionList".into(), "tech".into());
        let light = switch_theme(&c, "clean-light", &mut stash);
        assert_eq!(light.id, "clean-light");
        assert_eq!(light.overrides.get("bg"), None);
        assert_eq!(light.overrides.get("sessionList").unwrap(), "tech");
        assert_eq!(resolve(&light).get("bg"), "#ffffff");
        let back = switch_theme(&light, "material", &mut stash);
        assert_eq!(back, c);
        // An unset id is the default theme.
        let unset = ThemeChoice {
            overrides: c.overrides.clone(),
            ..Default::default()
        };
        assert_eq!(
            switch_theme(&unset, "material", &mut stash).overrides,
            c.overrides
        );
    }

    #[test]
    fn exported_theme_imports_as_itself() {
        let mut c = ThemeChoice {
            id: "material".into(),
            ..Default::default()
        };
        c.overrides.insert("cyan".into(), "#ff8800".into());
        let spec = export_spec(&c);
        assert_eq!(spec.extends.as_deref(), Some("material"));
        assert_eq!(spec.colors.get("cyan").unwrap(), "#ff8800");
        assert!(!spec.colors.contains_key("cyanWash"));
        let json = serde_json::to_string_pretty(&spec).unwrap();
        let parsed = parse_user_theme(&json).unwrap();
        assert_eq!(parsed, spec);
        let id = register(USER_OWNER, &parsed).unwrap();
        assert_eq!(id, "user.my-material");
        let t = find_theme(&id);
        assert_eq!(t.look, MATERIAL.look);
        assert_eq!(t.css, MATERIAL.css);
        let r = resolve(&ThemeChoice {
            id: id.clone(),
            ..Default::default()
        });
        assert_eq!(r.get("cyan"), "#ff8800");
        assert_eq!(r.get("cyanWash"), "rgba(255,136,0,0.1)");
        assert_eq!(r.get("bg"), "#111317");
        retain_registered(&[]);

        // Pasted CSS is dropped; a plugin manifest's first theme is accepted.
        let manifest =
            r#"{"contributes":{"themes":[{"id":"p","label":"P","css":"body{display:none}"}]}}"#;
        assert_eq!(parse_user_theme(manifest).unwrap().css, "");
        assert!(parse_user_theme("{").is_err());
        assert!(parse_user_theme(r#"{"id":"a b","label":"x"}"#).is_err());
        assert!(parse_user_theme(r#"{"id":"a","label":" "}"#).is_err());
        assert!(parse_user_theme(r#"{"id":"a","label":"A","extends":"nope"}"#).is_err());
    }

    #[test]
    fn dark_and_light_versions_find_each_other() {
        let other = |id: &str| counterpart(id).map(|t| t.id);
        for id in ["material", "graphite", "clean", "claude"] {
            let light = format!("{id}-light");
            assert_eq!(other(id), Some(light.as_str()));
            assert_eq!(other(&light), Some(id));
        }
        for id in ["midnight", "dawn", "blue-tech", "nope"] {
            assert_eq!(other(id), None);
        }
    }

    #[test]
    fn contributed_look_validates_against_the_enums() {
        let spec: ThemeSpec = serde_json::from_value(serde_json::json!({
            "id": "slate",
            "label": "Slate",
            "extends": "claude",
            "components": { "button": "ghost", "toolRow": "neon", "bogus": "x" },
            "layouts": ["focus", "nope", "focus", "rail"],
            "density": "airy"
        }))
        .unwrap();
        let look = spec_look(CLAUDE.look, "acme", &spec);
        assert_eq!(look.components.button, ButtonVariant::Ghost);
        // Invalid values fall back to the extended theme's.
        assert_eq!(look.components.tool_row, ToolRow::Compact);
        assert_eq!(look.layouts, &["focus", "rail"]);
        assert_eq!(look.density, Density::Airy);
        let bare: ThemeSpec =
            serde_json::from_value(serde_json::json!({ "id": "x", "label": "X" })).unwrap();
        assert_eq!(spec_look(MATERIAL.look, "acme", &bare), MATERIAL.look);
    }

    #[test]
    fn builtin_layouts_are_registered() {
        for t in THEMES {
            assert!(!t.look.layouts.is_empty(), "{}", t.id);
            for l in t.look.layouts {
                assert!(
                    super::super::layouts::find_layout(l).is_some(),
                    "{} offers {l}",
                    t.id
                );
            }
        }
        // Every theme offers at least four genuinely different layouts, its own look first.
        for t in THEMES {
            assert!(
                t.look.layouts.len() >= 4,
                "{} offers {}",
                t.id,
                t.look.layouts.len()
            );
        }
        assert_eq!(CLEAN.look.layouts[0], "rail");
        assert_eq!(CLAUDE.look.layouts[0], "sidebar");
        assert_eq!(MATERIAL.look.layouts[0], "classic");
        for t in [GRAPHITE, GRAPHITE_LIGHT, MATERIAL_LIGHT, BLUE_TECH] {
            assert_eq!(t.look.layouts[0], "classic", "{}", t.id);
        }
        assert_eq!(MIDNIGHT.look.layouts[0], "islands");
        assert_eq!(FOREST.look.layouts[0], "topbar");
        assert_eq!(DAWN.look.layouts[0], "dock");
        assert_eq!(PHOSPHOR.look.layouts[0], "workbench");
    }

    #[test]
    fn builtin_themes_keep_text_contrast() {
        for t in THEMES {
            let get = |k: &str| t.palette.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
            let bad = super::super::checks::contrast(get);
            assert!(bad.is_empty(), "{}: {bad:?}", t.id);
        }
    }

    #[test]
    fn every_builtin_theme_styles_the_peer_bubble() {
        for t in THEMES {
            for k in PEER_TOKENS {
                assert!(
                    t.peer.iter().any(|(n, v)| n == k && !v.is_empty()),
                    "{} misses {k}",
                    t.id
                );
            }
            assert!(
                t.peer.iter().all(|(n, _)| PEER_TOKENS.contains(n)),
                "{}",
                t.id
            );
        }
    }

    #[test]
    fn builtin_looks_differ_from_bracket() {
        for t in THEMES {
            assert_ne!(
                t.look.components,
                Components::BRACKET,
                "{} uses the Bracket defaults unchanged",
                t.id
            );
        }
    }
}

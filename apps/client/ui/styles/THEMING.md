# Theming the Rust client (contract v2)

A theme restyles the whole UI without touching behaviour: colour, shape and type, and also
structure. In Rust a theme is `{ palette, tokens, css, look }`, where `look` holds the typed
component variants, a base density and the layouts the theme offers (`src/theme/look.rs`,
`src/theme/layouts.rs`). Variants and the active layout reach CSS as `data-*` attributes on
`<html>`, so styling stays in CSS and no code branches on a theme id.

The visual layers apply in this order:

1. **Colour tokens**: written inline on `<html>` as `--<kebab-name>` (`src/theme/mod.rs::apply`).
2. **Shape / type / depth / motion tokens**: written into `<style id="frogg-theme">` at the end
   of `<head>` as `:root:root { --token: value; }`.
3. **Theme CSS**: raw CSS appended to the same `<style>`, after the tokens.

User preferences (Settings → Appearance: body and code font, density, motion) sit inline on
`<html>` and win over the theme.

`<html>` carries `data-theme="<id>"`, `data-scheme="dark|light"`, `data-corners="cut|round"` and
`data-ornaments="on|off"`. Scope theme CSS with `:root[data-theme="<id>"]`.

Built-in themes live in `src/theme/themes.rs` (`THEMES`). The base token values (the Bracket
look: cut corners, glow, gradients) are in `styles/theme.css`.

## Colour tokens

Palette keys (camelCase in a theme, kebab-case as CSS variables):

| Key                                | Role                                             |
| ---------------------------------- | ------------------------------------------------ |
| `bg`, `bg2`                        | app background, rail/sidebars                    |
| `panel`, `raise`                   | cards and panels, raised controls and menus      |
| `text`, `muted`, `faint`           | text: primary, secondary, tertiary               |
| `cyan`, `cyan2`, `deep`            | accent, accent text/hover, deep accent           |
| `mint`, `amber`, `coral`, `violet` | success, warning, danger, secondary hue          |
| `onAccent`, `onWarn`               | text on an accent / warning fill                 |
| `addText`, `delText`               | diff text                                        |
| `ink`, `shadow`                    | the base for washes and lines, the shadow colour |

Derived unless the theme pins them: `line`, `line2`, `wash`, `wash2`, `wash3`, `scrim`,
`coralWash`, `cyanWash`, `cyanWash2`, `cyanWash3`, `cyanDim`, `mintDim`. Also `syntax`
(`--syn-*`), `terminal` (`--term-*`) and workspace label tints (`--label-*`).

## Shape, type, depth and motion tokens

Token names are CSS variables without the `--`.

| Token                                                             | Bracket default                               | Meaning                                                                                     |
| ----------------------------------------------------------------- | --------------------------------------------- | ------------------------------------------------------------------------------------------- |
| `corners`                                                         | `cut`                                         | `round` turns every chamfered `.cut` shape into a rounded one (sets `data-corners`)         |
| `ornaments`                                                       | `on`                                          | `off` hides decoration: corner brackets, scanline textures, `.ornament`                     |
| `cut-k`                                                           | `1`                                           | chamfer multiplier (`0` under `corners: round`)                                             |
| `r-card`                                                          | `0px`                                         | cards, tool rows, composer, settings groups, panels                                         |
| `r-menu`                                                          | `0px`                                         | menus, popovers, sheets, palette, toasts                                                    |
| `r-button`                                                        | `0px`                                         | buttons, chip buttons, send                                                                 |
| `r-field`                                                         | `0px`                                         | inputs, search boxes, segmented controls                                                    |
| `r-chip`                                                          | `0px`                                         | chips, badges, pills, avatars                                                               |
| `r-row`                                                           | `0px`                                         | list rows, rail items, menu items, options                                                  |
| `r-cut`                                                           | `0px`                                         | any other cut shape under `corners: round`                                                  |
| `r-sm`, `r-md`                                                    | `4px`, `8px`                                  | small fixed radii                                                                           |
| `bw`                                                              | `1px`                                         | every 1px border                                                                            |
| `elev-1..3`                                                       | none / deep                                   | `box-shadow` elevation scale                                                                |
| `elev-drop-1..3`                                                  | deep                                          | `filter: drop-shadow` for shaped overlays                                                   |
| `glow`                                                            | `1`                                           | glow intensity: text-shadows, pulse rings, glow keyframes (`0` disables)                    |
| `accent-fill`                                                     | gradient                                      | primary fills (gradient buttons, active markers)                                            |
| `accent-bar`                                                      | gradient                                      | thin accent bars (rail glide, progress)                                                     |
| `accent-soft`                                                     | gradient                                      | selected rail item                                                                          |
| `banner-wash`                                                     | gradient                                      | banner background wash                                                                      |
| `font-body`, `font-display`, `font-mono`, `font-label`            | Inter / Space Grotesk / JetBrains Mono / mono | families                                                                                    |
| `fw-display`, `fw-strong`                                         | `600`                                         | weights                                                                                     |
| `text-scale`                                                      | `1`                                           | multiplies every font size                                                                  |
| `label-transform`, `label-tracking`, `label-size`, `label-weight` | uppercase, 1.6px, 10.5px, 400                 | small caps labels (`.t-label`, section titles)                                              |
| `motion`                                                          | `1`                                           | multiplies every transition and animation duration (`0` = instant)                          |
| `ease`, `ease-out`                                                | Bracket curves                                | the standard curve and the accelerate (exit) curve                                          |
| `ease-std`                                                        | `ease-out`                                    | curve for colour and state-layer transitions                                                |
| `ease-enter`, `ease-exit`                                         | `ease`, `ease-out`                            | overlay, toast and sheet enter and exit curves                                              |
| `dur-short`, `dur-medium`, `dur-long`                             | per site                                      | state layers and colour; toggles and indicators; large moves                                |
| `dur-enter`, `dur-exit`                                           | 160ms, 110ms                                  | menus, popovers, palette, toasts, sheets (exits: keep at or under 150ms, the unmount delay) |
| `dur-sheet-in`                                                    | 200ms                                         | bottom sheet enter                                                                          |
| `dur-glide`                                                       | 200ms (rail 450ms)                            | sliding indicators: rail, tabs, segments                                                    |
| `dur-flash`                                                       | per site                                      | success / failure tint fades                                                                |
| `dur-ripple`                                                      | unset                                         | press ripple (theme CSS)                                                                    |

Motion tokens left unset keep each site's own Bracket duration (`var(--dur-x, <original>)`), so
Graphite and Blue Tech are unchanged. Reduced motion (the OS setting or Settings → Appearance →
Motion off) still settles everything instantly under any theme.

## Spacing

`data-density` is `compact`, `comfortable` or `airy`: the theme's `look.density` unless the user
picked one in Settings → Appearance. It sets the spacing scale `--sp-1` … `--sp-6` and `--row-h`
(`styles/theme.css`).

## In a plugin's view

A plugin's view runs in a sandboxed frame that inherits nothing from the app, so the app hands it
the colour, shape, type, spacing and motion tokens above (`VIEW_TOKENS` in `src/theme/tokens.rs`)
as computed values: CSS variables on the view's `:root`, and `ctx.theme.tokens` in code. They are
sent again whenever the look changes. Renaming a token here breaks plugins; a test checks that
every name a view gets is in this file. `corners` and `ornaments` are attributes, not values, and
aren't sent, and the app's web fonts don't load in the sandbox.

## Component variants (`look.components`)

Each becomes `data-<attribute>` on `<html>`. Target them as `:root[data-button="ghost"] .btn`.
The first value is the Bracket default (`Components::BRACKET`). Every built-in theme departs from
it somewhere (a test checks this):

- Material (both schemes): `shape: pill`, `card: raised`, `tabs: segmented`, `chip: outline`,
  `row-hover: wash`; buttons stay `filled`.
- Graphite (both schemes): `button: hairline`, `tabs: underline`, `chip: outline`,
  `tool-row: compact`, density `compact`; shapes stay `cut`.
- Blue Tech: the Bracket HUD as is, plus `select-menu: cards`.
- Clean and Claude: see `CLEAN_LOOK` / `CLAUDE_LOOK` in `src/theme/themes.rs`.
- Midnight, Forest, Dawn and Phosphor: `MIDNIGHT_LOOK`, `FOREST_LOOK`, `DAWN_LOOK`, `PHOSPHOR_LOOK`.

`button: hairline` under `shape: cut` draws its ring along the chamfer (`.cut-stroke` polygon),
not as a square inset shadow.

| Attribute       | Values                                 | Styles                                                     |
| --------------- | -------------------------------------- | ---------------------------------------------------------- |
| `button`        | `filled`, `tonal`, `hairline`, `ghost` | `.btn`                                                     |
| `shape`         | `cut`, `round`, `pill`                 | buttons, chips, fields, menus                              |
| `select`        | `chip`, `field`, `inline-text`         | the select trigger (both model pickers)                    |
| `select-menu`   | `list`, `cards`                        | options on one line, or a title over a description         |
| `menu`          | `with-hints`, `plain`, `grouped`       | menus and popovers: hints, group headings, key footer      |
| `card`          | `outlined`, `raised`, `flat`           | tool rows, settings groups, panels                         |
| `tabs`          | `pill`, `underline`, `segmented`       | `.seg`, tab strips                                         |
| `chip`          | `soft`, `outline`, `text`              | composer chips, labels                                     |
| `row-hover`     | `bar`, `wash`, `none`                  | list rows                                                  |
| `msg-user`      | `bar`, `bubble`, `plain`               | `.tl-user`                                                 |
| `msg-assistant` | `unboxed`, `card`                      | `.tl-reply`                                                |
| `author`        | `head`, `none`                         | `.tl-reply-head` (provider name and mark over replies)     |
| `prose`         | `sans`, `serif`                        | `.tl-reply-body` face (`--font-prose` overrides the serif) |
| `tool-row`      | `boxed`, `line`, `compact`             | `.tool`; runs of tool calls group as one block             |
| `meter`         | `rings`, `bars`                        | the usage meter's gauges (`.um-gauge`)                     |

## Layouts

A layout is a registered unit, separate from palette and tokens: an id, a label, a description
and where the slots go. Every theme works with every layout; the first of `look.layouts`
is the one a theme opens in. In Settings → Appearance the user keeps that (Theme's own) or picks one layout,
which then stays whatever the theme (`frogg.next.layout`; empty is Theme's own).

Slots are the shared panels: `nav` (tool switcher), `sessions` (sessions list), `panels` (the
other tools' panels), `header`, `timeline`, `composer`, `status` and `usage` (the usage meter). A layout only arranges them;
it never reimplements one. The shell builds its tree from `layouts::Frame` and a test checks that
every registered layout mounts every slot (`every_layout_mounts_every_required_slot`).

| Id          | Label           | nav       | sessions  | header       | composer   | Also                        |
| ----------- | --------------- | --------- | --------- | ------------ | ---------- | --------------------------- |
| `classic`   | Rail and panel  | `rail`    | `column`  | `bar`        | `docked`   | default of most themes      |
| `sidebar`   | Sidebar         | `sidebar` | `column`  | `centered`   | `floating` | Claude, Midnight, Dawn      |
| `topbar`    | Top bar         | `top`     | `column`  | `breadcrumb` | `docked`   |                             |
| `tabs`      | Session tabs    | `rail`    | `tabs`    | `breadcrumb` | `docked`   |                             |
| `workbench` | Workbench       | `rail`    | `column`  | `breadcrumb` | `docked`   | `aside` at the `bottom`     |
| `split`     | Split           | `rail`    | `column`  | `breadcrumb` | `docked`   | `aside` at the `right`      |
| `control`   | Control room    | `top`     | `column`  | `breadcrumb` | `docked`   | wide list, `aside` at right |
| `islands`   | Islands         | `rail`    | `column`  | `centered`   | `floating` | `surface: islands`          |
| `dock`      | Dock            | `dock`    | `overlay` | `centered`   | `floating` |                             |
| `mirror`    | Right hand      | `rail`    | `column`  | `breadcrumb` | `docked`   | `side: right`               |
| `rail`      | Icon rail       | `rail`    | `column`  | `breadcrumb` | `inline`   | Clean                       |
| `focus`     | Focus           | `sidebar` | `overlay` | `centered`   | `floating` |                             |
| `palette`   | Command palette | `palette` | `column`  | `breadcrumb` | `inline`   |                             |

On `<html>`: `data-layout`, `data-nav` (`rail` | `sidebar` | `top` | `dock` | `palette`), `data-sessions`
(`column` | `overlay` | `tabs`), `data-side` (`left` | `right`), `data-surface` (`flush` | `islands`),
`data-aside` (`on` | `off`), `data-aside-place` (`right` | `bottom`), `data-header` (`bar` | `breadcrumb` | `centered`) and
`data-composer` (`docked` | `floating` | `inline`), `data-usage` (`header` | `composer`); widths as `--rail-w`, `--side-w`, `--tl-w`
(timeline column, gutters included) and `--tl-gutter`. A layout may also move the phone, docked
and desktop breakpoints (default 700, 900, 1100 px). Phones always use the tab layout.
Style by these values, not by `data-layout`: a custom layout has an id of its own. Derived for that: `data-pages` (`centred` | `start`, where Settings and other fixed-width pages sit),
`data-rail` (`slim` | `wide`), `data-col-search` and `data-list` (`quiet` | `full`).

What each value mounts:

- `nav: rail`: the icon rail. `sidebar`: the column's head lists New session and the tools
  (more under More), and can fold the column into a drawer. `top`: tools by name along the
  top. `dock`: a dock under the main pane. `palette`: a tool menu at the head of the column, and the
  command palette (Ctrl+K).
- `sessions: column`: the tool's panel beside the main pane. `overlay`: a drawer over it, opened
  from the top-left button. Narrow windows use the drawer whatever the layout.
- `sessions: tabs`: recent sessions as tabs over the main pane; the full list is the drawer.
- Status: the bottom bar, or the column's foot (the same `StatusBar`, restacked).
- `usage: header | composer`: the usage meter (context window, session tokens and cost, the
  provider account's 5-hour and weekly limits, with a detail popover) at the right of the
  header or in the composer's control bar. Both hosts mount; only the layout's place renders.
  Gauges carry `data-tone` (`ok` | `warn` | `crit` | `none`, from the Settings → Usage
  thresholds); theme them through `--um-ok`, `--um-warn`, `--um-crit`, `--um-none` and
  `--um-track`.

### Your own layouts

A `LayoutSpec` (`src/theme/layouts.rs`) is a layout as data: a plugin's `contributes.layouts[]`, or a
user's from the theme studio. `id` and `label` are required, the rest comes from `extends` (a
built-in id, default `classic`).

| Field                                              | Values                                      |
| -------------------------------------------------- | ------------------------------------------- |
| `nav`                                              | `rail`, `sidebar`, `top`, `dock`, `palette` |
| `sessions`                                         | `column`, `overlay`, `tabs`                 |
| `side`                                             | `left`, `right`                             |
| `header`                                           | `bar`, `breadcrumb`, `centered`             |
| `composer`                                         | `docked`, `floating`, `inline`              |
| `usage`                                            | `composer`, `header`                        |
| `surface`                                          | `flush`, `islands`                          |
| `aside`, `asidePlace`                              | `true` / `false`; `right`, `bottom`         |
| `columnSearch`, `statusInColumn`                   | `true` / `false`                            |
| `columnWidth`, `railWidth`, `gutter`, `asideWidth` | px, held to 220-520, 48-80, 12-64, 200-640  |
| `timelineWidth`                                    | px, held to 560-1600; `0` fills the pane    |

Unknown names and values are ignored. Any combination mounts every required slot (tested), and the
width where the column docks follows from the sizes. The id becomes `<owner>.<id>`; a theme of the
same owner names it by its own id in `layouts`.

## Class contract

These class names are stable; theme CSS may target them. Behaviour never depends on styling.

- Shell: `.rail`, `.ri` (rail item, `.on`), `.side`, `.main`, `.detail`, `.home`, `.palette`, `.toast`, `.snav` (sidebar head: `.snav-row`, `.snav-new`), `.col-search`, `.col-foot`, `.drawer-toggle`
- Timeline: `.chat-head`, `.chat-body`, `.tl-user`, `.tl-reply`, `.tl-reply-head`, `.tl-reply-body`, `.chat-composer`
- Surfaces: `.tool`, `.composer-box`, `.set-card`, `.set-section-t`, `.pn`, `.pn-card`, `.sheet`, `.floating`, `.menu`, `.menu-item`
- Controls: `.btn` with `.btn-solid`, `.btn-ghost`, `.btn-gradient`, `.btn-outline`, `.btn-tint`, `.btn-danger`, `.btn-bar`; `.input`, `.field-box`, `.seg`, `.seg-opt`, `.seg-pill`, `.chip`, `.chip-btn`, `.select`
- Usage: `.usage-slot` (`data-host`), `.usage-meter`, `.um-btn`, `.um-gauge`, `.um-ring`, `.um-bar`, `.um-cost`, `.um-pop`, `.um-row`
- Lists: `.srow`, `.srow2`, `.set-nav-item`, `.pn-row`, `.opt`
- Menus (`MenuList` / `MenuRow`, every menu and popover): `.mlist`, `.mrow` (`.mrow-ico`, `.mrow-body`, `.mrow-desc`, `.mrow-check`), `.menu-sep`, `.menu-keys`; selects: `.select`, `.select-menu`, `.opt-head`, and `.model-menu` on the shared model picker
- Checkbox and Switch: `.kcheck`, `.toggle`, `.toggle-knob`
- Text: `.t-body`, `.t-display`, `.t-mono`, `.t-label`
- Shapes: `.cut` (+ `.flip`, `.cut-stroke`) paints its fill from `--cut-bg` and stroke from `--cut-line`; the chamfer size is `--c`, the rounded radius `--cut-r`
- Decoration: `.brackets`, `.ornament`

## Contributing a theme from a plugin

A plugin with the `ui.contribute` capability declares themes in its manifest:

```json
{
  "capabilities": ["ui.contribute"],
  "contributes": {
    "themes": [
      {
        "id": "paper",
        "label": "Paper",
        "description": "Warm paper, square corners.",
        "scheme": "light",
        "extends": "material-light",
        "colors": { "bg": "#f4efe6", "panel": "#fbf8f2", "cyan": "#8a5a2b" },
        "tokens": { "r-card": "4px", "r-button": "4px", "font-body": "Georgia, serif" },
        "css": ":root[data-theme=\"acme.paper\"] .tool { border-width: 2px; }",
        "components": { "button": "hairline", "msgUser": "bubble", "toolRow": "line" },
        "layouts": ["rail", "palette"],
        "density": "comfortable"
      }
    ]
  }
}
```

- The full id is `<pluginId>.<id>`; scope CSS with it.
- Two themes of one owner with the ids `x` (dark) and `x-light` (light) show as one card in Settings,
  under the dark one's label.
- `extends` names a built-in theme; anything a theme leaves out comes from it (default
  `material` or `material-light` by `scheme`). Its CSS is inherited only when `extends` is set and the theme brings none.
- `colors`, `tokens`, `syntax`, `terminal`: string maps. Keys match `[A-Za-z0-9_.-]`, values may
  not contain `;`, `{`, `}` or `<`. `css` is capped at 64 KB. At most 10 themes per plugin.
- The client reads them from `plugins.get_contributions` when a host comes online and on every
  `plugins.changed`, and lists them in Settings → You → Theme. When the plugin goes away the
  stored choice falls back to Material and returns when the plugin does.
- `components`: variant per attribute (kebab or camelCase names). `layouts`: layout ids,
  default first: built-in ones, or the plugin's own from `contributes.layouts`. `density`:
  `compact` | `comfortable` | `airy`. Every value is validated against the enums: an unknown
  name or value is ignored and the `extends` theme's choice stands; no valid layout leaves the
  `extends` theme's layouts.
- Theme CSS is trusted like the plugin itself: it can restyle anything and load `url()`s.

## User themes and overrides

- Settings → Appearance → Your themes copies the active theme as a `ThemeSpec` (the JSON above,
  `themes::export_spec`) and adds pasted ones under `user.<id>` (`frogg.next.userThemes`, at
  most 24). A pasted theme's `css` is dropped; with `extends` it keeps that theme's CSS.
- Colour overrides (`ThemeChoice.overrides`, `#rrggbb`) belong to the theme they were set on:
  `ThemeStore::pick` sets them aside per theme id (`frogg.next.themeOverrides`) and restores
  them on return. Look overrides (session list) follow the user across themes.
- A contributed theme that changes `ink`, `bg`, `cyan`, `coral` or `mint` gets fresh washes and
  tints derived from it, unless it sets those itself; it does not keep the ones its `extends`
  theme pins.
- Every built-in palette is tested for contrast (`builtin_themes_keep_text_contrast`): text,
  muted and faint at 4.5:1 on every surface, accent and status colours at 3:1.

- A user's theme may carry `customLayouts` (layout specs); adding it saves them as the user's layouts
  (`frogg.next.userLayouts`, at most 24).
- The theme studio (`src/views/settings/studio`) edits a theme and its layout against a preview
  frame, `?preview=theme` (`src/state/preview.rs`).

## Default theme

`DEFAULT_THEME_ID` is `material` for fresh settings. A stored choice is never changed, so an
install that picked Clean (or was given it while Clean was the default) stays on Clean.

## Session list (#217)

Three component variants, set by a theme's `look.components` (plugins: `components`) and
pinned per user under Settings › Look › Session list (stored in `ThemeChoice.overrides`):

| Attribute           | Values                     | Default                     |
| ------------------- | -------------------------- | --------------------------- |
| `data-session-list` | `clean` \| `tech`          | `clean` (Blue Tech: `tech`) |
| `data-list-density` | `comfortable` \| `compact` | `comfortable`               |
| `data-status-icons` | `bang` \| `diamond`        | `bang`                      |

Tokens (defaults in `styles/session-list.css`; override any through a theme's `tokens` map):

- Spacing: `sl-pad-x`, `sl-row-pad`, `sl-row-gap`, `sl-row-h`, `sl-row-space`, `sl-radius`,
  `sl-nest-indent`, `sl-nest-h`, `sl-host-space`, `sl-group-space`, `sl-group-space-first`.
- Type: `sl-title-size`, `sl-title-weight`, `sl-sub-size`, `sl-host-size`, `sl-host-weight`,
  `sl-host-tracking`, `sl-project-size`, `sl-project-weight`, `sl-nest-title-size`, `sl-icon`,
  `sl-nest-icon`, `sl-logo`.
- Surfaces: `sl-unread-tint`, `sl-selected`, `sl-hover`.
- Status, per state `working | needs | failed | unread | idle`: `status-<state>` (colour),
  `status-icon-<state>` (an SVG `url()` used as a mask), `status-motion-<state>` (`spin`,
  `blink`, `pop` or `none`).

## Peer-message bubble

A message from another agent renders as a left-hand bubble styled only through these tokens.
Every built-in theme sets all of them in its `peer` list (`PEER_TOKENS` in
`src/theme/themes.rs`, enforced by a test); defaults are in `styles/theme.css`. A contributed
theme inherits its base theme's values and can override any of them in `tokens`.

| Token                | Meaning                          |
| -------------------- | -------------------------------- |
| `peer-bubble-bg`     | bubble background                |
| `peer-bubble-fg`     | bubble text                      |
| `peer-name`          | sender name above the bubble     |
| `peer-avatar-bg`     | initials avatar background       |
| `peer-avatar-fg`     | initials avatar text             |
| `peer-bubble-radius` | bubble `border-radius`           |
| `peer-bubble-border` | bubble left edge (`border-left`) |

# Projects tree v8 (t1–t4): variants on s1, "!" icon set

All: subtle subtitle (grey provider logo + account), status icons from `apps/client/ui/assets/status-icons` (7e3c36564) with `permission-alt.svg` ("!") for Needs attention, unread = green tint + semibold title + tick, selected = neutral 8% wash, subagents nested with their own status.

- t1: subtitle logo · account; time right on the title line; subagent subtitle only when its provider differs.
- t2: subtitle logo · account · time; nothing on the right, so titles get the full width.
- t3: two-line only when needed: project header shows the usual logo · account; rows get a subtitle only when they differ.
- t4: no host sections; subtitle logo · account · host; logo 14px at 70% opacity.

## Recommended default: t2 with the "!" set

- One left-aligned reading line per row (status, title) and one quiet line (who, how, when). The right edge is empty, so titles truncate least and nothing competes with the status column.
- Every row has the same shape, unlike t3 (row height depends on hidden defaults) and t4 (longer subtitles, louder logos).
- "!" over the diamond: the universal mark for attention, and at 16px its silhouette is distinct from ×, ✓ and the spinner. The diamond reads as a tag or node.
- Host stays a section header (it changes rarely and scopes everything below it).

## Proposal: status icons as theme tokens (no implementation)

Themes live in `apps/client/ui/src/theme/` (`themes.rs` `ThemeDef`/`ThemeSpec`, applied by `mod.rs::apply` as `--kebab` custom properties on `:root`; contract in `styles/THEMING.md`).

- Add non-colour tokens `status-icon-{working,needs,failed,unread,idle}` holding `url("data:image/svg+xml,…")` masks. The row paints them with `mask-image` over a colour token `status-{state}` that defaults to the palette (`cyan2`, `amber`, `coral`, `mint`, `faint`), so palettes recolour icons without redrawing them. Motion goes in `status-motion-{state}` (`spin` | `blink` | `pop` | `none`).
- Add a preset key `statusIcons` (`"bang"` default, `"diamond"`) to `ThemeDef`/`ThemeSpec`, resolved from a new `theme/status_icons.rs` holding the built-in sets. Plugin themes either pick a preset or override single `status-icon-*` tokens through the manifest `tokens` map they already have.
- Settings › Look gets an icon-set picker (and later uploads), stored in `ThemeChoice.overrides` like the existing per-token colours.

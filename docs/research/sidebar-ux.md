# Sidebar UX research: Projects tree (projects → sessions → subagents)

Context: three rounds rejected as cluttered (docs/renders/projects-tree{,-v2,-v3}). Root cause per review: not enough spacing.

## Findings

| Product | Session row | Type | Nesting | Status signal |
|---|---|---|---|---|
| Claude desktop | ~32px, single line, 8px radius | 14px regular; section labels 12px muted | Projects as quiet group labels, ~20px above each group | Almost none; title only, spinner when running |
| Paseo | ~44–48px, two lines (title + branch/meta) | 13–14px title, 11–12px muted meta | Project → workspace → sessions (tabs); can group by status | Small leading dot; status grouping (needs you / review / working / done) |
| Antigravity (Manager) | ~32–36px inbox rows | 13px | Group by project or status; empty headers hidden | Word label ("Idle", "Blocked") |
| Orca | ~32px | 13px | Project → worktree → agent | Working vs idle indicator only |
| Linear | 28px | 13px | 1 level, 12–16px indent | Count or dot, user-chosen |
| Cursor / Zed | 26–30px | 13px | Indent guides 1px at low opacity | Single dot or spinner |

- Every reference shows **one** status signal per row and hides metadata (owner, diff, PR, branch) until hover/selection.
- Rows are 28–36px with 2px gaps; groups separated by 16–24px whitespace, never by borders or lines.
- Title text is regular weight; hierarchy comes from size/colour and whitespace, not bold, rings or icons.
- Nested items: indent 20–28px, one step smaller and muted; no extra glyphs per child.
- Idle is the absence of a signal. Colour is reserved for working / needs you / failed.

Sources: paseo.sh/docs/workspaces, paseo.sh/changelog, antigravity.google/docs/changelog, developers.googleblog.com (Antigravity), github.com/stablyai/orca, betterstack.com/community/guides/ai/orca-ai, linear.app/blog/how-we-redesigned-the-linear-ui. Row metrics are measured/estimated from screenshots; Mobbin MCP was not available in this session.

## Spec

- Grid: 4px. Sidebar inset 8px; row inner padding 10px; radius 6px.
- Session row: 32px, one line, 13.5/20 regular, text at 82% of `--text` (selected: 100%).
- Subagent row: 28px, 12.5/20, `--muted`, indented 26px from the session row edge.
- Row gap: 2px. Project group: 28px header, 20px whitespace above, 4px below.
- Project header: 16px square avatar (4px radius), 12.5px semibold `--muted`, count right-aligned 11.5px `--faint`.
- Status: one 8px leading slot; 6px dot only when working (cyan, slow pulse), needs you (amber), failed (coral). Idle = empty.
- Hidden by default: owner, diff, PR/CI, branch, host. Time shows on hover/selected only (right, 11.5px `--faint`).
- No borders, brackets, rings or dividers between rows.

## Critique of current tree and v3

- Rows ~24px with 4px padding (v3) — below every reference; this is the clutter.
- Project header sits 4px above its first row: groups don't separate (Gestalt proximity broken).
- Bold/coloured titles used as status (n-series) — status competes with content on every row.
- Multiple signals per row in current tree: glyph + ring + owner + diff + PR + CI pill + branch line.
- Subagents get their own glyph + meta: nested level is as loud as the parent.
- Project avatar ring encodes CI — a second status system next to the row dots.
- Current tree's two-line rows show branch/host on every row: meta should be progressive disclosure.

## Directions (docs/renders/projects-tree-v4/)

- p1 Calm list: the spec as-is (Claude desktop feel).
- p2 Two-line: 48px session rows with a quiet branch line and visible time (Paseo/Orca).
- p3 Guide line: subagents hang off a faint 1px guide; working subagent tints its title instead of a dot (Zed/Linear).
- p4 Status word: no dots; right-aligned "Working / Needs you / Failed" only when it matters (Antigravity).

## Icon-per-status follow-up (p5–p7)

12px leading slot; working cyan, needs you amber, failed coral, done/unread green; idle empty. Everything else as p1.

- p5 Outline: 1.4px stroke icons (spinning arc, ?-circle, x-circle, check-circle).
- p6 Filled: solid discs with knocked-out glyphs; spinner is a filled arc.
- p7 Mono glyph: bare type glyphs (● pulse, ?, ✕, ✓), no containers.

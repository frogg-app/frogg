# Tasks board review

The Rust client's Tasks feature as it stands, compared with the boards people already know, and a plan to make it a first-party task board. This is a review and proposal only; nothing here is implemented yet.

## 1. What popular boards do well

These notes come from what we know of the products, not from new web research.

- **Linear**: dense but quiet cards. Each card has a title, a small ID, a priority glyph, an assignee avatar and labels as tiny chips. Descriptions never show on the card. Column headers show a status icon, a count, a `+` for quick add and a menu. Keyboard first: `C` creates, `J`/`K` move, `1`–`5` set status/priority, `Cmd+K` opens everything. Clicking a card opens a full issue page or a side peek. Display options (group by, sub-group or swimlanes, order by, which properties show) are saved per view. Columns can be collapsed or hidden, and empty ones fold away.
- **Jira**: swimlanes by assignee or epic, WIP limits per column (the header turns red past the limit), a quick-create input at the foot of each column, and a detail drawer on the right that keeps the board visible. The "Done" column auto-hides old items.
- **Trello**: direct manipulation. Drag cards and lists, "Add a card" sits at the bottom of every list, the card front shows badges (due date, checklist n/m, comments, members), and card covers carry colour. Its weakness is that it gets noisy with many labels.
- **GitHub Projects**: one dataset shown as several saved views (board, table, roadmap). Each view has its own filter, group, sort and visible fields; the filter bar uses a query syntax (`status:ready assignee:@me`). Column counts and limits sit in the header. Items link straight to PRs and branches, which is our closest analogue to linking agents and sessions.
- **Asana**: sections as columns, cards with an assignee avatar, a due date and subtask counts. Completing a task gives a satisfying check animation, and the detail pane slides in from the right.
- **ClickUp**: group by any field (status, assignee, priority), collapsible columns, a "Me mode", configurable card fields, and a per-view density toggle.
- **Notion**: the board is a view of a database. Card properties are toggled per view, and you can group by any select property. "Sub-group" gives swimlanes, and hidden groups collapse into a "Hidden groups" strip.

The patterns these share, and that we should adopt:

1. Cards are scannable: a title plus three or four glyph or badge properties, never prose.
2. Column headers have a count, a quick-add `+` and a collapse control.
3. Drag-and-drop is the main way to change status, with a keyboard equivalent.
4. Detail opens in a side peek or drawer, so the board stays in context.
5. A single dataset can be shown as a board or a list, with saved filter, group and sort.
6. Assignee (for us: agent or session) is a first-class property shown as an avatar.

## 2. What's wrong with ours

Files: `apps/client/ui/src/views/panels/tasks.rs` (left panel, board and cards), `apps/client/ui/src/state/tasks.rs` (store), `apps/client/ui/styles/panels.css` (lines ~676–800), and `apps/client/ui/src/shell/layout.rs` (`TasksPanel` in the left slot, `TodoBoard` in the main pane).

1. **The left list duplicates the board.** On wide layouts `TasksPanel` renders the same cards grouped by status (`TodoList`, tasks.rs ~304) next to `TodoBoard`. It even explains itself with a caption: "The board beside this shows the same to-dos by column…" (tasks.rs ~248). The panel should own navigation and filters (projects, saved views, counts), not a second copy of the data.
2. **Columns overflow.** `.pn-col` is `flex: 0 0 248px` with `overflow-x: auto` (panels.css ~775–790), but the cards have no `min-width: 0` or `overflow-wrap: anywhere`. One unbroken URL in a description (Discord links) stretches its column to the URL's full width. On the dev env's 1440px screenshot, Backlog is about 500px wide and only 2.5 columns fit. Even without that, seven columns at 248px plus gaps come to about 1.8k px. There's no collapse for empty or rarely used columns (Claimed, Blocked), and no fit-to-width mode. Quick fix: `.pn-col { min-width: 0 }` and `.pn-card-desc { overflow-wrap: anywhere }`.
3. **Cards are walls of text.**
   - The description is flattened into card text (`desc`, tasks.rs ~411) and clamped to two lines. Raw Discord URLs and post IDs end up as the most visible content.
   - Meta is shown as monospace text: priority word · category · project (tasks.rs ~440). Priority shows twice, as a dot and as a coloured word.
   - `last_progress.note` is printed verbatim as a mono line (tasks.rs ~451). It includes system noise such as "Claim released: agent archived".
   - The claim row shows an agent title or an 8-character ID in mono, but there's no avatar and no live state (running, waiting, idle).
4. **Moving cards needs tiny chevrons.** Status changes only happen through ‹ › buttons (`pn-moves`, tasks.rs ~452), one column at a time and visible on hover. There's no drag, no keyboard and no status menu on the card.
5. **Column headers are weak.** The count is a tiny mono `group-count`, the hint is only in a `title=` tooltip, and there's no `+` for quick add (creating goes through the panel's `+` and a modal `NewTodoSheet`).
6. **The detail view is a modal sheet** (`TodoDetailSheet`, tasks.rs ~687). It covers the board, so you can't triage while it's open.
7. **No views.** There's no list or table view on wide screens, no group-by (project, priority, category, agent), no sort, no density setting and no saved filters. The project filter and text query live in the panel but apply to the board invisibly.
8. **Empty states are bare.** Empty columns render nothing, and the board has no "first to-do" onboarding.
9. **No agent linkage in the UI.** Claims carry `agentId`, `sessionId`, `workspaceId` and `branch`, but the card can't jump to the session, start one, or show its live status.

## 3. Data model and RPCs today

Defined in `packages/protocol/src/todos/schemas.ts` and served by `packages/server/src/server/session/project-todos/project-todos-session.ts`. Storage is per project at `<root>/.frogg/todos/index.json`, with plans under `.frogg/todos/plans/<id>.md`.

- **Item fields:** `id`, `title`, `description` (markdown, up to 20k), `category` (nullable, up to 64), `priority` (low, medium, high, urgent), `status` (backlog, ready, claimed, in_progress, review, done, blocked), `allowParallel`, `claims[]` (`agentId`, `sessionId`, `workspaceId`, `branch`, `claimedAt`, `lastHeartbeat`, plus `stale` in views), `progress[]` (`at`, `agentId?`, `note`), `createdAt`, `updatedAt`, `planUpdatedAt`.
- **Summary projection:** `progressCount` and `lastProgress` instead of the full log. Detail adds `progress` and `plan`.
- **RPCs:** `project.todo.list`, `get`, `create`, `update`, `update_plan`, `set_status`, `release`, `delete` and `unsubscribe`, plus the `project.todo.changed` push.
- **Missing fields:** order or rank within a column, due date, labels (only a single `category`), assignee as a person, a source or link (e.g. the Discord post it came from), archive, and a kind for progress entries (system vs. agent note).

## 4. Proposal

### MVP

1. **Layout**
   - The left panel becomes navigation: a project list with per-project counts, an "All projects" entry, built-in views (All, Mine/Review, Active agents, Blocked) and the filter field.
   - Remove `TodoList` from wide layouts, and the explainer caption with it. Phones keep the List/Board toggle.
   - The main pane gets a toolbar: title, view switch (Board | List), filter chips, group-by, density and a "New to-do" button.
2. **Columns that fit**
   - Default columns are Backlog, Ready, In progress, Review and Done. Claimed folds into In progress (a claimed card shows the agent avatar). Blocked becomes a red badge and filter rather than a column, or a collapsed column.
   - Columns use `flex: 1 1 0; min-width: 220px; max-width: 320px`, so five fit at about 1280px.
   - Empty columns and Done can collapse to a 36px vertical strip showing the label and count (Linear/Notion style).
3. **Card redesign**, with three rows at most:
   - The title, up to two lines.
   - A property row of glyphs, not words: a priority icon (Linear-style bars, urgent as a filled alert), a category chip, a project chip only when "All projects" is shown, a plan icon if a plan exists, and a progress count.
   - A footer with the agent avatar or initial, a live status dot (running, waiting, idle, stopped) and a relative "updated 2h" time.
   - No description on the card by default. Comfortable density shows the first plain-text line with URLs stripped or shown as domain chips.
   - System progress notes are filtered out of `lastProgress` on the card.
   - The look follows the Rail polish bar: solid hairline borders (no dashed separators), the bracket highlight for the selected card, and Rail's hover and press motion.
4. **Drag-and-drop between columns** (pointer events, no JS library):
   - Lift with a slight scale and shadow; drop zones highlight; the move is applied optimistically and rolled back with a toast on error.
   - Keyboard: `[` and `]` move a card between columns, `1`–`4` set its priority.
   - The chevrons are replaced by a status menu on the card's `…`.
5. **Quick add per column:** a `+` in the column header opens an inline title input at the top of the column. Enter creates the card with that column's status, the current project and medium priority; Shift+Enter keeps the input open for the next one.
6. **Side peek detail drawer:**
   - A right drawer about 420px wide replaces the modal and keeps the board interactive.
   - It holds an editable title, a status/priority/category property grid, the markdown description (rendered with frogg-render, with links shown as link cards), the plan, a progress timeline that separates system events from agent notes, and the claims.
   - It also has a **Start session** button: it creates an agent in the project with the to-do as its prompt context and claims the to-do. Each claim gets an **Open session** button.
   - Esc closes the drawer, and J/K move to the next or previous card.
7. **Live agent status on cards:** join `claims[].agentId` against `app.agents` (already in the store) for the status dot and title. Stale claims show as a faint "stopped" avatar instead of text.
8. **Header counts:** a readable count next to each column label, plus a `+` and a `…` menu (collapse, sort).
9. **Empty states:**
   - An empty board shows a short "Create your first to-do" prompt with a quick-add field and a hint that agents can pick up Ready items.
   - An empty column shows a faint "Drop here" area.
10. **Motion:** cards enter with the existing `m-enter`, moves animate with a FLIP layout transition, and the drawer slides in on Rail's easing curve.

### Later

- List/table view with sortable columns and inline edit, and saved views per user (filter, group, sort, visible properties, density) stored in client settings.
- Group-by and swimlanes: project, priority, category or agent as row groups.
- WIP limit per column.
- Due dates, labels (multi), subtasks and checklists, and dependencies.
- Bulk select (shift-click) with bulk status and priority changes.
- A command palette with to-do actions and global "new to-do" (`C`).
- Archive for Done items older than N days.
- A timeline or activity view across projects.
- A card cover or source badge (the Discord icon for items that came from Discord).

## 5. Daemon and protocol changes

- **MVP-required:**
  - `rank` (a fractional index string) on items, plus `project.todo.move { id, status, beforeId?, afterId? }` (or `set_status` extended with a rank), so drag order persists.
  - `progress[].kind: "agent" | "system"` so the client can hide "Claim released…" noise. Until then, the client filters by known prefixes.
  - "Start session from to-do": either a server helper `project.todo.start_session { id, provider?, model? }` that creates the agent, claims the item and returns the agent ID, or the client composes the existing agent-create call with a to-do prompt followed by a claim. The server helper is preferred so the claim is atomic.
- **Later:**
  - `source { kind, url, label }` to keep Discord links out of `description`.
  - `dueAt`, `labels[]`, `parentId`, `archivedAt`.
  - Saved views stored server-side if they should sync between devices.
- **Rust daemon:** `apps/daemon-rs` has no `project.todo.*` handlers today. Today only the TypeScript server serves to-dos, so these RPCs need a port before the Rust daemon can replace it.
- **Feature gating:** every new RPC goes behind `server_info.features` (see the `frogg-daemon-rpc` skill).

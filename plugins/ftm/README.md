# FTM (Frogg Token Maxxing)

Frogg plugin `frogg.ftm` (API v2, daemon scope). Spends Claude weekly usage that would otherwise
expire at the reset on queued work, then stops that work just before the reset.

## How it works

Every `tickMinutes` (only when `enabled`):

1. Reads the Claude weekly window (utilization and `resets_at`) from the Claude CLI's OAuth
   token, the same source as the daemon's quota fetcher.
2. `decide()` in `src/budget.ts`:
   - **idle** outside the last `windowHours` before the reset;
   - **launch** inside it: remaining % (minus `reservePct`) over usable hours (until the kill
     margin) at the per-job rate gives the job count, capped at `maxConcurrency` (hard max 3);
   - **kill** within `killMarginMinutes` of the reset: cancels and archives every FTM agent.
     The per-job rate starts at `pctPerJobHour` and blends in the rate observed while jobs ran.
3. Picks jobs (`src/queue.ts`): to-dos in `projectIds` with category `todoCategory` (default
   `ftm`), status ready/backlog and no live claim, by priority; then `reviews` targets.
4. Starts one Claude agent per job (`labels.role=ftm`) in `workspaceId`. The prompt has it
   claim the to-do, make its own `git worktree` on `branchPrefix<job>`, push and open an MR/PR
   (or write a review doc). It must not merge or release.

**Opt-in and dry run by default:** `enabled=false`, `dryRun=true`. In dry run every decision is
logged and shown by `ftm.status`; nothing is started or killed.

Commands: `ftm.status`, `ftm.tick` (runs once even when disabled), `ftm.killAll`.

## Develop

```bash
npm install && npm run build
npm test                    # budget/scheduling tests (node:test, no deps)
frogg plugins link .
```

## Limits

- Claude only. Credentials from `<claudeConfigDir>/.credentials.json`; macOS keychain not read.
- The plugin API cannot create workspaces, so jobs share `workspaceId` and isolate themselves
  with `git worktree add`. A `workspaces.create` API would let each job get its own Frogg workspace.
- The weekly window is account-wide: other usage in the window also counts against the budget.

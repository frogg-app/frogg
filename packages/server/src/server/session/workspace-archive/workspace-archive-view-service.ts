import { lstat } from "fs/promises";
import type { PersistedWorkspaceRecord } from "../../workspace-registry.js";
import { duBytes } from "../../host/worktree-inventory.js";
import { runGitCommand } from "../../../utils/run-git-command.js";
import { deleteFroggWorktree } from "../../../utils/worktree.js";
import {
  archiveSnapshotRef,
  deleteArchiveSnapshot,
  findBuildOutputDirs,
  pruneBuildOutput,
  snapshotWorktree,
} from "../../../utils/worktree-archive-disk.js";

export type ArchiveDiskState = "full" | "pruned" | "shelved";
export type ArchiveAction = "prune" | "shelve" | "delete";

export interface ArchiveEntry {
  workspaceId: string;
  projectId: string;
  title: string;
  branch: string | null;
  cwd: string;
  archivedAt: string;
  state: ArchiveDiskState;
  /** Bytes on disk; null while unmeasured. */
  bytes: number | null;
  /** Bytes in build output (reclaimable by prune); null while unmeasured. */
  buildBytes: number | null;
  pinned: boolean;
  unpushedCommits: number;
  hasSnapshot: boolean;
  merged: boolean;
  /** Eligible for final deletion: archived ≥ 30 days and unguarded. */
  eligible: boolean;
}

export interface ArchiveActionResult {
  workspaceId: string;
  ok: boolean;
  error: string | null;
}

export const DELETE_ELIGIBLE_AFTER_MS = 30 * 24 * 60 * 60 * 1000;
export const AUTO_SHELVE_AFTER_MS = 7 * 24 * 60 * 60 * 1000;
const SIZE_TTL_MS = 30 * 60 * 1000;

export interface WorkspaceArchiveViewDeps {
  froggHome?: string;
  worktreesRoot?: string;
  listWorkspaces: () => Promise<PersistedWorkspaceRecord[]>;
  removeWorkspaceRecord: (workspaceId: string) => Promise<void>;
  /** Mark a workspace record archived (used by the one-time ghost migration). */
  archiveWorkspaceRecord?: (workspaceId: string, archivedAt: string) => Promise<void>;
  /** Stored agent records' cwd and archived state (ghost detection). */
  listAgentRecords?: () => Promise<Array<{ cwd: string; archivedAt?: string | null }>>;
  /** Delete archived agent records whose cwd belongs to this workspace. */
  removeAgentsForWorkspace?: (workspace: PersistedWorkspaceRecord) => Promise<void>;
  now?: () => number;
}

interface SizeCacheEntry {
  at: number;
  bytes: number | null;
  buildBytes: number | null;
}

export function isGuarded(entry: Pick<ArchiveEntry, "pinned" | "unpushedCommits" | "hasSnapshot">) {
  return entry.pinned || entry.unpushedCommits > 0 || entry.hasSnapshot;
}

export function createWorkspaceArchiveViewService(deps: WorkspaceArchiveViewDeps) {
  const sizes = new Map<string, SizeCacheEntry>();
  const now = () => deps.now?.() ?? Date.now();

  async function exists(path: string): Promise<boolean> {
    return (await lstat(path).catch(() => null)) !== null;
  }

  function rootOf(workspace: PersistedWorkspaceRecord): string {
    return workspace.worktreeRoot ?? workspace.cwd;
  }

  function repoOf(workspace: PersistedWorkspaceRecord): string | null {
    return workspace.mainRepoRoot ?? null;
  }

  async function measure(root: string, refresh: boolean): Promise<SizeCacheEntry> {
    const cached = sizes.get(root);
    if (!refresh && cached && now() - cached.at < SIZE_TTL_MS) return cached;
    const [bytes, buildDirs] = await Promise.all([duBytes(root), findBuildOutputDirs(root)]);
    let buildBytes: number | null = 0;
    for (const dir of buildDirs) {
      const size = await duBytes(dir);
      if (size === null) {
        buildBytes = null;
        break;
      }
      buildBytes += size;
    }
    const entry = { at: now(), bytes, buildBytes };
    sizes.set(root, entry);
    return entry;
  }

  async function gitFacts(workspace: PersistedWorkspaceRecord) {
    const repo = repoOf(workspace) ?? rootOf(workspace);
    const facts = { unpushedCommits: 0, hasSnapshot: false, merged: false };
    if (!(await exists(repo))) return facts;
    const snap = await runGitCommand(
      ["rev-parse", "--verify", "--quiet", archiveSnapshotRef(workspace.workspaceId)],
      { cwd: repo, acceptExitCodes: [0, 1], timeout: 15_000 },
    ).catch(() => null);
    facts.hasSnapshot = snap?.exitCode === 0;
    const branch = workspace.branch;
    if (!branch) return facts;
    // Commits on the branch that no remote branch contains.
    const ahead = await runGitCommand(
      ["rev-list", "--count", `refs/heads/${branch}`, "--not", "--remotes"],
      { cwd: repo, acceptExitCodes: [0, 128], timeout: 15_000 },
    ).catch(() => null);
    if (ahead?.exitCode === 0)
      facts.unpushedCommits = Number.parseInt(ahead.stdout.trim(), 10) || 0;
    const base = workspace.baseBranch ?? "main";
    for (const ref of [`refs/remotes/origin/${base}`, `refs/heads/${base}`]) {
      const merged = await runGitCommand(
        ["merge-base", "--is-ancestor", `refs/heads/${branch}`, ref],
        { cwd: repo, acceptExitCodes: [0, 1, 128], timeout: 15_000 },
      ).catch(() => null);
      if (merged?.exitCode === 0) {
        facts.merged = true;
        // Merged commits are not "unpushed work" in any meaningful sense.
        facts.unpushedCommits = 0;
        break;
      }
    }
    return facts;
  }

  async function describe(
    workspace: PersistedWorkspaceRecord,
    refresh: boolean,
  ): Promise<ArchiveEntry> {
    const root = rootOf(workspace);
    const onDisk = await exists(root);
    const size = onDisk ? await measure(root, refresh) : { bytes: 0, buildBytes: 0, at: now() };
    const facts = await gitFacts(workspace);
    let state: ArchiveDiskState = "pruned";
    if (!onDisk) state = "shelved";
    else if (size.buildBytes !== null && size.buildBytes > 0) state = "full";
    const archivedAt = workspace.archivedAt ?? workspace.updatedAt;
    const pinned = workspace.pinnedAt !== null;
    const entry: ArchiveEntry = {
      workspaceId: workspace.workspaceId,
      projectId: workspace.projectId,
      title: workspace.title ?? workspace.displayName,
      branch: workspace.branch,
      cwd: workspace.cwd,
      archivedAt,
      state,
      bytes: size.bytes,
      buildBytes: size.buildBytes,
      pinned,
      ...facts,
      eligible: false,
    };
    const age = now() - Date.parse(archivedAt);
    entry.eligible =
      !isGuarded(entry) &&
      (age >= DELETE_ELIGIBLE_AFTER_MS || (facts.merged && !facts.hasSnapshot));
    return entry;
  }

  async function archived(): Promise<PersistedWorkspaceRecord[]> {
    return (await deps.listWorkspaces()).filter(
      (workspace) => workspace.archivedAt !== null && workspace.kind !== "local_checkout",
    );
  }

  async function list(options: { refresh?: boolean } = {}): Promise<ArchiveEntry[]> {
    const records = await archived();
    const entries: ArchiveEntry[] = [];
    // du is disk-bound; a small pool keeps the host responsive.
    const queue = [...records];
    await Promise.all(
      Array.from({ length: 3 }, async () => {
        for (let next = queue.shift(); next; next = queue.shift()) {
          entries.push(await describe(next, options.refresh === true));
        }
      }),
    );
    return entries.sort((a, b) => (b.bytes ?? 0) - (a.bytes ?? 0));
  }

  async function prune(workspace: PersistedWorkspaceRecord): Promise<void> {
    if (workspace.kind !== "worktree" || !workspace.isFroggOwnedWorktree) {
      throw new Error("Only Frogg worktrees can be cleared");
    }
    await pruneBuildOutput(rootOf(workspace));
    sizes.delete(rootOf(workspace));
  }

  async function shelve(workspace: PersistedWorkspaceRecord): Promise<void> {
    const root = rootOf(workspace);
    if (workspace.kind !== "worktree" || !workspace.isFroggOwnedWorktree) {
      throw new Error("Only Frogg worktrees can be shelved");
    }
    if (!workspace.branch)
      throw new Error("No branch is recorded, so this can't be restored later");
    if (!(await exists(root))) return;
    // Snapshot first; a failed snapshot aborts the shelve so nothing is lost.
    await snapshotWorktree(root, workspace.workspaceId);
    await deleteFroggWorktree({
      cwd: repoOf(workspace),
      worktreePath: root,
      teardownCwds: [],
      froggHome: deps.froggHome,
      worktreesBaseRoot: deps.worktreesRoot,
    });
    sizes.delete(root);
  }

  async function remove(workspace: PersistedWorkspaceRecord): Promise<void> {
    const root = rootOf(workspace);
    const repo = repoOf(workspace);
    if (workspace.kind === "worktree" && workspace.isFroggOwnedWorktree && (await exists(root))) {
      await deleteFroggWorktree({
        cwd: repo,
        worktreePath: root,
        teardownCwds: [],
        froggHome: deps.froggHome,
        worktreesBaseRoot: deps.worktreesRoot,
      });
    }
    if (repo && (await exists(repo))) {
      await deleteArchiveSnapshot(repo, workspace.workspaceId);
      if (workspace.branch && workspace.kind === "worktree") {
        // -d (not -D): git refuses unless merged. Unmerged branches stay; the
        // guard already made the user tick them, and a branch costs nothing.
        await runGitCommand(["branch", "-d", workspace.branch], {
          cwd: repo,
          acceptExitCodes: [0, 1],
          timeout: 15_000,
        }).catch(() => undefined);
      }
    }
    await deps.removeAgentsForWorkspace?.(workspace);
    await deps.removeWorkspaceRecord(workspace.workspaceId);
    sizes.delete(root);
  }

  async function apply(input: {
    workspaceIds: string[];
    action: ArchiveAction;
    confirmGuarded?: string[];
  }): Promise<ArchiveActionResult[]> {
    const records = new Map((await archived()).map((w) => [w.workspaceId, w]));
    const confirmed = new Set(input.confirmGuarded ?? []);
    const results: ArchiveActionResult[] = [];
    for (const workspaceId of input.workspaceIds) {
      const workspace = records.get(workspaceId);
      if (!workspace) {
        results.push({ workspaceId, ok: false, error: "Not an archived session" });
        continue;
      }
      try {
        if (input.action === "prune") await prune(workspace);
        else if (input.action === "shelve") await shelve(workspace);
        else {
          const entry = await describe(workspace, false);
          if (isGuarded(entry) && !confirmed.has(workspaceId)) {
            throw new Error("Pinned or holds unpushed work; confirm it to delete");
          }
          await remove(workspace);
        }
        results.push({ workspaceId, ok: true, error: null });
      } catch (error) {
        results.push({
          workspaceId,
          ok: false,
          error: error instanceof Error ? error.message : String(error),
        });
      }
    }
    return results;
  }

  /** Policy pass: shelve archived worktrees idle in the archive past the threshold. */
  async function autoShelve(): Promise<string[]> {
    const shelved: string[] = [];
    for (const workspace of await archived()) {
      if (workspace.kind !== "worktree" || !workspace.isFroggOwnedWorktree || !workspace.branch) {
        continue;
      }
      if (workspace.pinnedAt) continue;
      const archivedAt = Date.parse(workspace.archivedAt ?? "");
      if (!Number.isFinite(archivedAt) || now() - archivedAt < AUTO_SHELVE_AFTER_MS) continue;
      if (!(await exists(rootOf(workspace)))) continue;
      try {
        await shelve(workspace);
        shelved.push(workspace.workspaceId);
      } catch {
        // Leave it on disk; the view still lists it.
      }
    }
    return shelved;
  }

  /**
   * One-time migration (slice 7): active worktree workspaces whose every agent was archived
   * (the Rust client used to archive only the agent) become archived, with a snapshot and
   * their build output pruned. Workspaces with no agent records are left alone: they may be
   * fresh and waiting for their first agent.
   */
  async function migrateGhosts(): Promise<string[]> {
    if (!deps.archiveWorkspaceRecord || !deps.listAgentRecords) return [];
    const agents = await deps.listAgentRecords();
    const migrated: string[] = [];
    for (const workspace of await deps.listWorkspaces()) {
      if (workspace.archivedAt !== null || workspace.kind !== "worktree") continue;
      if (!workspace.isFroggOwnedWorktree) continue;
      const root = rootOf(workspace);
      const mine = agents.filter((a) => a.cwd === root || a.cwd.startsWith(root + "/"));
      if (mine.length === 0 || mine.some((a) => !a.archivedAt)) continue;
      const latest = mine
        .map((a) => a.archivedAt ?? "")
        .sort()
        .at(-1);
      try {
        if (await exists(root)) {
          await snapshotWorktree(root, workspace.workspaceId).catch(() => null);
          await pruneBuildOutput(root);
        }
        await deps.archiveWorkspaceRecord(
          workspace.workspaceId,
          latest || new Date(now()).toISOString(),
        );
        migrated.push(workspace.workspaceId);
      } catch {
        // Leave it; the next start retries only if the marker wasn't written.
      }
    }
    return migrated;
  }

  return { list, apply, autoShelve, migrateGhosts };
}

export type WorkspaceArchiveViewService = ReturnType<typeof createWorkspaceArchiveViewService>;

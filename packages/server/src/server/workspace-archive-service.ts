import { rm } from "node:fs/promises";
import { pruneBuildOutput, snapshotWorktree } from "../utils/worktree-archive-disk.js";
import { resolve } from "node:path";

import type { Logger } from "pino";

import type { AgentManager } from "./agent/agent-manager.js";
import type { AgentStorage, StoredAgentRecord } from "./agent/agent-storage.js";
import type { WorkspaceGitService } from "./workspace-git-service.js";
import type { ForgeService } from "../services/forge-service.js";
import {
  deleteFroggWorktree,
  isFroggOwnedWorktreeCwd,
  runWorktreeTeardownCommands,
  WorktreeTeardownError,
} from "../utils/worktree.js";
import type { TerminalManager } from "../terminal/terminal-manager.js";
import type {
  PersistedWorkspaceRecord,
  WorkspaceArchiveContext,
  WorkspaceRegistry,
} from "./workspace-registry.js";
import { createRealpathAwarePathMatcher } from "../utils/path.js";
import { runWithGitCommandPriority } from "../utils/run-git-command.js";
import type { AgentTimelineRow } from "./agent/agent-timeline-store-types.js";
import {
  checkCheckoutSafeToRemove,
  ownedUploadDirs,
  readArchiveBundle,
  writeArchiveBundle,
  type ArchiveAttachment,
  type ArchiveBundleAgent,
} from "./workspace-archive-bundle.js";

export type ActiveWorkspaceRef = Pick<
  PersistedWorkspaceRecord,
  "workspaceId" | "cwd" | "kind" | "worktreeRoot" | "isFroggOwnedWorktree" | "mainRepoRoot"
>;

export interface ArchiveDependencies {
  froggHome?: string;
  // Base directory that may hold worktrees across repositories.
  froggWorktreesBaseRoot?: string;
  github: ForgeService;
  workspaceGitService: Pick<WorkspaceGitService, "getSnapshot">;
  agentManager: Pick<AgentManager, "listAgents" | "getAgent" | "archiveAgent" | "archiveSnapshot">;
  agentStorage: Pick<AgentStorage, "listByWorkspace">;
  // Resolves the worktree at a path to its workspaceId for archive-by-path. The
  // path uniquely identifies a worktree workspace; this is a directory lookup for
  // the archive target, not status/ownership.
  findWorkspaceIdForCwd: (cwd: string) => Promise<string | null>;
  getWorkspace?: (workspaceId: string) => Promise<PersistedWorkspaceRecord | null>;
  // Active (non-archived) workspaces, used to decide whether the workspace being
  // archived is the last reference to its backing worktree directory, and to
  // break a same-cwd tie in favor of the worktree-kind record when archiving by
  // path (no explicit workspaceId).
  listActiveWorkspaces: () => Promise<ActiveWorkspaceRef[]>;
  archiveWorkspaceRecord: (workspaceId: string) => Promise<void>;
  emitWorkspaceUpdatesForWorkspaceIds: (workspaceIds: Iterable<string>) => Promise<void>;
  markWorkspaceArchiving: (workspaceIds: Iterable<string>, archivingAt: string) => void;
  clearWorkspaceArchiving: (workspaceIds: Iterable<string>) => void;
  killTerminalsForWorkspace: (workspaceId: string) => Promise<void>;
  stopWorkspaceSetup?: (workspaceId: string) => Promise<void>;
  /**
   * Archive cleanup (daemon setting `archiveCleanup`, on by default). When set, archive writes
   * the chat out as text plus a compressed session bundle under `<froggHome>/archives/<id>`,
   * and removes the checkout of a Frogg-owned worktree when nothing would be lost (clean tree,
   * every commit on a remote). Unsafe checkouts are kept.
   */
  archiveCleanup?: {
    readTimeline: (agentId: string) => Promise<AgentTimelineRow[]>;
    /**
     * Deletes a session's records once its archive is written and read back. The session
     * lives on in the archive zip; restore puts it back.
     */
    purgeSession?: (agentId: string) => Promise<void>;
  };
  sessionLogger?: Logger;
}

export interface KillTerminalsForWorkspaceDependencies {
  detachTerminalStream?: (terminalId: string, options: { emitExit: boolean }) => void;
  sessionLogger: Logger;
  terminalManager: TerminalManager | null;
}

export type ArchiveScope =
  | { kind: "workspace"; workspaceId: string }
  | { kind: "worktree"; targetPath: string };

export interface ArchiveResult {
  archivedAgentIds: string[];
  archivedWorkspaceIds: string[];
  /** True when archive ran its disk step (snapshot + build-output prune, or checkout removal). */
  removedDirectory: boolean;
  /** Set when archive cleanup wanted to remove the checkout but kept it to protect work. */
  checkoutKeptReason?: "uncommitted" | "unpushed" | "unknown";
  /** Where archive cleanup wrote the chat transcript and session bundle (first workspace). */
  archiveDir?: string;
  /** True when the checkout was removed from disk (not just pruned). */
  checkoutRemoved?: boolean;
}

export interface ArchiveByScopeRequest {
  scope: ArchiveScope;
  requestId: string;
  /**
   * Remove the checkout instead of keeping it with build output pruned. Only for throwaway
   * worktrees the daemon created itself (auto-archive after the first turn). Uncommitted state
   * is still snapshotted to refs/frogg/archive/<id> first.
   */
  removeCheckout?: boolean;
}

export async function requireActiveWorkspaceForArchive(
  dependencies: Pick<ArchiveDependencies, "listActiveWorkspaces">,
  workspaceId: string,
): Promise<ActiveWorkspaceRef> {
  const workspace = (await dependencies.listActiveWorkspaces()).find(
    (candidate) => candidate.workspaceId === workspaceId,
  );
  if (!workspace) {
    throw new Error(`Workspace not found: ${workspaceId}`);
  }
  return workspace;
}

interface BackingDirectory {
  path: string;
  isFroggOwnedWorktree: boolean;
  mainRepoRoot: string | null;
  froggWorktreesRoot: string | null;
}

interface ArchiveTarget {
  backing: BackingDirectory | null;
  teardownTargets: Array<{ workspaceId: string | null; cwd: string }>;
  setupWorkspaceIds: string[];
  workspaceIds: string[];
}

export async function resolveWorkspaceIdAtPath(
  dependencies: Pick<ArchiveDependencies, "findWorkspaceIdForCwd" | "listActiveWorkspaces">,
  targetPath: string,
): Promise<string | null> {
  const matchesTarget = createRealpathAwarePathMatcher(targetPath);
  const activeWorkspaces = await dependencies.listActiveWorkspaces();
  const exactMatches = activeWorkspaces.filter((workspace) => matchesTarget(workspace.cwd));
  const worktreeMatch = exactMatches.find((workspace) => workspace.kind === "worktree");
  if (worktreeMatch) {
    return worktreeMatch.workspaceId;
  }
  return dependencies.findWorkspaceIdForCwd(targetPath);
}

// Resolves the in-scope record set, tears each down
// (agents + terminals + record), then removes the backing directory iff it is
// Frogg-owned AND no active workspace still references it.
export async function archiveByScope(
  dependencies: ArchiveDependencies,
  request: ArchiveByScopeRequest,
): Promise<ArchiveResult> {
  return runWithGitCommandPriority("high", () => archiveByScopeWithPriority(dependencies, request));
}

async function archiveByScopeWithPriority(
  dependencies: ArchiveDependencies,
  request: ArchiveByScopeRequest,
): Promise<ArchiveResult> {
  const target = await resolveArchiveTarget(dependencies, request.scope);
  const targetWorkspaceIds = target.workspaceIds;

  await stopWorkspaceSetups(dependencies, target.setupWorkspaceIds, request.requestId);

  if (targetWorkspaceIds.length > 0) {
    dependencies.markWorkspaceArchiving(targetWorkspaceIds, new Date().toISOString());
  }

  let removedDirectory = false;

  try {
    if (targetWorkspaceIds.length > 0) {
      await dependencies.emitWorkspaceUpdatesForWorkspaceIds(targetWorkspaceIds);
    }

    let archiveDir: string | undefined;
    let written: WrittenArchive[] = [];
    if (dependencies.archiveCleanup && dependencies.froggHome) {
      written = await writeArchiveBundles(dependencies, targetWorkspaceIds, request.requestId);
      archiveDir = written[0]?.dir;
    }

    const { archivedAgents, archivedWorkspaceIds } = await archiveTargetRecords(
      dependencies,
      targetWorkspaceIds,
      request.requestId,
    );

    await purgeArchivedSessions(dependencies, written, archivedWorkspaceIds, request.requestId);

    if (target.backing?.mainRepoRoot) {
      try {
        await dependencies.workspaceGitService.getSnapshot(target.backing.mainRepoRoot, {
          force: true,
          reason: "archive-worktree",
        });
      } catch (error) {
        dependencies.sessionLogger?.warn(
          { err: error, cwd: target.backing.mainRepoRoot, requestId: request.requestId },
          "Failed to force-refresh workspace git snapshot after archiving",
        );
      }
    }

    let checkoutKeptReason: ArchiveResult["checkoutKeptReason"];
    let effectiveRequest = request;
    if (
      !request.removeCheckout &&
      dependencies.archiveCleanup &&
      target.backing?.isFroggOwnedWorktree
    ) {
      const safety = await checkCheckoutSafeToRemove(target.backing.path);
      if (safety.safe) {
        effectiveRequest = { ...request, removeCheckout: true };
      } else {
        checkoutKeptReason = safety.reason;
        dependencies.sessionLogger?.warn(
          { targetPath: target.backing.path, reason: safety.reason, requestId: request.requestId },
          "Archive cleanup kept the checkout: it holds work that isn't on a remote",
        );
      }
    }

    if (target.backing !== null) {
      removedDirectory = await maybeRemoveDirectory(
        dependencies,
        effectiveRequest,
        target,
        archivedWorkspaceIds,
      );
    }

    return {
      archivedAgentIds: Array.from(archivedAgents),
      archivedWorkspaceIds,
      removedDirectory,
      ...(checkoutKeptReason ? { checkoutKeptReason } : {}),
      ...(archiveDir ? { archiveDir } : {}),
      checkoutRemoved: removedDirectory && effectiveRequest.removeCheckout === true,
    };
  } finally {
    if (targetWorkspaceIds.length > 0) {
      dependencies.clearWorkspaceArchiving(targetWorkspaceIds);
      await dependencies.emitWorkspaceUpdatesForWorkspaceIds(targetWorkspaceIds);
    }
  }
}

interface WrittenArchive {
  workspaceId: string;
  dir: string;
  agentIds: string[];
  attachments: ArchiveAttachment[];
}

async function writeArchiveBundles(
  dependencies: ArchiveDependencies,
  workspaceIds: string[],
  requestId: string,
): Promise<WrittenArchive[]> {
  const cleanup = dependencies.archiveCleanup;
  const froggHome = dependencies.froggHome;
  if (!cleanup || !froggHome) return [];
  const written: WrittenArchive[] = [];
  for (const workspaceId of workspaceIds) {
    try {
      const records = await dependencies.agentStorage.listByWorkspace(workspaceId);
      if (records.length === 0) continue;
      // A re-archive (archived, restored, archived again) must not lose a chat whose history
      // didn't load this time: an empty timeline falls back to the one already archived.
      const previous = await readArchiveBundle(froggHome, workspaceId);
      const agents: ArchiveBundleAgent[] = [];
      for (const record of records) {
        let timeline = await cleanup.readTimeline(record.id).catch(() => []);
        if (timeline.length === 0) {
          timeline = previous?.agents.find((a) => a.record.id === record.id)?.timeline ?? [];
        }
        agents.push({ record, timeline });
      }
      const workspace = (await dependencies.getWorkspace?.(workspaceId)) ?? null;
      const result = await writeArchiveBundle({
        froggHome,
        bundle: {
          version: 1,
          workspaceId,
          archivedAt: new Date().toISOString(),
          workspace: workspace
            ? {
                cwd: workspace.cwd,
                branch: workspace.branch ?? null,
                title: workspace.displayName ?? null,
              }
            : null,
          agents,
        },
      });
      written.push({
        workspaceId,
        dir: result.dir,
        agentIds: records.map((r) => r.id),
        attachments: result.attachments,
      });
    } catch (error) {
      dependencies.sessionLogger?.warn(
        { err: error, workspaceId, requestId },
        "Failed to write archive bundle; continuing archive",
      );
    }
  }
  return written;
}

/**
 * Deletes the session records and Frogg-owned upload folders that a verified archive zip now
 * holds. Only for workspaces whose archive actually completed.
 */
async function purgeArchivedSessions(
  dependencies: ArchiveDependencies,
  written: WrittenArchive[],
  archivedWorkspaceIds: string[],
  requestId: string,
): Promise<void> {
  const purge = dependencies.archiveCleanup?.purgeSession;
  const froggHome = dependencies.froggHome;
  if (!purge || !froggHome) return;
  const archived = new Set(archivedWorkspaceIds);
  for (const archive of written) {
    if (!archived.has(archive.workspaceId)) continue;
    for (const agentId of archive.agentIds) {
      await purge(agentId).catch((error: unknown) => {
        dependencies.sessionLogger?.warn(
          { err: error, agentId, requestId },
          "Failed to delete an archived session's records",
        );
      });
    }
    for (const dir of ownedUploadDirs(froggHome, archive.attachments)) {
      await rm(dir, { recursive: true, force: true }).catch(() => undefined);
    }
  }
}

async function resolveArchiveTarget(
  dependencies: ArchiveDependencies,
  scope: ArchiveScope,
): Promise<ArchiveTarget> {
  const activeWorkspaces = await dependencies.listActiveWorkspaces();

  if (scope.kind === "workspace") {
    const workspaceId = scope.workspaceId;
    const record =
      (await dependencies.getWorkspace?.(workspaceId)) ??
      activeWorkspaces.find((workspace) => workspace.workspaceId === workspaceId);
    if (!record) {
      dependencies.sessionLogger?.warn(
        { workspaceId },
        "Workspace not found for archive-by-scope; skipping",
      );
      return { backing: null, teardownTargets: [], setupWorkspaceIds: [], workspaceIds: [] };
    }
    const isArchived = "archivedAt" in record && Boolean(record.archivedAt);
    return {
      backing: await resolveWorkspaceBackingDirectory(record, dependencies),
      teardownTargets: isArchived ? [] : [{ workspaceId, cwd: record.cwd }],
      setupWorkspaceIds: [workspaceId],
      workspaceIds: isArchived ? [] : [workspaceId],
    };
  }

  const backing = await resolveBackingDirectory(scope.targetPath, dependencies);
  const matchesBackingDirectory = createRealpathAwarePathMatcher(backing.path);
  const targetWorkspaces = (
    await Promise.all(
      activeWorkspaces.map(async (workspace) => {
        const backingDirectory = await resolveWorkspaceBackingDirectory(workspace, dependencies);
        return matchesBackingDirectory(backingDirectory.path) ? workspace : null;
      }),
    )
  ).filter((workspace): workspace is ActiveWorkspaceRef => workspace !== null);
  const persistedMainRepoRoot = targetWorkspaces.find(
    (workspace) => workspace.mainRepoRoot,
  )?.mainRepoRoot;
  return {
    backing: {
      ...backing,
      mainRepoRoot: persistedMainRepoRoot ?? backing.mainRepoRoot,
    },
    teardownTargets:
      targetWorkspaces.length > 0
        ? targetWorkspaces.map((workspace) => ({
            workspaceId: workspace.workspaceId,
            cwd: workspace.cwd,
          }))
        : [{ workspaceId: null, cwd: scope.targetPath }],
    setupWorkspaceIds: targetWorkspaces.map((workspace) => workspace.workspaceId),
    workspaceIds: targetWorkspaces.map((workspace) => workspace.workspaceId),
  };
}

async function stopWorkspaceSetups(
  dependencies: ArchiveDependencies,
  workspaceIds: string[],
  requestId: string,
): Promise<void> {
  if (!dependencies.stopWorkspaceSetup) {
    return;
  }
  const results = await Promise.allSettled(
    workspaceIds.map((workspaceId) => dependencies.stopWorkspaceSetup!(workspaceId)),
  );
  for (const [index, result] of results.entries()) {
    if (result?.status === "rejected") {
      dependencies.sessionLogger?.warn(
        { err: result.reason, workspaceId: workspaceIds[index], requestId },
        "Failed to stop workspace setup during archive; continuing",
      );
    }
  }
}

async function resolveWorkspaceBackingDirectory(
  workspace: ActiveWorkspaceRef,
  dependencies: Pick<ArchiveDependencies, "froggHome" | "froggWorktreesBaseRoot">,
): Promise<BackingDirectory> {
  if (workspace.isFroggOwnedWorktree && workspace.worktreeRoot && workspace.mainRepoRoot) {
    return {
      path: resolve(workspace.worktreeRoot),
      isFroggOwnedWorktree: true,
      mainRepoRoot: workspace.mainRepoRoot,
      froggWorktreesRoot: null,
    };
  }
  if (workspace.kind !== "worktree") {
    return {
      path: resolve(workspace.cwd),
      isFroggOwnedWorktree: false,
      mainRepoRoot: workspace.mainRepoRoot ?? null,
      froggWorktreesRoot: null,
    };
  }

  // COMPAT(archiveMissingWorkspacePlacement): worktree records created before v0.1.110
  // lack durable backing ownership; remove filesystem discovery after 2027-01-17.
  const backing = await resolveBackingDirectory(
    workspace.worktreeRoot ?? workspace.cwd,
    dependencies,
  );
  return { ...backing, mainRepoRoot: workspace.mainRepoRoot ?? backing.mainRepoRoot };
}

async function resolveBackingDirectory(
  cwd: string,
  dependencies: Pick<ArchiveDependencies, "froggHome" | "froggWorktreesBaseRoot">,
): Promise<BackingDirectory> {
  const options = {
    froggHome: dependencies.froggHome,
    worktreesRoot: dependencies.froggWorktreesBaseRoot,
  };
  const ownership = await isFroggOwnedWorktreeCwd(cwd, options);
  return {
    path: resolve(ownership.allowed && ownership.worktreePath ? ownership.worktreePath : cwd),
    isFroggOwnedWorktree: ownership.allowed,
    mainRepoRoot: ownership.repoRoot ?? null,
    froggWorktreesRoot: ownership.worktreeRoot ?? null,
  };
}

async function archiveTargetRecords(
  dependencies: ArchiveDependencies,
  targetWorkspaceIds: string[],
  requestId: string,
): Promise<{ archivedAgents: Set<string>; archivedWorkspaceIds: string[] }> {
  const archivedAgents = new Set<string>();
  const archivedWorkspaceIds: string[] = [];

  const results = await Promise.allSettled(
    targetWorkspaceIds.map(async (workspaceId) => {
      const agents = await archiveWorkspaceContents(dependencies, workspaceId);
      await dependencies.archiveWorkspaceRecord(workspaceId);
      return { workspaceId, agents };
    }),
  );

  for (const result of results) {
    if (result.status === "fulfilled") {
      archivedWorkspaceIds.push(result.value.workspaceId);
      for (const agentId of result.value.agents) {
        archivedAgents.add(agentId);
      }
    } else {
      dependencies.sessionLogger?.warn(
        { err: result.reason, requestId },
        "archiveByScope workspace teardown failed; continuing",
      );
    }
  }

  return { archivedAgents, archivedWorkspaceIds };
}

async function maybeRemoveDirectory(
  dependencies: ArchiveDependencies,
  request: Pick<ArchiveByScopeRequest, "requestId" | "removeCheckout">,
  target: ArchiveTarget,
  archivedWorkspaceIds: string[],
): Promise<boolean> {
  const backing = target.backing;
  if (!backing?.isFroggOwnedWorktree) {
    return false;
  }

  const archivedWorkspaceIdSet = new Set(archivedWorkspaceIds);
  const teardownCwds = uniqueFilesystemPaths(
    target.teardownTargets
      .filter(
        (teardownTarget) =>
          teardownTarget.workspaceId === null ||
          archivedWorkspaceIdSet.has(teardownTarget.workspaceId),
      )
      .map((teardownTarget) => teardownTarget.cwd),
  );

  try {
    for (const teardownCwd of teardownCwds) {
      await runWorktreeTeardownCommands({
        worktreePath: backing.path,
        teardownCwd,
        repoRootPath: backing.mainRepoRoot ?? undefined,
      });
    }
  } catch (error) {
    if (error instanceof WorktreeTeardownError) {
      dependencies.sessionLogger?.warn(
        { err: error, targetPath: backing.path, requestId: request.requestId },
        "Worktree teardown failed during archive; workspace already archived",
      );
      return false;
    }
    throw error;
  }

  const remainingActive = await dependencies.listActiveWorkspaces();
  if (
    !(await isDirectoryUnreferenced(
      remainingActive,
      backing.path,
      new Set(archivedWorkspaceIds),
      dependencies,
    ))
  ) {
    return false;
  }

  // Archive keeps the checkout so uncommitted work survives. Snapshot any
  // dirty state to refs/frogg/archive/<id> as a backstop, then drop only the
  // regenerable build output. Shelving (removing the checkout) is a separate,
  // explicit step: workspace.archive.shelve or the idle policy.
  try {
    const snapshotId = archivedWorkspaceIds[0];
    if (snapshotId) {
      await snapshotWorktree(backing.path, snapshotId).catch((error: unknown) => {
        dependencies.sessionLogger?.warn(
          { err: error, targetPath: backing.path, requestId: request.requestId },
          "Archive snapshot failed; keeping checkout untouched",
        );
      });
    }
    if (request.removeCheckout) {
      await deleteFroggWorktree({
        cwd: backing.mainRepoRoot,
        worktreePath: backing.path,
        teardownCwds: [],
        worktreesRoot: backing.froggWorktreesRoot ?? undefined,
        froggHome: dependencies.froggHome,
        worktreesBaseRoot: dependencies.froggWorktreesBaseRoot,
      });
    } else {
      await pruneBuildOutput(backing.path);
    }
    dependencies.github.invalidate({ cwd: backing.path });
    return true;
  } catch (error) {
    dependencies.sessionLogger?.warn(
      { err: error, targetPath: backing.path, requestId: request.requestId },
      "Build output prune failed during archive; workspace already archived",
    );
    return false;
  }
}

function uniqueFilesystemPaths(paths: string[]): string[] {
  const unique: string[] = [];
  for (const candidate of paths) {
    if (!unique.some((existing) => createRealpathAwarePathMatcher(existing)(candidate))) {
      unique.push(candidate);
    }
  }
  return unique;
}

export type ArchiveWorkspaceContentsDependencies = Pick<
  ArchiveDependencies,
  "agentManager" | "agentStorage" | "killTerminalsForWorkspace" | "sessionLogger"
>;

// Tears down everything OWNED by a single workspace record: its live agents,
// its persisted-but-not-running agent snapshots, and its terminals. Scoped by
// workspaceId so a sibling workspace sharing the same directory is untouched.
// Returns the set of archived agent ids.
export async function archiveWorkspaceContents(
  dependencies: ArchiveWorkspaceContentsDependencies,
  workspaceId: string,
): Promise<Set<string>> {
  const archivedAgents = new Set<string>();

  const liveAgents = dependencies.agentManager
    .listAgents()
    .filter((agent) => agent.workspaceId === workspaceId);
  for (const agent of liveAgents) {
    archivedAgents.add(agent.id);
  }

  let storedRecords: StoredAgentRecord[] = [];
  try {
    storedRecords = await dependencies.agentStorage.listByWorkspace(workspaceId);
  } catch (error) {
    dependencies.sessionLogger?.warn(
      { err: error, workspaceId },
      "Failed to list stored agents during workspace archive; continuing",
    );
  }
  const matchingStoredRecords = storedRecords;
  for (const record of matchingStoredRecords) {
    archivedAgents.add(record.id);
  }

  const archivedAt = new Date().toISOString();
  const agentIdsToArchive = new Set([
    ...liveAgents.map((agent) => agent.id),
    ...matchingStoredRecords.filter((record) => !record.archivedAt).map((record) => record.id),
  ]);
  const archiveResults = await Promise.allSettled([
    ...[...agentIdsToArchive].map((agentId) =>
      dependencies.agentManager.getAgent(agentId)
        ? dependencies.agentManager.archiveAgent(agentId)
        : dependencies.agentManager.archiveSnapshot(agentId, archivedAt),
    ),
    dependencies.killTerminalsForWorkspace(workspaceId),
  ]);

  for (const result of archiveResults) {
    if (result.status === "rejected") {
      dependencies.sessionLogger?.warn(
        { err: result.reason, workspaceId },
        "Workspace archive teardown step failed; continuing",
      );
    }
  }

  return archivedAgents;
}

// True when, after archiving
// the in-scope records, no active workspace still points at targetDir. Derived
// from records each call — no stored counter.
async function isDirectoryUnreferenced(
  activeWorkspaces: ActiveWorkspaceRef[],
  targetDir: string,
  archivedWorkspaceIds: ReadonlySet<string>,
  dependencies: Pick<ArchiveDependencies, "froggHome" | "froggWorktreesBaseRoot">,
): Promise<boolean> {
  const target = resolve(targetDir);
  const matchesTarget = createRealpathAwarePathMatcher(target);
  for (const workspace of activeWorkspaces) {
    if (archivedWorkspaceIds.has(workspace.workspaceId)) continue;
    const backingDirectory = await resolveWorkspaceBackingDirectory(workspace, dependencies);
    if (matchesTarget(backingDirectory.path)) return false;
  }
  return true;
}

export async function killTerminalsForWorkspace(
  dependencies: KillTerminalsForWorkspaceDependencies,
  workspaceId: string,
): Promise<void> {
  const terminalManager = dependencies.terminalManager;
  if (!terminalManager) {
    return;
  }

  const terminalIds: string[] = [];
  const terminalLists = await Promise.all(
    terminalManager.listDirectories().map(async (terminalCwd) => {
      try {
        return await terminalManager.getTerminals(terminalCwd, { workspaceId });
      } catch (error) {
        dependencies.sessionLogger.warn(
          { err: error, cwd: terminalCwd },
          "Failed to enumerate workspace terminals during archive",
        );
        return [];
      }
    }),
  );
  for (const terminals of terminalLists) {
    for (const terminal of terminals) {
      if (terminal.workspaceId === workspaceId) {
        terminalIds.push(terminal.id);
      }
    }
  }

  if (terminalIds.length === 0) {
    return;
  }

  await Promise.allSettled(
    terminalIds.map(async (terminalId) => {
      try {
        dependencies.detachTerminalStream?.(terminalId, { emitExit: true });
        await terminalManager.killTerminalAndWait(terminalId, {
          gracefulTimeoutMs: 2000,
          forceTimeoutMs: 1500,
        });
      } catch (error) {
        dependencies.sessionLogger.warn(
          { err: error, terminalId },
          "Terminal kill escalation failed during archive; proceeding anyway",
        );
      }
    }),
  );
}

// Archiving the last workspace of a project leaves the project record active.
// The user removes the project explicitly, so we never archive the parent here.
export async function archivePersistedWorkspaceRecord(input: {
  workspaceId: string;
  workspaceRegistry: Pick<WorkspaceRegistry, "get" | "archive">;
  archivedAt?: string;
  context?: WorkspaceArchiveContext;
}): Promise<PersistedWorkspaceRecord | null> {
  const existingWorkspace = await input.workspaceRegistry.get(input.workspaceId);
  if (!existingWorkspace) {
    return null;
  }

  if (existingWorkspace.archivedAt) {
    return existingWorkspace;
  }

  const archivedAt = input.archivedAt ?? new Date().toISOString();
  await input.workspaceRegistry.archive(input.workspaceId, archivedAt, input.context);

  return existingWorkspace;
}

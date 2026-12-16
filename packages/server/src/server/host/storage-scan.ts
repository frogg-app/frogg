import { execFile } from "node:child_process";
import { lstat, readdir, realpath, rm, stat, statfs } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import type pino from "pino";
import type {
  StorageCleanupPreviewItem,
  StorageCleanupTarget,
  StorageDirEntry,
  StorageDisk,
  StorageNode,
  StorageReport,
  StorageWorktree,
} from "@frogg/protocol/messages";
import type { DaemonStorageCleanupProgress } from "@frogg/protocol/messages";

export type StorageCleanupProgress = Omit<DaemonStorageCleanupProgress["payload"], "cleanupId">;
import { runGitCommand } from "../../utils/run-git-command.js";
import { isPathInsideRoot } from "../../utils/path.js";
import { measureDirectory } from "./measure.js";
import {
  defaultBranchRefs,
  findMergedInto,
  duBytes,
  lastActivity,
  listLinkedWorktrees,
  mapLimit,
  readGitDir,
  type RawWorktree,
  type WorktreeInventory,
  uncommittedCount,
} from "./worktree-inventory.js";

const GIB = 1024 ** 3;
const GIT_TIMEOUT_MS = 30_000;
const SIZE_CACHE_TTL_MS = 30 * 60 * 1000;
/** A preview without targets reuses a report this fresh instead of rescanning. */
const REPORT_REUSE_MS = 10 * 60 * 1000;
/** An external worktree touched this recently may belong to an agent the daemon cannot see. */
const RECENT_ACTIVITY_MS = 30 * 60 * 1000;
const DESCRIBE_CONCURRENCY = 6;
/** Each git-state read runs up to three git processes in sequence; keep the fan-out small. */
const GIT_CONCURRENCY = 3;
const GIT_STATE_TTL_MS = 10 * 60 * 1000;
/**
 * Ceiling on one worktree's whole git-state read. Each git call has its own timeout, but they
 * queue behind the daemon-wide git scheduler and a squash check runs several in a row, so one
 * slow tree could hold the scan (and every preview waiting on it) in the `git` phase for good.
 * Past this the tree gets an unknown state: dirty, active now, unmerged, so it is never offered.
 */
const GIT_STATE_DEADLINE_MS = 90_000;
const GIT_STATE_CACHE_MAX = 2_000;
const SIZE_CACHE_MAX = 10_000;
const MEASURE_CONCURRENCY = 4;
const CACHE_SEARCH_DEPTH = 4;
const CACHE_SEARCH_MAX_DIRS = 5_000;
const DOCKER_TIMEOUT_MS = 15_000;

export type ScanPhase =
  | "discovering"
  | "worktrees"
  | "projects"
  | "build_caches"
  | "sessions"
  | "docker"
  | "git"
  | "done";

export interface ScanProgress {
  phase: ScanPhase;
  node: StorageNode | null;
  /** Git/age/merge state of one worktree, streamed in the `git` phase after the sizes. */
  worktree?: StorageWorktree | null;
  scannedBytes: number;
  completed: number;
  total: number | null;
}

export interface StorageScanProject {
  projectId: string;
  rootPath: string;
  displayName: string;
  archivedAt: string | null;
}

export interface StorageScanWorkspace {
  workspaceId: string;
  cwd: string;
  worktreeRoot?: string | null;
  title?: string | null;
  displayName: string;
  baseBranch?: string | null;
  mainRepoRoot?: string | null;
  archivedAt: string | null;
}

export interface StorageScanAgent {
  id: string;
  provider: string;
  cwd: string;
  title: string | null;
  archived: boolean;
  lastActivityAt: number | null;
  recordPath: string | null;
}

export interface DockerUsage {
  imagesBytes: number;
  containersBytes: number;
  volumesBytes: number;
  buildCacheBytes: number;
  reclaimableBytes: number;
}

export interface StorageScannerOptions {
  froggHome: string;
  worktreesBaseRoot: string;
  inventory: WorktreeInventory;
  listProjects: () => Promise<StorageScanProject[]>;
  listWorkspaces: () => Promise<StorageScanWorkspace[]>;
  /** Persisted agent records (live or not). */
  listAgents: () => Promise<StorageScanAgent[]>;
  /** Ids of agents loaded in the daemon right now. */
  listLiveAgentIds: () => string[];
  /** Cwds of active workspaces, live agents and registered project roots. */
  listReferencedPaths: () => Promise<string[]>;
  /** Overridable for tests; defaults to `docker system df`. */
  readDocker?: (signal?: AbortSignal) => Promise<DockerUsage | null>;
  pruneDockerBuildCache?: () => Promise<number>;
  hostname?: () => string;
  now?: () => number;
  logger: pino.Logger;
}

interface GitState {
  lastActivityAt: number;
  uncommittedCount: number;
  mergedInto: string | null;
}

/** Drops the oldest insertion-order entries past `max` (a Map iterates oldest first). */
function evictOldest<K, V>(map: Map<K, V>, max: number): void {
  for (const key of map.keys()) {
    if (map.size <= max) break;
    map.delete(key);
  }
}

interface DescribedWorktree extends StorageWorktree {
  head: string | null;
}

interface CacheEntry {
  path: string;
  kind: "node_modules" | "target";
  worktreePath: string | null;
  projectRoot: string | null;
  inUse: boolean;
  bytes: number;
}

export class ScanAbortedError extends Error {
  constructor() {
    super("Storage scan cancelled");
    this.name = "ScanAbortedError";
  }
}

export function lowSpaceThreshold(totalBytes: number): number {
  return Math.max(5 * GIB, Math.floor(totalBytes * 0.1));
}

export async function readDisk(target: string): Promise<StorageDisk | null> {
  const stats = await statfs(target).catch(() => null);
  if (!stats) return null;
  const totalBytes = stats.blocks * stats.bsize;
  const freeBytes = stats.bavail * stats.bsize;
  return {
    path: target,
    totalBytes,
    freeBytes,
    usedBytes: Math.max(0, (stats.blocks - stats.bfree) * stats.bsize),
  };
}

export interface StorageStatus {
  hostname: string;
  disk: StorageDisk | null;
  lowSpace: boolean;
  lowSpaceThresholdBytes: number;
}

/**
 * The Storage tab's host-wide scan: projects, every linked worktree of a known
 * repository, build caches inside them, session records and docker. Sizes are
 * cached per path with single-flight, so concurrent or repeated scans share
 * the walk; the last report backs cleanup previews.
 */
export class StorageScanner {
  private readonly sizes = new Map<string, { at: number; bytes: number; mtimeMs: number }>();
  private readonly inflight = new Map<string, Promise<number>>();
  private readonly gitStates = new Map<string, { at: number; key: string; state: GitState }>();
  private readonly tips = new Map<string, { at: number; value: Promise<string> }>();
  private lastReport: {
    at: number;
    report: StorageReport;
    caches: CacheEntry[];
  } | null = null;

  constructor(private readonly options: StorageScannerOptions) {}

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  async status(): Promise<StorageStatus> {
    const disk = await readDisk(this.options.froggHome);
    const lowSpaceThresholdBytes = disk ? lowSpaceThreshold(disk.totalBytes) : 0;
    return {
      hostname: this.options.hostname?.() ?? os.hostname(),
      disk,
      lowSpace: disk !== null && disk.freeBytes < lowSpaceThresholdBytes,
      lowSpaceThresholdBytes,
    };
  }

  async scan(
    options: {
      refresh?: boolean;
      signal?: AbortSignal;
      onProgress?: (progress: ScanProgress) => void;
    } = {},
  ): Promise<StorageReport> {
    const { signal, refresh = false } = options;
    let scannedBytes = 0;
    let completed = 0;
    let total: number | null = null;
    const tick = (phase: ScanPhase, node: StorageNode | null) => {
      if (node) {
        completed += 1;
        scannedBytes += node.bytes;
      }
      options.onProgress?.({ phase, node, scannedBytes, completed, total });
    };
    const check = () => {
      if (signal?.aborted) throw new ScanAbortedError();
    };

    tick("discovering", null);
    const [projects, workspaces, agents, referenced, status] = await Promise.all([
      this.options.listProjects().then((list) => list.filter((p) => !p.archivedAt)),
      this.options.listWorkspaces().catch(() => []),
      this.options.listAgents().catch(() => []),
      this.referencedPaths(),
      this.status(),
    ]);
    const liveIds = new Set(this.options.listLiveAgentIds());
    check();
    // Discovery (git state per worktree, then a cache search per tree) can take a while on a
    // host with many worktrees; report it step by step so the client is not left on a blank map.
    // `completed`/`total` count discovery steps here and restart for the measuring phases.
    let discovered = 0;
    let discoverTotal = 0;
    const step = (grow = 0) => {
      discoverTotal += grow;
      if (grow === 0) discovered += 1;
      options.onProgress?.({
        phase: "discovering",
        node: null,
        scannedBytes: 0,
        completed: discovered,
        total: discoverTotal || null,
      });
    };
    // First pass is sizes-only: list worktrees (one `git worktree list` per repo) without
    // reading their git state, so blocks start arriving at once. Git state streams in last.
    const listed = await this.listWorktrees({
      workspaces,
      agents,
      referenced,
      signal,
    });
    const worktrees = listed.map((entry) => entry.worktree);
    step(worktrees.filter((w) => !w.missing).length);
    check();
    const projectRoots = new Map<string, StorageScanProject>();
    for (const project of projects) projectRoots.set(path.resolve(project.rootPath), project);
    // A registered project can itself be a linked worktree; count it once, as the worktree.
    const worktreePaths = new Set(worktrees.map((w) => w.path));
    const checkouts = [...projectRoots.keys()].filter((root) => !worktreePaths.has(root));
    if (checkouts.length > 0) step(checkouts.length);
    const caches = await this.discoverCaches({
      worktrees,
      checkouts,
      referenced: agents.filter((a) => liveIds.has(a.id)).map((a) => path.resolve(a.cwd)),
      signal,
      onStep: () => step(),
    });
    check();

    const visibleSessions = agents.filter((agent) => agent.recordPath || liveIds.has(agent.id));
    const presentWorktrees = listed.filter((entry) => !entry.worktree.missing);
    total =
      worktrees.filter((w) => !w.missing).length +
      checkouts.length +
      caches.length +
      visibleSessions.length +
      2 + // docker + frogg home
      presentWorktrees.length; // git state, streamed last
    tick("discovering", null);

    // Worktrees.
    await mapLimit(
      worktrees.filter((w) => !w.missing),
      MEASURE_CONCURRENCY,
      async (worktree) => {
        check();
        worktree.bytes = await this.sizeOf(worktree.path, { refresh, signal });
        check();
        tick("worktrees", {
          id: `worktree:${worktree.path}`,
          parentId: `project:${worktree.repoRoot}`,
          kind: "worktree",
          label: worktree.branch ?? path.basename(worktree.path),
          path: worktree.path,
          bytes: worktree.bytes,
        });
      },
    );

    // Project checkouts, minus the worktrees nested inside them.
    const checkoutBytes = new Map<string, number>();
    await mapLimit(checkouts, MEASURE_CONCURRENCY, async (root) => {
      check();
      const gross = await this.sizeOf(root, { refresh, signal });
      const nested = worktrees
        .filter((w) => isPathInsideRoot(root, w.path))
        .reduce((sum, w) => sum + w.bytes, 0);
      const bytes = Math.max(0, gross - nested);
      checkoutBytes.set(root, bytes);
      check();
      tick("projects", {
        id: `project:${root}`,
        parentId: null,
        kind: "project",
        label: projectRoots.get(root)?.displayName ?? path.basename(root),
        path: root,
        bytes,
      });
    });

    // Build caches.
    await mapLimit(caches, MEASURE_CONCURRENCY, async (cache) => {
      check();
      cache.bytes = await this.sizeOf(cache.path, { refresh, signal });
      check();
      tick("build_caches", {
        id: `cache:${cache.path}`,
        parentId: cacheParentId(cache),
        kind: "build_cache",
        label: cache.kind,
        path: cache.path,
        bytes: cache.bytes,
      });
    });
    for (const worktree of worktrees) {
      worktree.buildCacheBytes = caches
        .filter((cache) => cache.worktreePath === worktree.path)
        .reduce((sum, cache) => sum + cache.bytes, 0);
    }

    // Sessions.
    const sessions = await mapLimit(visibleSessions, DESCRIBE_CONCURRENCY, async (agent) => {
      check();
      const recordBytes = agent.recordPath
        ? ((await stat(agent.recordPath).catch(() => null))?.size ?? 0)
        : 0;
      const cwd = path.resolve(agent.cwd);
      const worktreeBytes = worktrees
        .filter((w) => w.path === cwd || isPathInsideRoot(w.path, cwd))
        .reduce((sum, w) => sum + w.bytes, 0);
      tick("sessions", {
        id: `session:${agent.id}`,
        parentId: null,
        kind: "session",
        label: agent.title ?? agent.id,
        path: agent.recordPath,
        bytes: recordBytes,
      });
      return {
        agentId: agent.id,
        provider: agent.provider,
        title: agent.title,
        cwd: agent.cwd,
        live: liveIds.has(agent.id),
        archived: agent.archived,
        lastActivityAt: agent.lastActivityAt,
        recordBytes,
        worktreeBytes,
      };
    });

    // Frogg home, minus the Frogg worktrees that live under it (counted as worktrees).
    check();
    const froggHome = path.resolve(this.options.froggHome);
    const froggGross = await this.sizeOf(froggHome, { refresh, signal });
    const froggHomeBytes = Math.max(
      0,
      froggGross -
        worktrees
          .filter((w) => isPathInsideRoot(froggHome, w.path))
          .reduce((sum, w) => sum + w.bytes, 0),
    );
    tick("sessions", {
      id: "frogg_home",
      parentId: null,
      kind: "frogg_home",
      label: path.basename(froggHome),
      path: froggHome,
      bytes: froggHomeBytes,
    });

    // Docker.
    check();
    const docker = await (this.options.readDocker ?? readDockerUsage)(signal).catch(() => null);
    const dockerTotal = docker
      ? docker.imagesBytes + docker.containersBytes + docker.volumesBytes + docker.buildCacheBytes
      : 0;
    tick("docker", {
      id: "docker",
      parentId: null,
      kind: "docker",
      label: "Docker",
      path: null,
      bytes: dockerTotal,
    });
    check();

    // Git, age and merge state, one worktree at a time (bounded), each streamed as it lands.
    // Results are cached per worktree and reused while HEAD, index and the base tips are unchanged.
    const basesByRepo = new Map<string, Promise<string[]>>();
    const basesOf = (repoRoot: string) => {
      let bases = basesByRepo.get(repoRoot);
      if (!bases) {
        bases = this.baseRefs(repoRoot, workspaces);
        basesByRepo.set(repoRoot, bases);
      }
      return bases;
    };
    await mapLimit(presentWorktrees, GIT_CONCURRENCY, async (entry) => {
      check();
      const state = await withDeadline(
        (async () =>
          this.gitState(entry.repoRoot, entry.raw, await basesOf(entry.repoRoot), { refresh }))(),
        GIT_STATE_DEADLINE_MS,
        () => ({ lastActivityAt: this.now(), uncommittedCount: -1, mergedInto: null }),
      ).catch(() => ({ lastActivityAt: this.now(), uncommittedCount: -1, mergedInto: null }));
      check();
      Object.assign(entry.worktree, this.applyGitState(entry.worktree, entry.raw, state));
      completed += 1;
      const { head: _head, ...worktree } = entry.worktree;
      options.onProgress?.({
        phase: "git",
        node: null,
        worktree,
        scannedBytes,
        completed,
        total,
      });
    });
    // Caches inherit their worktree's final in-use state (recent activity is known only now).
    const byPath = new Map(worktrees.map((w) => [w.path, w]));
    for (const cache of caches) {
      const owner = cache.worktreePath ? byPath.get(cache.worktreePath) : undefined;
      if (owner) cache.inUse = owner.inUse;
    }

    const sum = (values: number[]) => values.reduce((a, b) => a + b, 0);
    const report: StorageReport = {
      computedAt: new Date(this.now()).toISOString(),
      hostname: status.hostname,
      disk: status.disk,
      lowSpace: status.lowSpace,
      lowSpaceThresholdBytes: status.lowSpaceThresholdBytes,
      categories: [
        { id: "projects", bytes: sum([...checkoutBytes.values()]) },
        {
          id: "worktrees",
          bytes: sum(worktrees.filter((w) => w.owner === "frogg").map((w) => w.bytes)),
        },
        {
          id: "agent_worktrees",
          bytes: sum(worktrees.filter((w) => w.owner !== "frogg").map((w) => w.bytes)),
        },
        { id: "build_caches", bytes: sum(caches.map((c) => c.bytes)) },
        { id: "sessions", bytes: sum(sessions.map((s) => s.recordBytes)) },
        { id: "docker", bytes: dockerTotal },
        { id: "frogg_home", bytes: froggHomeBytes },
      ],
      projects: [...projectRoots.entries()].map(([root, project]) => {
        const own = worktrees.filter((w) => w.repoRoot === root && w.path !== root);
        return {
          rootPath: root,
          name: project.displayName,
          projectId: project.projectId,
          checkoutBytes: checkoutBytes.get(root) ?? 0,
          worktreeBytes: sum(own.map((w) => w.bytes)),
          buildCacheBytes: sum(
            caches
              .filter((c) => c.projectRoot === root || own.some((w) => w.path === c.worktreePath))
              .map((c) => c.bytes),
          ),
          worktreeCount: own.length,
        };
      }),
      worktrees: worktrees.map(({ head: _head, ...worktree }) => worktree),
      buildCaches: caches.map((cache) => ({ ...cache })),
      sessions,
      docker,
      froggHomeBytes,
    };
    this.lastReport = { at: this.now(), report, caches };
    tick("done", null);
    return report;
  }

  /** Each target re-validated against the current state; nothing is deleted. */
  async previewCleanup(targets?: StorageCleanupTarget[]): Promise<StorageCleanupPreviewItem[]> {
    const resolved = targets ?? (await this.defaultTargets());
    return mapLimit(resolved, DESCRIBE_CONCURRENCY, (target) => this.validate(target));
  }

  async runCleanup(
    targets: StorageCleanupTarget[],
    options: { onProgress?: (progress: StorageCleanupProgress) => void } = {},
  ): Promise<{
    removed: Array<{ kind: string; path: string; bytes: number }>;
    skipped: Array<{ kind: string; path: string; reason: string }>;
    bytesFreed: number;
  }> {
    const removed: Array<{ kind: string; path: string; bytes: number }> = [];
    const skipped: Array<{ kind: string; path: string; reason: string }> = [];
    let bytesFreed = 0;
    const report = (current: StorageCleanupTarget | null) =>
      options.onProgress?.({
        completed: removed.length + skipped.length,
        total: targets.length,
        bytesFreed,
        removedCount: removed.length,
        skippedCount: skipped.length,
        current: current ? { kind: current.kind, path: current.path } : null,
      });
    // Sequential: removals contend for the same disk and git locks.
    for (const target of targets) {
      report(target);
      const item = await this.validate(target, { forRemoval: true });
      if (!item.safe || !item.removal) {
        skipped.push({
          kind: target.kind,
          path: target.path,
          reason: item.reason ?? "unsafe",
        });
        continue;
      }
      try {
        const bytes = await item.removal();
        removed.push({ kind: target.kind, path: target.path, bytes });
        bytesFreed += bytes;
        this.forgetSize(target.path);
      } catch (error) {
        this.options.logger.warn({ err: error, target }, "Storage cleanup target failed");
        skipped.push({
          kind: target.kind,
          path: target.path,
          reason: "failed",
        });
      }
    }
    report(null);
    if (removed.length > 0) this.lastReport = null;
    return { removed, skipped, bytesFreed };
  }

  private async defaultTargets(): Promise<StorageCleanupTarget[]> {
    const fresh =
      this.lastReport && this.now() - this.lastReport.at < REPORT_REUSE_MS
        ? this.lastReport.report
        : await this.scan();
    const targets: StorageCleanupTarget[] = [];
    for (const worktree of fresh.worktrees) {
      if (worktree.cleanable) targets.push({ kind: "worktree", path: worktree.path });
    }
    for (const cache of fresh.buildCaches) {
      if (!cache.inUse) targets.push({ kind: "build_cache", path: cache.path });
    }
    if (fresh.docker && fresh.docker.buildCacheBytes > 0) {
      targets.push({ kind: "docker_build_cache", path: "docker" });
    }
    return targets;
  }

  private async validate(
    target: StorageCleanupTarget,
    options: { forRemoval?: boolean } = {},
  ): Promise<StorageCleanupPreviewItem & { removal?: () => Promise<number> }> {
    const unsafe = (reason: string, bytes = 0) => ({
      kind: target.kind,
      path: target.path,
      bytes,
      safe: false,
      reason,
    });
    if (target.kind === "docker_build_cache") {
      const docker = await (this.options.readDocker ?? readDockerUsage)().catch(() => null);
      if (!docker) return unsafe("not_found");
      return {
        kind: target.kind,
        path: "docker",
        bytes: docker.buildCacheBytes,
        safe: true,
        reason: null,
        removal: () => (this.options.pruneDockerBuildCache ?? pruneDockerBuildCache)(),
      };
    }
    if (!path.isAbsolute(target.path)) return unsafe("not_found");
    const targetPath = path.resolve(target.path);

    if (target.kind === "worktree") {
      const worktree = await this.findWorktree(targetPath);
      if (!worktree) return unsafe("not_found");
      const bytes = worktree.missing
        ? 0
        : (this.cachedSize(targetPath) ??
          (options.forRemoval ? await this.sizeOf(targetPath, {}) : 0));
      if (!worktree.cleanable) return unsafe(worktree.cleanBlockedReason ?? "unknown_state", bytes);
      return {
        kind: target.kind,
        path: targetPath,
        bytes,
        safe: true,
        reason: null,
        removal: async () => {
          await this.options.inventory.remove({
            path: worktree.path,
            repoRoot: worktree.repoRoot,
            owner: worktree.owner === "frogg" ? "frogg" : "external",
            missing: worktree.missing,
          });
          return bytes;
        },
      };
    }

    if (target.kind === "path") return this.validatePath(targetPath, unsafe);

    // build_cache
    const cache = await this.findCache(targetPath);
    if (!cache.ok) return unsafe(cache.reason);
    const bytes = this.cachedSize(targetPath) ?? (await this.sizeOf(targetPath, {}));
    if (cache.inUse) return unsafe("in_use", bytes);
    return {
      kind: target.kind,
      path: targetPath,
      bytes,
      safe: true,
      reason: null,
      removal: async () => {
        // Re-check the directory is still a real directory, not a swapped-in symlink.
        const current = await lstat(targetPath);
        if (!current.isDirectory() || current.isSymbolicLink()) throw new Error("not a directory");
        await rm(targetPath, { recursive: true, force: true });
        return bytes;
      },
    };
  }

  /** Fresh state of one linked worktree of a known repository; null when git does not list it. */
  private async findWorktree(targetPath: string): Promise<DescribedWorktree | null> {
    const [workspaces, agents, referenced] = await Promise.all([
      this.options.listWorkspaces().catch(() => []),
      this.options.listAgents().catch(() => []),
      this.referencedPaths(),
    ]);
    for (const repoRoot of await this.options.inventory.discoverRepoRoots()) {
      const raw = (await listLinkedWorktrees(repoRoot)).find((w) => w.path === targetPath);
      if (raw) {
        const bases = await this.baseRefs(repoRoot, workspaces);
        return this.describe(repoRoot, raw, {
          workspaces,
          agents,
          referenced,
          bases,
        });
      }
    }
    return null;
  }

  /** Projects and linked worktrees the daemon knows: the trees drill-down and `path` cleanup may enter. */
  private async knownTrees(): Promise<string[]> {
    const projects = (await this.options.listProjects()).filter((p) => !p.archivedAt);
    const trees = projects.map((p) => path.resolve(p.rootPath));
    for (const repoRoot of await this.options.inventory.discoverRepoRoots()) {
      for (const raw of await listLinkedWorktrees(repoRoot)) trees.push(path.resolve(raw.path));
    }
    return [...new Set(trees)];
  }

  /**
   * One level under `dirPath`: each child's size and the newest mtime under it, from a single
   * `du --time` walk, plus whether git ignores it. Only inside a known tree or FROGG_HOME.
   */
  async listDir(dirPath: string): Promise<{ path: string; entries: StorageDirEntry[] }> {
    if (!path.isAbsolute(dirPath)) throw new Error("Path must be absolute");
    const target = await realpath(path.resolve(dirPath));
    const froggHome = path.resolve(this.options.froggHome);
    const trees = await this.knownTrees();
    const inside = (root: string) => target === root || isPathInsideRoot(root, target);
    if (!inside(froggHome) && !trees.some(inside)) {
      throw new Error("Outside the projects, worktrees and Frogg home this daemon manages");
    }
    const entries = await duChildren(target);
    const tree = trees.filter(inside).sort((a, b) => b.length - a.length)[0];
    const ignored = tree
      ? await gitIgnored(
          tree,
          entries.map((e) => e.path),
        )
      : new Set<string>();
    return {
      path: target,
      entries: entries
        .map((e) => Object.assign(e, { ignored: ignored.has(e.path) }))
        .sort((a, b) => b.bytes - a.bytes),
    };
  }

  /**
   * A `path` target: a git-ignored file or folder strictly inside a known worktree or checkout
   * (node_modules, target, dist, …), never tracked files, never through a symlink, and not
   * while an agent is using the tree.
   */
  private async validatePath(
    targetPath: string,
    unsafe: (reason: string, bytes?: number) => StorageCleanupPreviewItem,
  ): Promise<StorageCleanupPreviewItem & { removal?: () => Promise<number> }> {
    const entry = await lstat(targetPath).catch(() => null);
    if (!entry) return unsafe("not_found");
    if (entry.isSymbolicLink()) return unsafe("not_a_cache");
    const real = await realpath(targetPath).catch(() => null);
    if (real !== targetPath) return unsafe("not_found");
    const tree = (await this.knownTrees())
      .filter((root) => isPathInsideRoot(root, targetPath) && root !== targetPath)
      .sort((a, b) => b.length - a.length)[0];
    if (!tree) return unsafe("not_found");
    if (!(await gitIgnored(tree, [targetPath])).has(targetPath)) return unsafe("tracked");
    const live = await this.liveCwds();
    if (live.some((r) => r === tree || isPathInsideRoot(tree, r))) {
      return unsafe("in_use");
    }
    const bytes =
      this.cachedSize(targetPath) ??
      (entry.isDirectory() ? await this.sizeOf(targetPath, {}) : entry.size);
    return {
      kind: "path",
      path: targetPath,
      bytes,
      safe: true,
      reason: null,
      removal: async () => {
        const current = await lstat(targetPath);
        if (current.isSymbolicLink()) throw new Error("became a symlink");
        await rm(targetPath, { recursive: true, force: true });
        this.sizes.delete(targetPath);
        return bytes;
      },
    };
  }

  private async findCache(
    targetPath: string,
  ): Promise<{ ok: true; inUse: boolean } | { ok: false; reason: string }> {
    const name = path.basename(targetPath);
    const marker = CACHE_MARKERS[name] ?? null;
    if (!marker) return { ok: false, reason: "not_a_cache" };
    const entry = await lstat(targetPath).catch(() => null);
    if (!entry) return { ok: false, reason: "not_found" };
    if (!entry.isDirectory() || entry.isSymbolicLink()) return { ok: false, reason: "not_a_cache" };
    const parent = path.dirname(targetPath);
    if (!(await lstat(path.join(parent, marker)).catch(() => null))) {
      return { ok: false, reason: "not_a_cache" };
    }
    // The cache must sit inside a registered project or a linked worktree of one,
    // and must not be reached through a symlink out of it.
    const realParent = await realpath(parent).catch(() => null);
    if (!realParent) return { ok: false, reason: "not_found" };
    const projects = (await this.options.listProjects()).filter((p) => !p.archivedAt);
    const roots = projects.map((p) => path.resolve(p.rootPath));
    const repoRoots = await this.options.inventory.discoverRepoRoots();
    const linked: string[] = [];
    for (const repoRoot of repoRoots) {
      for (const raw of await listLinkedWorktrees(repoRoot)) linked.push(raw.path);
    }
    const trees = [...roots, ...linked];
    // Innermost tree that holds it.
    const owner = trees
      .filter((tree) => isPathInsideRoot(tree, parent) || tree === parent)
      .sort((a, b) => b.length - a.length)[0];
    if (!owner) return { ok: false, reason: "not_a_cache" };
    const realOwner = await realpath(owner).catch(() => owner);
    if (!(realParent === realOwner || isPathInsideRoot(realOwner, realParent))) {
      return { ok: false, reason: "not_a_cache" };
    }
    const nested = linked.filter((w) => w !== owner && isPathInsideRoot(owner, w));
    const inUse = treeInUse(owner, nested, await this.liveCwds());
    return { ok: true, inUse };
  }

  /**
   * Working directories of agents running now. A cache in a main checkout is busy only while a
   * live agent works there; registered project roots alone (in `referencedPaths`) mean nothing
   * is building, and treating them as busy kept every checkout cache from ever being removable.
   */
  private async liveCwds(): Promise<string[]> {
    const live = new Set(this.options.listLiveAgentIds());
    const agents = await this.options.listAgents().catch(() => []);
    return agents.filter((a) => live.has(a.id)).map((a) => path.resolve(a.cwd));
  }

  private async referencedPaths(): Promise<string[]> {
    return (await this.options.listReferencedPaths().catch(() => [])).map((p) => path.resolve(p));
  }
  /** Linked worktrees of every known repository, without git state (cheap: no per-tree git). */
  private async listWorktrees(input: {
    workspaces: StorageScanWorkspace[];
    agents: StorageScanAgent[];
    referenced: string[];
    signal?: AbortSignal;
  }): Promise<Array<{ repoRoot: string; raw: RawWorktree; worktree: DescribedWorktree }>> {
    const found: Array<{ repoRoot: string; raw: RawWorktree }> = [];
    const seen = new Set<string>();
    for (const repoRoot of await this.options.inventory.discoverRepoRoots()) {
      if (input.signal?.aborted) throw new ScanAbortedError();
      for (const raw of await listLinkedWorktrees(repoRoot)) {
        if (seen.has(raw.path)) continue;
        seen.add(raw.path);
        found.push({ repoRoot, raw });
      }
    }
    return mapLimit(found, DESCRIBE_CONCURRENCY, async ({ repoRoot, raw }) => ({
      repoRoot,
      raw,
      worktree: await this.lite(repoRoot, raw, input),
    }));
  }

  /**
   * Base branches worth testing for merge: the repository's default branch plus
   * every base a workspace of it was created from (`frogg-next`, release lines).
   * Remote-tracking refs first: they reflect what actually landed.
   */
  private async baseRefs(repoRoot: string, workspaces: StorageScanWorkspace[]): Promise<string[]> {
    const names = new Set<string>();
    for (const workspace of workspaces) {
      if (!workspace.baseBranch) continue;
      const mainRoot = workspace.mainRepoRoot ? path.resolve(workspace.mainRepoRoot) : null;
      if (mainRoot && mainRoot !== repoRoot) continue;
      names.add(workspace.baseBranch.replace(/^origin\//, ""));
    }
    const refs: string[] = [];
    for (const name of names) {
      for (const ref of [`origin/${name}`, name]) {
        const ok = await runGitCommand(["rev-parse", "--verify", "--quiet", `${ref}^{commit}`], {
          cwd: repoRoot,
          timeout: GIT_TIMEOUT_MS,
          acceptExitCodes: [0, 1],
        }).catch(() => null);
        if (ok?.exitCode === 0) {
          refs.push(ref);
          break;
        }
      }
    }
    return [...new Set([...(await defaultBranchRefs(repoRoot)), ...refs])];
  }

  /** Fresh, uncached state of one worktree (cleanup validation). */
  private async describe(
    repoRoot: string,
    raw: RawWorktree,
    input: {
      workspaces: StorageScanWorkspace[];
      agents: StorageScanAgent[];
      referenced: string[];
      bases: string[];
    },
  ): Promise<DescribedWorktree> {
    const worktree = await this.lite(repoRoot, raw, input);
    if (worktree.missing) return worktree;
    const state = await this.gitState(repoRoot, raw, input.bases, {
      refresh: true,
    });
    return { ...worktree, ...this.applyGitState(worktree, raw, state) };
  }

  /**
   * Ownership, creator, presence and in-use from cheap facts (one lstat). Git state is left
   * pending (`unknown_state`) until `applyGitState`; a missing tree is final here.
   */
  private async lite(
    repoRoot: string,
    raw: RawWorktree,
    input: {
      workspaces: StorageScanWorkspace[];
      agents: StorageScanAgent[];
      referenced: string[];
    },
  ): Promise<DescribedWorktree> {
    const owner = isPathInsideRoot(this.options.worktreesBaseRoot, raw.path) ? "frogg" : "external";
    const agentKind = worktreeAgentKind(owner, raw.path);
    const createdBy = this.createdBy(raw.path, agentKind, input.workspaces, input.agents);
    const referenced = input.referenced.some(
      (cwd) => cwd === raw.path || isPathInsideRoot(raw.path, cwd),
    );
    const missing = raw.prunable || !(await lstat(raw.path).catch(() => null));
    const base = {
      path: raw.path,
      repoRoot,
      owner,
      agentKind,
      branch: raw.branch,
      locked: raw.locked,
      head: raw.head,
      bytes: 0,
      buildCacheBytes: 0,
      createdBy,
      lastActivityAt: 0,
      merged: false,
      mergedInto: null,
      uncommittedCount: 0,
      missing,
      inUse: referenced,
    };
    if (missing) {
      const blocked = firstBlock([
        [referenced, "in_use"],
        [raw.locked, "locked"],
      ]);
      return {
        ...base,
        cleanable: blocked === null,
        cleanBlockedReason: blocked,
      };
    }
    return {
      ...base,
      cleanable: false,
      cleanBlockedReason: referenced ? "in_use" : "unknown_state",
    };
  }

  /** The cleanup verdict for a present worktree once its git state is known. */
  private applyGitState(
    worktree: DescribedWorktree,
    raw: RawWorktree,
    state: GitState,
  ): Partial<DescribedWorktree> {
    const recentlyActive =
      worktree.owner === "external" && this.now() - state.lastActivityAt < RECENT_ACTIVITY_MS;
    const inUse = worktree.inUse || recentlyActive;
    const count = state.uncommittedCount;
    const blocked = firstBlock([
      [inUse, "in_use"],
      [raw.locked, "locked"],
      [count > 0, "uncommitted"],
      [count < 0, "unknown_state"],
      [state.mergedInto === null, "unmerged"],
    ]);
    return {
      lastActivityAt: state.lastActivityAt,
      merged: state.mergedInto !== null,
      mergedInto: state.mergedInto,
      uncommittedCount: count,
      inUse,
      cleanable: blocked === null,
      cleanBlockedReason: blocked,
    };
  }

  /**
   * Age, uncommitted count and merge target of one worktree. Cached per path and reused while
   * its HEAD, index, top-level mtime and the base tips are unchanged (and within a TTL, since
   * edits deep in the tree touch none of those); `refresh` always reads git.
   */
  private async gitState(
    repoRoot: string,
    raw: RawWorktree,
    bases: string[],
    options: { refresh?: boolean },
  ): Promise<GitState> {
    const key = await this.gitStateKey(repoRoot, raw, bases);
    const cached = this.gitStates.get(raw.path);
    if (
      !options.refresh &&
      key !== null &&
      cached?.key === key &&
      this.now() - cached.at < GIT_STATE_TTL_MS
    ) {
      return cached.state;
    }
    // Sequential, not parallel: bounded process count matters more than per-tree latency.
    const lastActivityAt = await lastActivity(raw.path);
    const uncommitted = await uncommittedCount(raw.path);
    const mergedInto = await findMergedInto(repoRoot, raw.head, bases);
    const state = { lastActivityAt, uncommittedCount: uncommitted, mergedInto };
    if (key !== null) {
      this.gitStates.delete(raw.path);
      this.gitStates.set(raw.path, { at: this.now(), key, state });
      evictOldest(this.gitStates, GIT_STATE_CACHE_MAX);
    }
    return state;
  }

  private async gitStateKey(
    repoRoot: string,
    raw: RawWorktree,
    bases: string[],
  ): Promise<string | null> {
    const gitDir = await readGitDir(raw.path);
    if (!gitDir) return null;
    const mtimes = await Promise.all(
      [raw.path, path.join(gitDir, "HEAD"), path.join(gitDir, "index")].map(
        async (p) => (await stat(p).catch(() => null))?.mtimeMs ?? 0,
      ),
    );
    return [raw.head, ...mtimes, await this.baseTips(repoRoot, bases)].join("|");
  }

  /** Commit ids of the base refs, one git call per repo per scan-second. */
  private baseTips(repoRoot: string, bases: string[]): Promise<string> {
    const id = `${repoRoot}\0${bases.join(",")}`;
    const hit = this.tips.get(id);
    if (hit && this.now() - hit.at < 5_000) return hit.value;
    const value =
      bases.length === 0
        ? Promise.resolve("")
        : runGitCommand(["rev-parse", ...bases.map((b) => `${b}^{commit}`)], {
            cwd: repoRoot,
            timeout: GIT_TIMEOUT_MS,
            acceptExitCodes: [0, 128],
          })
            .then((r) => r.stdout.trim().replace(/\s+/g, ","))
            .catch(() => `err${this.now()}`);
    this.tips.set(id, { at: this.now(), value });
    return value;
  }

  private createdBy(
    worktreePath: string,
    agentKind: string,
    workspaces: StorageScanWorkspace[],
    agents: StorageScanAgent[],
  ): StorageWorktree["createdBy"] {
    if (agentKind === "claude_agent") {
      return {
        kind: "claude_agent",
        id: path.basename(worktreePath).replace(/^agent-/, ""),
        title: null,
      };
    }
    const workspace = workspaces.find(
      (w) =>
        path.resolve(w.worktreeRoot ?? w.cwd) === worktreePath ||
        path.resolve(w.cwd) === worktreePath,
    );
    if (workspace) {
      return {
        kind: "workspace",
        id: workspace.workspaceId,
        title: workspace.title ?? workspace.displayName,
      };
    }
    const agent = agents
      .filter((a) => {
        const cwd = path.resolve(a.cwd);
        return cwd === worktreePath || isPathInsideRoot(worktreePath, cwd);
      })
      .sort((a, b) => (a.lastActivityAt ?? 0) - (b.lastActivityAt ?? 0))[0];
    return agent ? { kind: "frogg_agent", id: agent.id, title: agent.title } : null;
  }

  private async discoverCaches(input: {
    worktrees: DescribedWorktree[];
    checkouts: string[];
    referenced: string[];
    signal?: AbortSignal;
    onStep?: () => void;
  }): Promise<CacheEntry[]> {
    const worktreePaths = input.worktrees.filter((w) => !w.missing).map((w) => w.path);
    const trees = [
      ...input.worktrees
        .filter((w) => !w.missing)
        .map((w) => ({
          root: w.path,
          worktree: w as DescribedWorktree | null,
        })),
      ...input.checkouts.map((root) => ({
        root,
        worktree: null as DescribedWorktree | null,
      })),
    ];
    const perTree = await mapLimit(trees, DESCRIBE_CONCURRENCY, async ({ root, worktree }) => {
      if (input.signal?.aborted) throw new ScanAbortedError();
      const nested = worktreePaths.filter((w) => w !== root && isPathInsideRoot(root, w));
      const inUse = worktree ? worktree.inUse : treeInUse(root, nested, input.referenced);
      const found = await findBuildCaches(root, new Set(nested));
      input.onStep?.();
      return found.map(
        (cache): CacheEntry => ({
          path: cache.path,
          kind: cache.kind,
          worktreePath: worktree ? root : null,
          projectRoot: worktree ? null : root,
          inUse,
          bytes: 0,
        }),
      );
    });
    return perTree.flat();
  }

  private cachedSize(target: string): number | null {
    const cached = this.sizes.get(target);
    return cached && this.now() - cached.at < SIZE_CACHE_TTL_MS ? cached.bytes : null;
  }

  private forgetSize(target: string): void {
    for (const key of this.sizes.keys()) {
      if (key === target || isPathInsideRoot(target, key) || isPathInsideRoot(key, target)) {
        this.sizes.delete(key);
      }
    }
  }

  private async sizeOf(
    target: string,
    options: { refresh?: boolean; signal?: AbortSignal },
  ): Promise<number> {
    // Reuse a size while the directory's own mtime is unchanged (an entry was added, removed or
    // renamed at the top level otherwise) and within the TTL for deeper edits.
    const mtimeMs = (await stat(target).catch(() => null))?.mtimeMs ?? -1;
    if (!options.refresh) {
      const cached = this.cachedSize(target);
      if (cached !== null && this.sizes.get(target)?.mtimeMs === mtimeMs) return cached;
    }
    const pending = this.inflight.get(target);
    if (pending) return pending;
    const run = (async () => {
      // The shared walk is not tied to one caller's signal: another scan may be waiting on it.
      const bytes = (await duBytes(target)) ?? (await measureDirectory(target)).bytes;
      this.sizes.delete(target);
      this.sizes.set(target, { at: this.now(), bytes, mtimeMs });
      evictOldest(this.sizes, SIZE_CACHE_MAX);
      return bytes;
    })().finally(() => this.inflight.delete(target));
    this.inflight.set(target, run);
    if (!options.signal) return run;
    const signal = options.signal;
    return new Promise<number>((resolve, reject) => {
      const onAbort = () => reject(new ScanAbortedError());
      if (signal.aborted) return onAbort();
      signal.addEventListener("abort", onAbort, { once: true });
      run.then(resolve, reject).finally(() => signal.removeEventListener("abort", onAbort));
    });
  }
}

/** A checkout is in use when a referenced cwd is inside it but not inside a nested worktree. */
const CACHE_MARKERS: Record<string, string> = {
  node_modules: "package.json",
  target: "Cargo.toml",
};

function cacheParentId(cache: { worktreePath: string | null; projectRoot: string | null }) {
  if (cache.worktreePath) return `worktree:${cache.worktreePath}`;
  if (cache.projectRoot) return `project:${cache.projectRoot}`;
  return null;
}

function worktreeAgentKind(owner: string, worktreePath: string): StorageWorktree["agentKind"] {
  if (owner === "frogg") return "frogg";
  if (/[\\/]\.claude[\\/]worktrees[\\/]agent-[^\\/]+$/.test(worktreePath)) return "claude_agent";
  if (/[\\/]\.codex[\\/]/.test(worktreePath)) return "codex";
  return "other";
}

/** The first reason whose condition holds, in priority order. */
function firstBlock<T extends string>(rules: Array<[boolean, T]>): T | null {
  return rules.find(([hit]) => hit)?.[1] ?? null;
}

function treeInUse(root: string, nested: string[], referenced: string[]): boolean {
  return referenced.some(
    (cwd) =>
      (cwd === root || isPathInsideRoot(root, cwd)) &&
      !nested.some((w) => cwd === w || isPathInsideRoot(w, cwd)),
  );
}

/** `work`, or `fallback()` once `ms` pass first (the work keeps running, its result dropped). */
function withDeadline<T>(work: Promise<T>, ms: number, fallback: () => T): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<T>((resolve) => {
    timer = setTimeout(() => resolve(fallback()), ms);
    timer.unref?.();
  });
  return Promise.race([work, late]).finally(() => clearTimeout(timer));
}

const SKIP_DIRS = new Set(["node_modules", "target", ".git"]);

/**
 * Topmost `node_modules` beside a `package.json` and `target` beside a
 * `Cargo.toml`, a few levels deep. Never descends into a cache, a dot
 * directory or a nested worktree.
 */
export async function findBuildCaches(
  root: string,
  skip: ReadonlySet<string> = new Set(),
): Promise<Array<{ path: string; kind: "node_modules" | "target" }>> {
  const found: Array<{ path: string; kind: "node_modules" | "target" }> = [];
  let visited = 0;
  const walk = async (dir: string, depth: number): Promise<void> => {
    if (visited++ > CACHE_SEARCH_MAX_DIRS) return;
    const entries = await readdir(dir, { withFileTypes: true }).catch(() => []);
    const names = new Set(entries.map((e) => e.name));
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      const child = path.join(dir, entry.name);
      if (entry.name === "node_modules" && names.has("package.json")) {
        found.push({ path: child, kind: "node_modules" });
      } else if (entry.name === "target" && names.has("Cargo.toml")) {
        found.push({ path: child, kind: "target" });
      } else if (
        depth < CACHE_SEARCH_DEPTH &&
        !SKIP_DIRS.has(entry.name) &&
        !entry.name.startsWith(".") &&
        !skip.has(child)
      ) {
        await walk(child, depth + 1);
      }
    }
  };
  await walk(root, 0);
  return found;
}

/** Docker's human sizes (`1.2GB`, `512kB`, `0B`) are decimal. */
export function parseDockerSize(value: string): number {
  const match = value.trim().match(/^([\d.]+)\s*([kKMGTP]?)B?/);
  if (!match) return 0;
  const scale: Record<string, number> = {
    "": 1,
    k: 1e3,
    K: 1e3,
    M: 1e6,
    G: 1e9,
    T: 1e12,
    P: 1e15,
  };
  return Math.round(Number.parseFloat(match[1]!) * (scale[match[2] ?? ""] ?? 1));
}

export function parseDockerSystemDf(stdout: string): DockerUsage {
  const usage: DockerUsage = {
    imagesBytes: 0,
    containersBytes: 0,
    volumesBytes: 0,
    buildCacheBytes: 0,
    reclaimableBytes: 0,
  };
  for (const line of stdout.split("\n")) {
    if (!line.trim()) continue;
    let row: { Type?: string; Size?: string; Reclaimable?: string };
    try {
      row = JSON.parse(line) as typeof row;
    } catch {
      continue;
    }
    const size = parseDockerSize(row.Size ?? "");
    usage.reclaimableBytes += parseDockerSize(row.Reclaimable ?? "");
    switch (row.Type) {
      case "Images":
        usage.imagesBytes = size;
        break;
      case "Containers":
        usage.containersBytes = size;
        break;
      case "Local Volumes":
        usage.volumesBytes = size;
        break;
      case "Build Cache":
        usage.buildCacheBytes = size;
        break;
    }
  }
  return usage;
}

/** `docker system df`; null when docker is not installed or the engine is unreachable. */
export function readDockerUsage(signal?: AbortSignal): Promise<DockerUsage | null> {
  return new Promise((resolve) => {
    execFile(
      "docker",
      ["system", "df", "--format", "{{json .}}"],
      { timeout: DOCKER_TIMEOUT_MS, signal },
      (error, stdout) => resolve(error ? null : parseDockerSystemDf(stdout)),
    );
  });
}

/** `docker builder prune -f`; images, containers and volumes are never touched. */
export function pruneDockerBuildCache(): Promise<number> {
  return new Promise((resolve, reject) => {
    execFile("docker", ["builder", "prune", "-f"], { timeout: 300_000 }, (error, stdout) => {
      if (error) return reject(error);
      const match = stdout.match(/Total(?:\s+reclaimed space)?:\s*([\d.]+\s*[kKMGTP]?B)/);
      resolve(match ? parseDockerSize(match[1]!) : 0);
    });
  });
}

export { findMergedInto };

/** `du -a -d1 --time` over one directory: size and newest mtime of each direct child. */
async function duChildren(dir: string): Promise<Omit<StorageDirEntry, "ignored">[]> {
  const stdout = await new Promise<string>((resolve, reject) => {
    execFile(
      "du",
      ["-a", "-d", "1", "-B1", "--time", "--time-style=+%s", "-x", dir],
      { maxBuffer: 64 * 1024 * 1024, timeout: 10 * 60 * 1000 },
      // du exits 1 on unreadable entries but still prints the rest.
      (error, out) => {
        if (out || !error) resolve(out);
        else reject(error);
      },
    );
  });
  const rows: Omit<StorageDirEntry, "ignored">[] = [];
  for (const line of stdout.split("\n")) {
    const m = /^(\d+)\t(\d+)\t(.+)$/.exec(line);
    if (!m) continue;
    const full = m[3]!;
    if (full === dir) continue;
    const st = await lstat(full).catch(() => null);
    if (!st || st.isSymbolicLink()) continue;
    rows.push({
      name: path.basename(full),
      path: full,
      bytes: Number(m[1]),
      modifiedAt: Number(m[2]) * 1000,
      isDir: st.isDirectory(),
    });
  }
  return rows;
}

/** Which of `paths` git ignores inside `tree`. Empty when `tree` is not a git checkout. */
async function gitIgnored(tree: string, paths: string[]): Promise<Set<string>> {
  if (paths.length === 0) return new Set();
  const stdout = await new Promise<string>((resolve) => {
    const child = execFile(
      "git",
      ["-C", tree, "check-ignore", "--stdin", "-z"],
      { maxBuffer: 16 * 1024 * 1024, timeout: GIT_TIMEOUT_MS },
      // Exit 1 means nothing is ignored.
      (_error, out) => resolve(out ?? ""),
    );
    child.stdin?.end(paths.map((p) => path.relative(tree, p)).join("\0") + "\0");
  });
  return new Set(
    stdout
      .split("\0")
      .filter(Boolean)
      .map((rel) => path.resolve(tree, rel)),
  );
}

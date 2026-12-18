import { execFile, spawn } from "node:child_process";
import { lstat, readFile, readdir } from "node:fs/promises";
import path from "node:path";
import type pino from "pino";
import { runGitCommand } from "../../utils/run-git-command.js";
import { isPathInsideRoot } from "../../utils/path.js";
import { deleteFroggWorktree } from "../../utils/worktree.js";
import { hasRealChanges } from "../../utils/worktree-archive-disk.js";
import { measureDirectory } from "./measure.js";

const DAY_MS = 24 * 60 * 60 * 1000;
export const DEFAULT_WORKTREE_RETENTION_DAYS = 7;
/** Merged worktrees go sooner: their commits already live on the default branch. */
const MERGED_GRACE_MS = DAY_MS;
const GIT_TIMEOUT_MS = 30_000;
const SWEEP_INITIAL_DELAY_MS = 5 * 60 * 1000;
const SWEEP_INTERVAL_MS = 6 * 60 * 60 * 1000;
/** Sizing a worktree with node_modules is disk-bound; reuse a size for a while. */
const SIZE_CACHE_TTL_MS = 30 * 60 * 1000;
const CONCURRENCY = 6;

/**
 * Where a worktree came from. `frogg` lives under Frogg's worktrees root; every
 * other linked worktree of a known repository (Claude Code's
 * `.claude/worktrees/agent-*`, Codex's `~/.codex/worktrees`, hand-made ones)
 * is `external`.
 */
export type WorktreeOwner = "frogg" | "external";

export interface WorktreeEntry {
  path: string;
  repoRoot: string;
  owner: WorktreeOwner;
  branch: string | null;
  locked: boolean;
  /** Git still lists it but the directory is gone. */
  missing: boolean;
  /** Tracked changes or untracked, non-ignored files. Never removed automatically. */
  dirty: boolean;
  /** HEAD is contained in the repository's default branch. */
  merged: boolean;
  /** An active workspace or live agent runs inside it. */
  referenced: boolean;
  lastActivityAt: number;
  bytes: number;
  stale: boolean;
}

export interface WorktreeInventoryOptions {
  worktreesBaseRoot: string;
  froggHome?: string;
  /** Registered project roots. */
  listRepoRoots: () => Promise<string[]>;
  /** Provider config dirs (`~/.claude`, `~/.codex`, account dirs); their `worktrees/` is scanned. */
  listAccountDirs?: () => string[];
  /** Cwds of active workspaces and live agents. */
  listReferencedPaths: () => Promise<string[]>;
  retentionDays?: number;
  now?: () => number;
  logger: pino.Logger;
}

export interface WorktreeCleanupResult {
  bytesFreed: number;
  removed: string[];
}

export class WorktreeInventory {
  private readonly sizes = new Map<string, { at: number; bytes: number }>();

  constructor(private readonly options: WorktreeInventoryOptions) {}

  /** `measure: "stale"` sizes only removal candidates, which is all a sweep needs. */
  async list(options: { measure?: "all" | "stale" } = {}): Promise<WorktreeEntry[]> {
    const repoRoots = await this.discoverRepoRoots();
    // If references can't be read, treat every worktree as in use.
    const referenced =
      (await this.options.listReferencedPaths().catch(() => null))?.map((p) => path.resolve(p)) ??
      null;
    const found: Array<{ repoRoot: string; raw: RawWorktree }> = [];
    const seen = new Set<string>();
    for (const repoRoot of repoRoots) {
      for (const raw of await listLinkedWorktrees(repoRoot)) {
        if (seen.has(raw.path)) continue;
        seen.add(raw.path);
        found.push({ repoRoot, raw });
      }
    }
    const entries = await mapLimit(found, CONCURRENCY, ({ repoRoot, raw }) =>
      this.describe(repoRoot, raw, referenced),
    );
    const measureAll = options.measure !== "stale";
    await mapLimit(entries, CONCURRENCY, async (entry) => {
      if (!entry.missing && (measureAll || entry.stale))
        entry.bytes = await this.sizeOf(entry.path);
    });
    return entries;
  }

  private async sizeOf(target: string): Promise<number> {
    const now = Date.now();
    const cached = this.sizes.get(target);
    if (cached && now - cached.at < SIZE_CACHE_TTL_MS) return cached.bytes;
    const bytes = (await duBytes(target)) ?? (await measureDirectory(target)).bytes;
    this.sizes.set(target, { at: now, bytes });
    return bytes;
  }

  /**
   * Removes every stale worktree. A reaped worktree's local branch is deleted
   * only when its patch is already upstream (merged, cherry-picked or
   * squashed); unmerged branches are kept, so committed work survives.
   */
  async removeStale(owner?: WorktreeOwner): Promise<WorktreeCleanupResult> {
    const result: WorktreeCleanupResult = { bytesFreed: 0, removed: [] };
    for (const entry of await this.list({ measure: "stale" })) {
      if (!entry.stale || (owner && entry.owner !== owner)) continue;
      try {
        // Frogg-owned removal forces past git's own checks, so re-verify just
        // before deleting: an agent may have started or written work since the scan.
        if (!entry.missing && !(await this.stillRemovable(entry.path))) continue;
        await this.remove(entry);
        this.sizes.delete(entry.path);
        if (entry.merged && entry.branch) await this.deleteMergedBranch(entry);
        result.bytesFreed += entry.bytes;
        result.removed.push(entry.path);
      } catch (error) {
        this.options.logger.warn(
          { err: error, path: entry.path },
          "Failed to remove stale worktree",
        );
      }
    }
    if (result.removed.length > 0) {
      this.options.logger.info(
        { removed: result.removed.length, bytesFreed: result.bytesFreed },
        "Removed stale worktrees",
      );
    }
    return result;
  }

  /** Best effort: a branch checked out elsewhere or protected is left alone. */
  private async deleteMergedBranch(entry: WorktreeEntry): Promise<void> {
    const branch = entry.branch;
    if (!branch || isProtectedBranch(branch)) return;
    try {
      const checkedOut = (await listLinkedWorktrees(entry.repoRoot)).some(
        (wt) => wt.branch === branch,
      );
      const main = await runGitCommand(["symbolic-ref", "--quiet", "--short", "HEAD"], {
        cwd: entry.repoRoot,
        timeout: GIT_TIMEOUT_MS,
        acceptExitCodes: [0, 1],
      }).catch(() => null);
      if (checkedOut || main?.stdout.trim() === branch) return;
      // Re-verify against the branch tip, not the scanned HEAD.
      const tip = await runGitCommand(
        ["rev-parse", "--verify", "--quiet", `refs/heads/${branch}`],
        {
          cwd: entry.repoRoot,
          timeout: GIT_TIMEOUT_MS,
          acceptExitCodes: [0, 1],
        },
      ).catch(() => null);
      const head = tip?.exitCode === 0 ? tip.stdout.trim() : null;
      if (!head) return;
      if (!(await findMergedInto(entry.repoRoot, head, await defaultBranchRefs(entry.repoRoot))))
        return;
      await runGitCommand(["branch", "-D", branch], {
        cwd: entry.repoRoot,
        timeout: GIT_TIMEOUT_MS,
      });
    } catch (error) {
      this.options.logger.warn(
        { err: error, branch },
        "Failed to delete merged branch of a reaped worktree",
      );
    }
  }

  private async stillRemovable(worktree: string): Promise<boolean> {
    const referenced = await this.options.listReferencedPaths().catch(() => null);
    if (referenced === null) return false;
    const inUse = referenced
      .map((p) => path.resolve(p))
      .some((cwd) => cwd === worktree || isPathInsideRoot(worktree, cwd));
    return !inUse && !(await isDirty(worktree));
  }

  async remove(
    entry: Pick<WorktreeEntry, "path" | "repoRoot" | "owner" | "missing">,
  ): Promise<void> {
    if (entry.missing) {
      await runGitCommand(["worktree", "prune"], {
        cwd: entry.repoRoot,
        timeout: GIT_TIMEOUT_MS,
      });
      return;
    }
    if (entry.owner === "frogg") {
      await deleteFroggWorktree({
        cwd: entry.repoRoot,
        worktreePath: entry.path,
        froggHome: this.options.froggHome,
        worktreesBaseRoot: this.options.worktreesBaseRoot,
      });
      return;
    }
    // No --force: git re-checks cleanliness and the lock, so a worktree that
    // changed since the scan is left alone.
    await runGitCommand(["worktree", "remove", entry.path], {
      cwd: entry.repoRoot,
      timeout: 120_000,
    });
  }

  private async describe(
    repoRoot: string,
    raw: RawWorktree,
    referencedPaths: string[] | null,
  ): Promise<WorktreeEntry> {
    const now = this.options.now?.() ?? Date.now();
    const owner: WorktreeOwner = isPathInsideRoot(this.options.worktreesBaseRoot, raw.path)
      ? "frogg"
      : "external";
    const referenced =
      referencedPaths === null ||
      referencedPaths.some((cwd) => cwd === raw.path || isPathInsideRoot(raw.path, cwd));
    const base = {
      path: raw.path,
      repoRoot,
      owner,
      branch: raw.branch,
      locked: raw.locked,
      referenced,
    };
    if (raw.prunable || !(await lstat(raw.path).catch(() => null))) {
      return {
        ...base,
        missing: true,
        dirty: false,
        merged: false,
        lastActivityAt: 0,
        bytes: 0,
        stale: !raw.locked,
      };
    }

    // Read activity before running git status in the worktree.
    const lastActivityAt = await lastActivity(raw.path);
    const [dirty, merged] = await Promise.all([isDirty(raw.path), isMerged(repoRoot, raw.head)]);
    const idleMs = now - lastActivityAt;
    const retentionMs = (this.options.retentionDays ?? DEFAULT_WORKTREE_RETENTION_DAYS) * DAY_MS;
    // A detached HEAD that is not merged holds commits no branch keeps.
    const unreachableCommits = raw.branch === null && !merged;
    const stale =
      !raw.locked &&
      !referenced &&
      !dirty &&
      !unreachableCommits &&
      (merged ? idleMs >= MERGED_GRACE_MS : retentionMs > 0 && idleMs >= retentionMs);
    return {
      ...base,
      missing: false,
      dirty,
      merged,
      lastActivityAt,
      bytes: 0,
      stale,
    };
  }

  /** Registered projects plus the repositories behind worktrees found in scanned roots. */
  async discoverRepoRoots(): Promise<string[]> {
    const roots = new Set(
      (await this.options.listRepoRoots().catch(() => [])).map((p) => path.resolve(p)),
    );
    const scanRoots = [
      this.options.worktreesBaseRoot,
      ...(this.options.listAccountDirs?.() ?? []).map((dir) => path.join(dir, "worktrees")),
    ];
    for (const scanRoot of scanRoots) {
      for (const candidate of await findWorktreeDirs(scanRoot, 2)) {
        const repoRoot = await mainRepoRootOf(candidate);
        if (repoRoot) roots.add(repoRoot);
      }
    }
    return [...roots];
  }
}

/**
 * Paths that keep a worktree in use: registered project roots (a project may
 * itself live at a linked worktree) and the cwd of every live agent. Workspace
 * records are deliberately not included: a workspace with no live agents is a
 * ghost and must not pin its worktree.
 */
export function referencedWorktreePaths(input: {
  projectRoots: readonly string[];
  agentCwds: readonly string[];
}): string[] {
  return [...input.projectRoots, ...input.agentCwds];
}

const PROTECTED_BRANCHES = new Set(["main", "master", "frogg-next", "stable"]);

export function isProtectedBranch(branch: string): boolean {
  return PROTECTED_BRANCHES.has(branch) || branch.startsWith("release/");
}

export interface RawWorktree {
  path: string;
  head: string | null;
  branch: string | null;
  locked: boolean;
  prunable: boolean;
}

/** Linked worktrees of `repoRoot`, excluding the main worktree. */
export async function listLinkedWorktrees(repoRoot: string): Promise<RawWorktree[]> {
  const result = await runGitCommand(["worktree", "list", "--porcelain"], {
    cwd: repoRoot,
    timeout: GIT_TIMEOUT_MS,
  }).catch(() => null);
  if (!result) return [];
  return parseWorktreeList(result.stdout).slice(1);
}

export function parseWorktreeList(stdout: string): RawWorktree[] {
  const worktrees: RawWorktree[] = [];
  for (const block of stdout.split(/\n\s*\n/)) {
    const lines = block.split("\n").filter(Boolean);
    const first = lines[0];
    if (!first?.startsWith("worktree ")) continue;
    const entry: RawWorktree = {
      path: path.resolve(first.slice("worktree ".length)),
      head: null,
      branch: null,
      locked: false,
      prunable: false,
    };
    for (const line of lines.slice(1)) {
      if (line.startsWith("HEAD ")) entry.head = line.slice(5);
      else if (line.startsWith("branch "))
        entry.branch = line.slice(7).replace(/^refs\/heads\//, "");
      else if (line === "locked" || line.startsWith("locked ")) entry.locked = true;
      else if (line === "prunable" || line.startsWith("prunable ")) entry.prunable = true;
      else if (line === "bare") entry.prunable = false;
    }
    worktrees.push(entry);
  }
  return worktrees;
}

async function isDirty(worktree: string): Promise<boolean> {
  const result = await runGitCommand(
    ["--no-optional-locks", "status", "--porcelain", "--untracked-files=normal"],
    { cwd: worktree, timeout: GIT_TIMEOUT_MS },
  ).catch(() => null);
  // Unknown state counts as dirty so it is never removed. Untracked build
  // output (dist/, target/, node_modules) doesn't count: it's regenerable.
  return result === null || hasRealChanges(result.stdout);
}

/**
 * `git status --porcelain` lines (tracked + untracked, non-ignored); -1 when
 * unknown. `--no-optional-locks` stops status from rewriting the index, whose
 * mtime is an activity signal.
 */
export async function uncommittedCount(worktree: string): Promise<number> {
  const result = await runGitCommand(
    ["--no-optional-locks", "status", "--porcelain", "--untracked-files=normal"],
    { cwd: worktree, timeout: GIT_TIMEOUT_MS },
  ).catch(() => null);
  if (result === null) return -1;
  return result.stdout.split("\n").filter((line) => line.trim().length > 0).length;
}

async function isMerged(repoRoot: string, head: string | null): Promise<boolean> {
  return (await findMergedInto(repoRoot, head, await defaultBranchRefs(repoRoot))) !== null;
}

export async function defaultBranchRefs(repoRoot: string): Promise<string[]> {
  const refs: string[] = [];
  const originHead = await runGitCommand(
    ["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"],
    { cwd: repoRoot, timeout: GIT_TIMEOUT_MS, acceptExitCodes: [0, 1] },
  ).catch(() => null);
  const remote = originHead?.exitCode === 0 ? originHead.stdout.trim() : "";
  if (remote) refs.push(remote, remote.replace(/^origin\//, ""));
  refs.push("main", "master");
  const existing: string[] = [];
  for (const ref of new Set(refs)) {
    const verified = await runGitCommand(["rev-parse", "--verify", "--quiet", `${ref}^{commit}`], {
      cwd: repoRoot,
      timeout: GIT_TIMEOUT_MS,
      acceptExitCodes: [0, 1],
    }).catch(() => null);
    if (verified?.exitCode === 0) existing.push(ref);
  }
  return existing;
}

/**
 * Latest of the worktree root's mtime, its admin `HEAD`/`index` mtimes and
 * the HEAD commit's committer time.
 *
 * Reflogs (`logs/HEAD`) are deliberately not read: `git gc` expires reflogs
 * for every worktree of a repository at once, which rewrites each
 * `logs/HEAD` and made every worktree look freshly active, so the sweep
 * never found one idle long enough to reap.
 */
export async function lastActivity(worktree: string): Promise<number> {
  const candidates = [worktree];
  const gitDir = await readGitDir(worktree);
  if (gitDir) candidates.push(path.join(gitDir, "HEAD"), path.join(gitDir, "index"));
  let latest = 0;
  for (const candidate of candidates) {
    const stat = await lstat(candidate).catch(() => null);
    if (stat) latest = Math.max(latest, stat.mtimeMs);
  }
  const commit = await runGitCommand(["log", "-1", "--format=%ct", "HEAD"], {
    cwd: worktree,
    timeout: GIT_TIMEOUT_MS,
  }).catch(() => null);
  const seconds = Number.parseInt(commit?.stdout.trim() ?? "", 10);
  if (Number.isFinite(seconds)) latest = Math.max(latest, seconds * 1000);
  return latest;
}

export async function readGitDir(worktree: string): Promise<string | null> {
  const content = await readFile(path.join(worktree, ".git"), "utf8").catch(() => null);
  const match = content?.match(/^gitdir:\s*(.+)$/m);
  if (!match?.[1]) return null;
  return path.resolve(worktree, match[1].trim());
}

export async function mainRepoRootOf(worktree: string): Promise<string | null> {
  const gitDir = await readGitDir(worktree);
  if (!gitDir) return null;
  // <common>/.git/worktrees/<name>
  const commonDir = path.dirname(path.dirname(gitDir));
  if (path.basename(path.dirname(gitDir)) !== "worktrees") return null;
  return path.basename(commonDir) === ".git" ? path.dirname(commonDir) : commonDir;
}

/** Disk usage via `du`, far faster than a JS walk on large trees; null where unavailable. */
export function duBytes(target: string, signal?: AbortSignal): Promise<number | null> {
  if (process.platform === "win32") return Promise.resolve(null);
  return new Promise((resolve) => {
    execFile("du", ["-sk", target], { timeout: 300_000, signal }, (error, stdout) => {
      const kib = Number.parseInt(stdout?.split(/\s/)[0] ?? "", 10);
      // du exits non-zero on unreadable subdirs but still prints a total.
      if (Number.isFinite(kib)) resolve(kib * 1024);
      else resolve(error ? null : 0);
    });
  });
}

export async function mapLimit<T, R>(
  items: T[],
  limit: number,
  fn: (item: T) => Promise<R>,
): Promise<R[]> {
  const results: R[] = [];
  let next = 0;
  const workers = Array.from({ length: Math.min(limit, items.length) }, async () => {
    while (next < items.length) {
      const index = next++;
      results[index] = await fn(items[index]!);
    }
  });
  await Promise.all(workers);
  return results;
}

/** Directories holding a `.git` file, up to `depth` levels below `root`. */
export async function findWorktreeDirs(root: string, depth: number): Promise<string[]> {
  const found: string[] = [];
  const entries = await readdir(root, { withFileTypes: true }).catch(() => []);
  for (const entry of entries) {
    if (!entry.isDirectory()) continue;
    const dir = path.join(root, entry.name);
    const dotGit = await lstat(path.join(dir, ".git")).catch(() => null);
    if (dotGit?.isFile()) found.push(dir);
    else if (depth > 1) found.push(...(await findWorktreeDirs(dir, depth - 1)));
  }
  return found;
}

/** Removes stale worktrees shortly after start, then every few hours. Returns a stop function. */
export function startStaleWorktreeSweep(
  inventory: WorktreeInventory,
  options: { enabled: boolean; logger: pino.Logger },
): () => void {
  if (!options.enabled) return () => undefined;
  let timer: NodeJS.Timeout;
  const schedule = (delay: number) => {
    timer = setTimeout(() => {
      void inventory
        .removeStale()
        .catch((error) => options.logger.warn({ err: error }, "Stale worktree sweep failed"))
        .finally(() => schedule(SWEEP_INTERVAL_MS));
    }, delay);
    timer.unref();
  };
  schedule(SWEEP_INITIAL_DELAY_MS);
  return () => clearTimeout(timer);
}

/** Ranges longer than this skip squash detection; it would cost more than it tells. */
const SQUASH_MAX_AHEAD = 200;
const SQUASH_MAX_BASE_COMMITS = 500;

/**
 * Shared state for checking many refs against the same bases in one pass: `ancestors` maps a
 * base ref to the full refnames already merged into it (one `git for-each-ref --merged` per
 * base instead of one `merge-base` per ref), and `upstreamPatchIds` memoises the squash scan's
 * upstream `git log -p` per range.
 */
export interface MergedBatch {
  ancestors: Map<string, Set<string>>;
  upstreamPatchIds: Map<string, Promise<string[]>>;
}

/** Builds a MergedBatch: refnames under `patterns` reachable from each base. */
export async function mergedBatch(
  repoRoot: string,
  bases: string[],
  patterns: string[],
): Promise<MergedBatch> {
  const ancestors = new Map<string, Set<string>>();
  await Promise.all(
    bases.map(async (ref) => {
      const result = await runGitCommand(
        ["for-each-ref", "--format=%(refname)", `--merged=${ref}`, ...patterns],
        { cwd: repoRoot, timeout: GIT_TIMEOUT_MS },
      ).catch(() => null);
      // On failure leave the base out: findMergedInto falls back to per-ref checks.
      if (result) ancestors.set(ref, new Set(result.stdout.split("\n").filter(Boolean)));
    }),
  );
  return { ancestors, upstreamPatchIds: new Map() };
}

/**
 * The base ref HEAD has landed in, or null. Counts a fast-forward/merge (HEAD
 * is an ancestor), a rebase or cherry-pick (every commit's patch-id is
 * upstream, per `git cherry`) and a squash merge (the branch's whole diff
 * matches one upstream commit's patch-id).
 */
export async function findMergedInto(
  repoRoot: string,
  head: string | null,
  bases: string[],
  batch?: MergedBatch,
): Promise<string | null> {
  if (!head) return null;
  for (const ref of bases) {
    const known = batch?.ancestors.get(ref);
    if (known) {
      if (known.has(head)) return ref;
      continue;
    }
    const result = await runGitCommand(["merge-base", "--is-ancestor", head, ref], {
      cwd: repoRoot,
      timeout: GIT_TIMEOUT_MS,
      acceptExitCodes: [0, 1],
    }).catch(() => null);
    if (result?.exitCode === 0) return ref;
  }
  for (const ref of bases) {
    if (await isSquashOrRebaseMerged(repoRoot, head, ref, batch)) return ref;
  }
  return null;
}

async function isSquashOrRebaseMerged(
  repoRoot: string,
  head: string,
  ref: string,
  batch?: MergedBatch,
): Promise<boolean> {
  const mergeBase = await runGitCommand(["merge-base", ref, head], {
    cwd: repoRoot,
    timeout: GIT_TIMEOUT_MS,
    acceptExitCodes: [0, 1],
  }).catch(() => null);
  const base = mergeBase?.exitCode === 0 ? mergeBase.stdout.trim() : "";
  if (!base) return false;
  const ahead = await runGitCommand(["rev-list", "--count", `${base}..${head}`], {
    cwd: repoRoot,
    timeout: GIT_TIMEOUT_MS,
  }).catch(() => null);
  const aheadCount = Number.parseInt(ahead?.stdout.trim() ?? "", 10);
  if (!Number.isFinite(aheadCount) || aheadCount === 0 || aheadCount > SQUASH_MAX_AHEAD) {
    return false;
  }
  const cherry = await runGitCommand(["cherry", ref, head, base], {
    cwd: repoRoot,
    timeout: GIT_TIMEOUT_MS,
  }).catch(() => null);
  if (!cherry) return false;
  const lines = cherry.stdout.split("\n").filter(Boolean);
  if (lines.length > 0 && lines.every((line) => line.startsWith("-"))) return true;
  // Squash: one upstream commit carries the branch's combined change.
  const [branchId] = await patchIds(repoRoot, ["diff", base, head]);
  if (!branchId) return false;
  const upstreamArgs = [
    "log",
    "-p",
    "--no-merges",
    `--max-count=${SQUASH_MAX_BASE_COMMITS}`,
    `${base}..${ref}`,
  ];
  const key = `${base}..${ref}`;
  let pending = batch?.upstreamPatchIds.get(key);
  if (!pending) {
    // A scan cut short by the timeout is partial: keep it out of the cache so later heads retry.
    pending = patchIds(repoRoot, upstreamArgs, () => batch?.upstreamPatchIds.delete(key));
    batch?.upstreamPatchIds.set(key, pending);
  }
  const upstream = await pending;
  return upstream.includes(branchId);
}

/** `git <args> | git patch-id --stable`, the ids only. */
function patchIds(cwd: string, args: string[], onTimeout?: () => void): Promise<string[]> {
  return new Promise((resolve) => {
    const producer = spawn("git", ["--no-pager", ...args], {
      cwd,
      stdio: ["ignore", "pipe", "ignore"],
    });
    const consumer = spawn("git", ["patch-id", "--stable"], {
      cwd,
      stdio: ["pipe", "pipe", "ignore"],
    });
    const timer = setTimeout(() => {
      onTimeout?.();
      producer.kill();
      consumer.kill();
    }, GIT_TIMEOUT_MS);
    producer.stdout.pipe(consumer.stdin);
    producer.on("error", () => consumer.stdin.end());
    consumer.stdin.on("error", () => undefined);
    let out = "";
    consumer.stdout.on("data", (chunk: Buffer) => {
      out += chunk.toString("utf8");
    });
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      // oxlint-disable-next-line eslint-plugin-promise/no-multiple-resolved -- guarded by `settled`
      resolve(
        out
          .split("\n")
          .map((line) => line.split(" ")[0] ?? "")
          .filter(Boolean),
      );
    };
    consumer.on("close", finish);
    consumer.on("error", finish);
  });
}

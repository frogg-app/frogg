import { execFile } from "node:child_process";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import type pino from "pino";
import { runGitCommand } from "../../utils/run-git-command.js";
import {
  classifyBranch,
  classifyWorktree,
  countItems,
  isProtectedBranch,
  parseRefs,
  type HygieneCounts,
  type HygieneItem,
} from "./branch-hygiene-classify.js";
import {
  findMergedInto,
  mapLimit,
  mergedBatch,
  parseWorktreeList,
  type WorktreeEntry,
} from "./worktree-inventory.js";

const GIT_TIMEOUT_MS = 60_000;
const BASE_NAMES = ["main", "master", "frogg-next"];

export interface BranchHygieneSettings {
  /** Delete merged/gone local branches and cleanable worktrees on each periodic pass. Never remote. */
  autoCleanLocal: boolean;
  /** Prompt when a repo's cleanable count reaches this. */
  threshold: number;
  intervalMinutes: number;
}

export const DEFAULT_BRANCH_HYGIENE_SETTINGS: BranchHygieneSettings = {
  autoCleanLocal: false,
  threshold: 10,
  intervalMinutes: 360,
};

export interface BranchHygieneReport {
  cwd: string;
  repoRoot: string;
  generatedAt: string;
  remote: string | null;
  bases: string[];
  ghAvailable: boolean;
  items: HygieneItem[];
  counts: HygieneCounts;
  cleanable: number;
}

export interface BranchHygienePrompt {
  cwd: string;
  repoRoot: string;
  merged: number;
  staleWorktrees: number;
  cleanable: number;
}

export interface DeleteResult {
  id: string;
  ok: boolean;
  error: string | null;
}

/** Worktree access, satisfied by WorktreeInventory. */
export interface HygieneWorktrees {
  list(): Promise<WorktreeEntry[]>;
  remove(entry: Pick<WorktreeEntry, "path" | "repoRoot" | "owner" | "missing">): Promise<void>;
}

export interface BranchHygieneOptions {
  froggHome: string;
  worktrees: HygieneWorktrees;
  listRepoRoots: () => Promise<string[]>;
  /** Cwds of live agents; their branches count as active. */
  listLiveAgentCwds?: () => string[];
  logger: pino.Logger;
  now?: () => number;
  /** Override for tests: returns open-PR head branch names or null if unknown. */
  openPrBranches?: (repoRoot: string) => Promise<Set<string> | null>;
  /** Skip `git fetch --prune` (tests). */
  fetch?: boolean;
}

async function git(cwd: string, args: string[], accept: number[] = [0]) {
  return runGitCommand(args, { cwd, timeout: GIT_TIMEOUT_MS, acceptExitCodes: accept });
}

function ghOpenPrBranches(repoRoot: string): Promise<Set<string> | null> {
  return new Promise((resolve) => {
    execFile(
      "gh",
      ["pr", "list", "--state", "open", "--limit", "1000", "--json", "headRefName"],
      { cwd: repoRoot, timeout: 30_000, maxBuffer: 16 << 20 },
      (error, stdout) => {
        if (error) return resolve(null);
        try {
          const rows = JSON.parse(stdout) as Array<{ headRefName: string }>;
          resolve(new Set(rows.map((row) => row.headRefName)));
        } catch {
          resolve(null);
        }
      },
    );
  });
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message.split("\n")[0]! : String(error);
}

/** One `project.branches.report_progress` step (without requestId/cwd). */
export interface BranchReportProgress {
  phase: string;
  item: string | null;
  completed: number;
  total: number | null;
}

export class BranchHygieneService {
  private readonly last = new Map<string, number>();
  private settingsCache: Record<string, Partial<BranchHygieneSettings>> | null = null;
  private timer: NodeJS.Timeout | null = null;
  private readonly promptListeners = new Set<(prompt: BranchHygienePrompt) => void>();

  constructor(private readonly options: BranchHygieneOptions) {}

  private get settingsPath(): string {
    return path.join(this.options.froggHome, "branch-hygiene.json");
  }

  private async loadAll(): Promise<Record<string, Partial<BranchHygieneSettings>>> {
    if (this.settingsCache) return this.settingsCache;
    const raw = await readFile(this.settingsPath, "utf8").catch(() => null);
    let parsed: Record<string, Partial<BranchHygieneSettings>> = {};
    try {
      const value = raw ? (JSON.parse(raw) as { repos?: typeof parsed }) : null;
      parsed = value?.repos ?? {};
    } catch {
      parsed = {};
    }
    this.settingsCache = parsed;
    return parsed;
  }

  async getSettings(repoRoot: string): Promise<BranchHygieneSettings> {
    const all = await this.loadAll();
    return { ...DEFAULT_BRANCH_HYGIENE_SETTINGS, ...all[repoRoot] };
  }

  async updateSettings(
    cwd: string,
    patch: Partial<BranchHygieneSettings>,
  ): Promise<BranchHygieneSettings> {
    const repoRoot = await this.resolveRepoRoot(cwd);
    const all = await this.loadAll();
    const next = { ...(await this.getSettings(repoRoot)) };
    if (typeof patch.autoCleanLocal === "boolean") next.autoCleanLocal = patch.autoCleanLocal;
    if (typeof patch.threshold === "number" && patch.threshold >= 1)
      next.threshold = Math.floor(patch.threshold);
    if (typeof patch.intervalMinutes === "number" && patch.intervalMinutes >= 15)
      next.intervalMinutes = Math.floor(patch.intervalMinutes);
    all[repoRoot] = next;
    await mkdir(this.options.froggHome, { recursive: true });
    await writeFile(this.settingsPath, JSON.stringify({ repos: all }, null, 2));
    return next;
  }

  /** Main repository root for any checkout (a linked worktree resolves to its main repo). */
  async resolveRepoRoot(cwd: string): Promise<string> {
    const result = await git(cwd, ["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    const common = result.stdout.trim();
    return path.basename(common) === ".git" ? path.dirname(common) : common;
  }

  private async pickRemote(repoRoot: string): Promise<string | null> {
    const remotes = (await git(repoRoot, ["remote"]).catch(() => null))?.stdout
      .split("\n")
      .map((r) => r.trim())
      .filter(Boolean);
    if (!remotes?.length) return null;
    return remotes.includes("origin") ? "origin" : remotes[0]!;
  }

  private async defaultBranch(repoRoot: string, remote: string | null): Promise<string | null> {
    if (!remote) return null;
    const result = await git(
      repoRoot,
      ["symbolic-ref", "--quiet", "--short", `refs/remotes/${remote}/HEAD`],
      [0, 1, 128],
    ).catch(() => null);
    const ref = result?.exitCode === 0 ? result.stdout.trim() : "";
    return ref ? ref.slice(remote.length + 1) : null;
  }

  private async baseRefs(repoRoot: string, remote: string | null, def: string | null) {
    const names = [...new Set([...(def ? [def] : []), ...BASE_NAMES])];
    const candidates = names.flatMap((n) => (remote ? [`${remote}/${n}`, n] : [n]));
    const ok = await Promise.all(
      candidates.map((ref) =>
        git(repoRoot, ["rev-parse", "--verify", "--quiet", `${ref}^{commit}`], [0, 1, 128])
          .then((r) => r.exitCode === 0)
          .catch(() => false),
      ),
    );
    return candidates.filter((_, i) => ok[i]);
  }

  async report(
    cwd: string,
    options: { refresh?: boolean; onProgress?: (progress: BranchReportProgress) => void } = {},
  ): Promise<BranchHygieneReport> {
    const repoRoot = await this.resolveRepoRoot(cwd);
    const now = this.options.now?.() ?? Date.now();
    const remote = await this.pickRemote(repoRoot);
    // Progress frames are throttled; the last item of each phase always goes out.
    let lastSent = 0;
    const progress = (p: BranchReportProgress, force = false) => {
      if (!options.onProgress) return;
      const t = Date.now();
      if (!force && t - lastSent < 100) return;
      lastSent = t;
      options.onProgress(p);
    };
    progress({ phase: "fetching", item: remote, completed: 0, total: null }, true);
    // The open-PR lookup (network) runs alongside the fetch.
    const prsPending = (this.options.openPrBranches ?? ghOpenPrBranches)(repoRoot).catch(
      () => null,
    );
    if (remote && options.refresh !== false && this.options.fetch !== false) {
      await git(repoRoot, ["fetch", "--prune", "--quiet", remote]).catch((error) =>
        this.options.logger.debug({ err: error, repoRoot }, "branch hygiene fetch failed"),
      );
    }
    const def = await this.defaultBranch(repoRoot, remote);
    const protectedNames = def ? [def] : [];
    const bases = await this.baseRefs(repoRoot, remote, def);
    const batch = await mergedBatch(
      repoRoot,
      bases,
      remote ? ["refs/heads", `refs/remotes/${remote}`] : ["refs/heads"],
    );
    const prs = await prsPending;

    const worktreeList = parseWorktreeList(
      (await git(repoRoot, ["worktree", "list", "--porcelain"])).stdout,
    );
    const checkedOut = new Set(worktreeList.map((w) => w.branch).filter((b): b is string => !!b));
    const liveCwds = (this.options.listLiveAgentCwds?.() ?? []).map((p) => path.resolve(p));
    const liveBranches = new Set(
      worktreeList
        .filter(
          (w) => w.branch && liveCwds.some((c) => c === w.path || c.startsWith(w.path + path.sep)),
        )
        .map((w) => w.branch!),
    );

    const items: HygieneItem[] = [];
    const locals = parseRefs(
      (
        await git(repoRoot, [
          "for-each-ref",
          "--format=%(refname:short)\t%(committerdate:unix)\t%(upstream:track)",
          "refs/heads",
        ])
      ).stdout,
    );
    const remotes = remote
      ? parseRefs(
          (
            await git(repoRoot, [
              "for-each-ref",
              "--format=%(refname:short)\t%(committerdate:unix)",
              `refs/remotes/${remote}`,
            ])
          ).stdout,
        ).filter((ref) => ref.name !== remote && ref.name.startsWith(`${remote}/`))
      : [];
    const entries = (await this.options.worktrees.list()).filter(
      (entry) => path.resolve(entry.repoRoot) === path.resolve(repoRoot),
    );
    const total = locals.length + remotes.length + entries.length;
    let completed = 0;
    const done = (phase: string, item: string) => {
      completed += 1;
      progress({ phase, item, completed, total }, completed === total);
    };
    progress({ phase: "branches", item: null, completed, total }, true);
    const mergedOf = async (ref: string, name: string) =>
      isProtectedBranch(name, protectedNames) ? null : findMergedInto(repoRoot, ref, bases, batch);
    items.push(
      ...(await mapLimit(locals, 6, async (ref) => {
        const item = classifyBranch(
          {
            kind: "local",
            branch: ref.name,
            at: ref.at,
            gone: ref.gone,
            mergedInto: checkedOut.has(ref.name)
              ? null
              : await mergedOf(`refs/heads/${ref.name}`, ref.name),
            openPr: prs ? prs.has(ref.name) : null,
            checkedOut: checkedOut.has(ref.name),
            liveAgent: liveBranches.has(ref.name),
            protectedNames,
          },
          { now },
        );
        done("branches", ref.name);
        return item;
      })),
    );
    if (remote) {
      items.push(
        ...(await mapLimit(remotes, 6, async (ref) => {
          const branch = ref.name.slice(remote.length + 1);
          const item = classifyBranch(
            {
              kind: "remote",
              branch,
              remote,
              at: ref.at,
              mergedInto: prs?.has(branch)
                ? null
                : await mergedOf(`refs/remotes/${ref.name}`, branch),
              openPr: prs ? prs.has(branch) : null,
              liveAgent: liveBranches.has(branch),
              protectedNames,
            },
            { now },
          );
          done("branches", ref.name);
          return item;
        })),
      );
    }
    for (const entry of entries) {
      items.push(classifyWorktree(entry));
      done("worktrees", entry.branch ?? path.basename(entry.path));
    }

    const counts = countItems(items);
    return {
      cwd,
      repoRoot,
      generatedAt: new Date(now).toISOString(),
      remote,
      bases,
      ghAvailable: prs !== null,
      items,
      counts,
      cleanable: items.filter((item) => item.cleanable).length,
    };
  }

  /**
   * Deletes the given item ids after re-classifying them against a fresh report; only items
   * still cleanable go. Remote branches need `confirmRemote`.
   */
  async delete(
    cwd: string,
    ids: string[],
    options: { confirmRemote?: boolean; report?: BranchHygieneReport } = {},
  ): Promise<DeleteResult[]> {
    const report = options.report ?? (await this.report(cwd, { refresh: false }));
    const byId = new Map(report.items.map((item) => [item.id, item]));
    const entries = ids.some((id) => id.startsWith("worktree:"))
      ? await this.options.worktrees.list()
      : [];
    const results: DeleteResult[] = [];
    // Worktrees first: a branch checked out in a removed worktree becomes deletable.
    const ordered = [...ids].sort(
      (a, b) => Number(!a.startsWith("worktree:")) - Number(!b.startsWith("worktree:")),
    );
    for (const id of ordered) {
      const item = byId.get(id);
      if (!item) {
        results.push({ id, ok: false, error: "not found" });
        continue;
      }
      if (!item.cleanable) {
        results.push({ id, ok: false, error: `not cleanable: ${item.reason}` });
        continue;
      }
      try {
        if (item.kind === "worktree") {
          const entry = entries.find((e) => path.resolve(e.path) === path.resolve(item.path!));
          if (!entry) throw new Error("worktree not found");
          await this.options.worktrees.remove(entry);
        } else if (item.kind === "local") {
          await git(report.repoRoot, ["branch", "-D", item.name]);
        } else {
          if (!options.confirmRemote) throw new Error("remote deletion needs confirmation");
          const remote = report.remote;
          if (!remote) throw new Error("no remote");
          const branch = item.name.slice(remote.length + 1);
          await git(report.repoRoot, ["push", "--quiet", remote, `:refs/heads/${branch}`]);
        }
        results.push({ id, ok: true, error: null });
      } catch (error) {
        results.push({ id, ok: false, error: errorText(error) });
      }
    }
    // Branches freed by a removed worktree are re-evaluated on the next report.
    return ids.map((id) => results.find((r) => r.id === id)!);
  }

  onPrompt(listener: (prompt: BranchHygienePrompt) => void): () => void {
    this.promptListeners.add(listener);
    return () => this.promptListeners.delete(listener);
  }

  /** One pass over every project: auto-clean locally if enabled, prompt on threshold crossing. */
  async sweep(): Promise<void> {
    const roots = [...new Set(await this.options.listRepoRoots().catch(() => []))];
    const seen = new Set<string>();
    for (const root of roots) {
      let repoRoot: string;
      try {
        repoRoot = await this.resolveRepoRoot(root);
      } catch {
        continue;
      }
      if (seen.has(repoRoot)) continue;
      seen.add(repoRoot);
      try {
        await this.sweepRepo(repoRoot);
      } catch (error) {
        this.options.logger.warn({ err: error, repoRoot }, "branch hygiene pass failed");
      }
    }
  }

  async sweepRepo(repoRoot: string): Promise<void> {
    const settings = await this.getSettings(repoRoot);
    let report = await this.report(repoRoot);
    if (settings.autoCleanLocal) {
      const ids = report.items
        .filter((item) => item.cleanable && item.kind !== "remote")
        .map((item) => item.id);
      if (ids.length > 0) {
        await this.delete(repoRoot, ids, { report });
        report = await this.report(repoRoot, { refresh: false });
      }
    }
    const previous = this.last.get(repoRoot) ?? 0;
    this.last.set(repoRoot, report.cleanable);
    if (crossedThreshold(previous, report.cleanable, settings.threshold)) {
      const prompt: BranchHygienePrompt = {
        cwd: repoRoot,
        repoRoot,
        merged: report.items.filter((i) => i.kind !== "worktree" && i.category === "merged").length,
        staleWorktrees: report.counts.worktrees,
        cleanable: report.cleanable,
      };
      for (const listener of this.promptListeners) listener(prompt);
    }
  }

  start(options: { initialDelayMs?: number; intervalMs?: number } = {}): void {
    const interval = options.intervalMs ?? DEFAULT_BRANCH_HYGIENE_SETTINGS.intervalMinutes * 60_000;
    const schedule = (delay: number) => {
      this.timer = setTimeout(() => {
        void this.sweep().finally(() => schedule(interval));
      }, delay);
      this.timer.unref();
    };
    schedule(options.initialDelayMs ?? 10 * 60_000);
  }

  stop(): void {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
  }
}

export function crossedThreshold(previous: number, current: number, threshold: number): boolean {
  return previous < threshold && current >= threshold;
}

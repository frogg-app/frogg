/**
 * Pure classification for branch & worktree hygiene. Ported from
 * scripts/git/prune-branches.mjs so the daemon, not CI, decides what is safe
 * to clean. Git access lives in branch-hygiene.ts.
 */

export type HygieneKind = "local" | "remote" | "worktree";
export type HygieneCategory = "merged" | "gone" | "stale" | "active" | "protected";

export interface HygieneItem {
  id: string;
  kind: HygieneKind;
  name: string;
  path: string | null;
  category: HygieneCategory;
  reason: string;
  lastCommitAt: string | null;
  cleanable: boolean;
}

export interface HygieneCounts {
  merged: number;
  gone: number;
  stale: number;
  active: number;
  protected: number;
  /** Cleanable worktrees. */
  worktrees: number;
}

export const DEFAULT_STALE_DAYS = 30;
const DAY_MS = 24 * 60 * 60 * 1000;
const PROTECTED = new Set(["main", "master", "frogg-next", "stable", "HEAD"]);
const PROTECTED_PREFIXES = ["release/", "archive/", "backup/"];

export function isProtectedBranch(branch: string, extra: readonly string[] = []): boolean {
  return (
    PROTECTED.has(branch) ||
    extra.includes(branch) ||
    PROTECTED_PREFIXES.some((prefix) => branch.startsWith(prefix))
  );
}

export function itemId(kind: HygieneKind, nameOrPath: string): string {
  return `${kind}:${nameOrPath}`;
}

const CLEANABLE: ReadonlySet<HygieneCategory> = new Set(["merged", "gone", "stale"]);

function iso(at: number | null): string | null {
  return at && Number.isFinite(at) && at > 0 ? new Date(at).toISOString() : null;
}

export interface BranchFacts {
  kind: "local" | "remote";
  /** Branch name without the remote prefix. */
  branch: string;
  /** Remote name for remote branches (id is `remote:<remote>/<branch>`). */
  remote?: string;
  /** Tip committer time, epoch ms. */
  at: number;
  /** Local branch whose upstream was deleted. */
  gone?: boolean;
  /** Base ref already carrying the branch's patch, or null. */
  mergedInto: string | null;
  /** Open PR for this branch; null when PR data is unavailable. */
  openPr: boolean | null;
  /** Checked out in some worktree. */
  checkedOut?: boolean;
  /** A live agent works on it. */
  liveAgent?: boolean;
  /** Extra protected names (the repo's default branch). */
  protectedNames?: readonly string[];
}

export function classifyBranch(
  facts: BranchFacts,
  options: { now: number; staleDays?: number },
): HygieneItem {
  const full =
    facts.kind === "remote" ? `${facts.remote ?? "origin"}/${facts.branch}` : facts.branch;
  const base = {
    id: itemId(facts.kind, full),
    kind: facts.kind,
    name: full,
    path: null,
    lastCommitAt: iso(facts.at),
  };
  const make = (category: HygieneCategory, reason: string): HygieneItem => ({
    ...base,
    category,
    reason,
    cleanable: CLEANABLE.has(category),
  });
  if (isProtectedBranch(facts.branch, facts.protectedNames)) return make("protected", "protected");
  if (facts.checkedOut) return make("active", "checked out in a worktree");
  if (facts.liveAgent) return make("active", "a live agent uses it");
  if (facts.openPr === true) return make("active", "open pull request");
  if (facts.mergedInto) return make("merged", `patch in ${facts.mergedInto}`);
  if (facts.kind === "local" && facts.gone) return make("gone", "upstream gone");
  const days = options.staleDays ?? DEFAULT_STALE_DAYS;
  // Without PR data we can't tell what is in review, so nothing is stale.
  if (facts.openPr === false && facts.at > 0 && facts.at < options.now - days * DAY_MS) {
    return make("stale", `older than ${days}d, no open PR`);
  }
  return make("active", "recent work");
}

export interface WorktreeFacts {
  path: string;
  branch: string | null;
  locked: boolean;
  missing: boolean;
  dirty: boolean;
  merged: boolean;
  referenced: boolean;
  stale: boolean;
  lastActivityAt: number;
}

export function classifyWorktree(facts: WorktreeFacts): HygieneItem {
  const make = (category: HygieneCategory, reason: string): HygieneItem => ({
    id: itemId("worktree", facts.path),
    kind: "worktree",
    name: facts.branch ?? "(detached)",
    path: facts.path,
    category,
    reason,
    lastCommitAt: iso(facts.lastActivityAt),
    cleanable: CLEANABLE.has(category),
  });
  if (facts.missing) return make("gone", "directory missing");
  if (facts.referenced) return make("active", "an agent or workspace uses it");
  if (facts.locked) return make("protected", "locked");
  if (facts.dirty) return make("active", "uncommitted changes");
  if (facts.merged) return make("merged", "merged into the default branch");
  if (facts.stale) return make("stale", "idle past retention");
  return make("active", "recent work");
}

export function countItems(items: readonly HygieneItem[]): HygieneCounts {
  const counts: HygieneCounts = {
    merged: 0,
    gone: 0,
    stale: 0,
    active: 0,
    protected: 0,
    worktrees: 0,
  };
  for (const item of items) {
    counts[item.category] += 1;
    if (item.kind === "worktree" && item.cleanable) counts.worktrees += 1;
  }
  return counts;
}

/** Parses `git for-each-ref --format=%(refname:short)\t%(committerdate:unix)\t%(upstream:track)`. */
export function parseRefs(stdout: string): Array<{ name: string; at: number; gone: boolean }> {
  return stdout
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [name = "", ts = "0", track = ""] = line.split("\t");
      return { name, at: Number(ts) * 1000, gone: track === "[gone]" };
    })
    .filter((ref) => ref.name.length > 0);
}

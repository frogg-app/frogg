import { lstat } from "node:fs/promises";

import { countDetachedHeadOnlyCommits } from "../../../utils/branch-safety.js";
import { runGitCommand } from "../../../utils/run-git-command.js";
import { parseWorktreeList } from "../../../utils/worktree-porcelain.js";
import type { ProviderWorktreeRecord } from "../agent-storage.js";
import { describeWorktree } from "./provider-worktrees.js";

const GIT_TIMEOUT_MS = 15_000;

/**
 * Why removing a worktree would lose something. Wire values (agent.delete.response,
 * workspace.delete.inspect.response): clients must show unknown ones generically.
 */
export type WorktreeRiskReason =
  | "uncommitted_changes"
  | "locked"
  | "unreachable_commits"
  | "unknown_state";

/** `branch` is the one checked out now, null when detached or unknown. */
export type ProviderWorktreeState =
  | { kind: "missing" }
  | { kind: "clean"; repoRoot: string; branch: string | null }
  | {
      kind: "at_risk";
      repoRoot: string | null;
      branch: string | null;
      reasons: WorktreeRiskReason[];
    };

/**
 * What removing a registered worktree would lose. Clean means `git worktree remove` without
 * force would take nothing but ignored files; anything else is at risk and goes only on the
 * user's confirmation. A state git cannot read counts as at risk, as the stale sweep does.
 */
export async function inspectProviderWorktree(
  worktree: ProviderWorktreeRecord,
): Promise<ProviderWorktreeState> {
  if (!(await exists(worktree.path))) return { kind: "missing" };
  let repoRoot = worktree.repoRoot;
  let branch: string | null = null;
  try {
    const described = await describeWorktree(worktree.path);
    repoRoot ??= described.repoRoot;
    branch = described.branch;
    if (!repoRoot) throw new Error("no repository");
    const reasons: WorktreeRiskReason[] = [];
    if (await hasUncommittedChanges(worktree.path)) reasons.push("uncommitted_changes");
    if (await isLocked(repoRoot, worktree.path)) reasons.push("locked");
    if (await holdsUnreachableCommits(worktree.path)) reasons.push("unreachable_commits");
    return reasons.length > 0
      ? { kind: "at_risk", repoRoot, branch, reasons }
      : { kind: "clean", repoRoot, branch };
  } catch {
    return { kind: "at_risk", repoRoot, branch, reasons: ["unknown_state"] };
  }
}

/**
 * Removes a registered worktree; its branch is always kept. Without `force` it removes only a
 * worktree that is clean when checked again here, and git re-checks too. With `force` (the
 * user confirmed losing what it holds) it goes whatever its state, locked included. A
 * directory already gone has git's entry pruned. Throws when the worktree is still there.
 */
export async function removeProviderWorktree(
  worktree: ProviderWorktreeRecord,
  options: { force: boolean },
): Promise<void> {
  const state = await inspectProviderWorktree(worktree);
  if (state.kind === "missing") {
    // With its repository gone too, git has no entry left to prune.
    if (worktree.repoRoot && (await exists(worktree.repoRoot))) {
      await runGitCommand(["worktree", "prune"], {
        cwd: worktree.repoRoot,
        timeout: GIT_TIMEOUT_MS,
      });
    }
    return;
  }
  if (state.kind === "at_risk" && !options.force) {
    throw new Error(
      `The worktree ${worktree.path} now holds work that would be lost (${state.reasons.join(", ")}).`,
    );
  }
  if (!state.repoRoot) {
    throw new Error(`The worktree ${worktree.path} has no repository git can find.`);
  }
  await runGitCommand(
    ["worktree", "remove", ...(options.force ? ["--force", "--force"] : []), worktree.path],
    { cwd: state.repoRoot, timeout: 120_000 },
  );
}

async function exists(target: string): Promise<boolean> {
  return (await lstat(target).catch(() => null)) !== null;
}

async function hasUncommittedChanges(worktreePath: string): Promise<boolean> {
  const status = await runGitCommand(["status", "--porcelain", "--untracked-files=normal"], {
    cwd: worktreePath,
    timeout: GIT_TIMEOUT_MS,
  });
  return status.stdout.trim().length > 0;
}

async function isLocked(repoRoot: string, worktreePath: string): Promise<boolean> {
  const list = await runGitCommand(["worktree", "list", "--porcelain"], {
    cwd: repoRoot,
    timeout: GIT_TIMEOUT_MS,
  });
  const resolved = (await describeWorktree(worktreePath)).path;
  return parseWorktreeList(list.stdout).some(
    (entry) => entry.locked && (entry.path === resolved || entry.path === worktreePath),
  );
}

async function holdsUnreachableCommits(worktreePath: string): Promise<boolean> {
  const symbolic = await runGitCommand(["symbolic-ref", "--quiet", "HEAD"], {
    cwd: worktreePath,
    timeout: GIT_TIMEOUT_MS,
    acceptExitCodes: [0, 1],
  });
  if (symbolic.exitCode === 0) return false;
  return (await countDetachedHeadOnlyCommits(worktreePath)) > 0;
}

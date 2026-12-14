import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import { afterEach, beforeEach, describe, expect, it } from "vitest";

import {
  countBranchOnlyCommits,
  countDetachedHeadOnlyCommits,
  deleteLocalBranch,
  findBranchUsers,
} from "./branch-safety.js";

describe("workspace delete branch helpers", () => {
  let repo: string;

  const git = (...args: string[]) =>
    execFileSync("git", args, { cwd: repo, encoding: "utf8" }).trim();
  const commit = (name: string) => {
    writeFileSync(path.join(repo, name), name);
    git("add", name);
    git("commit", "-q", "-m", name);
  };

  beforeEach(() => {
    repo = mkdtempSync(path.join(os.tmpdir(), "frogg-branch-delete-"));
    git("init", "-q", "-b", "main");
    git("config", "user.email", "test@example.com");
    git("config", "user.name", "Test");
    commit("base");
    git("checkout", "-q", "-b", "feature/thing");
    commit("one");
    commit("two");
    git("checkout", "-q", "main");
  });

  afterEach(() => {
    rmSync(repo, { recursive: true, force: true });
  });

  it("counts only the commits no other ref reaches", async () => {
    await expect(countBranchOnlyCommits(repo, "feature/thing")).resolves.toBe(2);
    git("branch", "keep", "feature/thing~1");
    await expect(countBranchOnlyCommits(repo, "feature/thing")).resolves.toBe(1);
  });

  it("deletes an unmerged branch", async () => {
    await deleteLocalBranch(repo, "feature/thing");
    expect(git("branch", "--list", "feature/thing")).toBe("");
  });

  it("refuses a name git would read as an option", async () => {
    await expect(deleteLocalBranch(repo, "-D")).rejects.toThrow(/unsafe name/);
  });

  it("deletes a branch whose worktree folder was removed without telling git", async () => {
    const worktree = mkdtempSync(path.join(os.tmpdir(), "frogg-branch-worktree-"));
    rmSync(worktree, { recursive: true, force: true });
    git("worktree", "add", "-q", worktree, "feature/thing");
    rmSync(worktree, { recursive: true, force: true });

    await deleteLocalBranch(repo, "feature/thing");

    expect(git("branch", "--list", "feature/thing")).toBe("");
  });

  it("counts a detached HEAD's commits that no ref reaches, with the same rule", async () => {
    const worktree = mkdtempSync(path.join(os.tmpdir(), "frogg-branch-detached-"));
    rmSync(worktree, { recursive: true, force: true });
    git("worktree", "add", "-q", "--detach", worktree, "feature/thing");
    try {
      await expect(countDetachedHeadOnlyCommits(worktree)).resolves.toBe(0);
      execFileSync("git", ["commit", "-q", "--allow-empty", "-m", "loose"], { cwd: worktree });
      await expect(countDetachedHeadOnlyCommits(worktree)).resolves.toBe(1);
    } finally {
      rmSync(worktree, { recursive: true, force: true });
    }
  });

  describe("findBranchUsers", () => {
    const session = (workspaceId: string, branch: string, archived = false) => ({
      workspaceId,
      branch,
      mainRepoRoot: repo,
      archived,
    });

    it("finds a checkout of the branch, the main one included", async () => {
      git("checkout", "-q", "feature/thing");
      await expect(
        findBranchUsers({ repoRoot: repo, branch: "feature/thing", sessions: [] }),
      ).resolves.toEqual([`the checkout at ${repo}`]);
    });

    it("ignores the worktrees and sessions the same delete removes", async () => {
      const worktree = mkdtempSync(path.join(os.tmpdir(), "frogg-branch-users-"));
      rmSync(worktree, { recursive: true, force: true });
      git("worktree", "add", "-q", worktree, "feature/thing");
      try {
        await expect(
          findBranchUsers({
            repoRoot: repo,
            branch: "feature/thing",
            sessions: [session("w-1", "feature/thing")],
            ignoreWorktreePaths: [worktree],
            ignoreWorkspaceIds: ["w-1"],
          }),
        ).resolves.toEqual([]);
      } finally {
        rmSync(worktree, { recursive: true, force: true });
      }
    });

    it("counts a session on the branch, or archived and restorable from it", async () => {
      await expect(
        findBranchUsers({
          repoRoot: repo,
          branch: "feature/thing",
          sessions: [
            session("w-1", "feature/thing"),
            session("w-2", "feature/thing", true),
            session("w-3", "other"),
            { ...session("w-4", "feature/thing"), mainRepoRoot: "/elsewhere" },
          ],
        }),
      ).resolves.toEqual(["session w-1", "archived session w-2, which is restored from it"]);
    });
  });
});

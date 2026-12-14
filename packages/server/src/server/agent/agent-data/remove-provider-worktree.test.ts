import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { ProviderWorktreeRecord } from "../agent-storage.js";
import { inspectProviderWorktree, removeProviderWorktree } from "./index.js";

let root: string;
let repo: string;

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, encoding: "utf8" });
}

function addWorktree(name: string, ...options: string[]): ProviderWorktreeRecord {
  const dir = path.join(root, "wt", name);
  git(repo, "worktree", "add", "-q", ...options, dir);
  return {
    path: dir,
    branch: options.includes("--detach") ? null : name,
    repoRoot: repo,
    createdAt: "2026-11-17T00:00:00.000Z",
  };
}

function worktreePaths(): string[] {
  return git(repo, "worktree", "list", "--porcelain")
    .split("\n")
    .filter((line) => line.startsWith("worktree "))
    .map((line) => line.slice("worktree ".length));
}

beforeEach(() => {
  root = realpathSync(mkdtempSync(path.join(os.tmpdir(), "remove-provider-worktree-test-")));
  repo = path.join(root, "repo");
  mkdirSync(repo);
  git(repo, "init", "-q", "-b", "main");
  git(repo, "config", "user.email", "t@example.com");
  git(repo, "config", "user.name", "t");
  writeFileSync(path.join(repo, "a.txt"), "a");
  git(repo, "add", ".");
  git(repo, "commit", "-q", "-m", "init");
});

afterEach(() => {
  rmSync(root, { recursive: true, force: true });
});

describe("inspectProviderWorktree", () => {
  it("calls a worktree with nothing to lose clean", async () => {
    const worktree = addWorktree("clean", "-b", "clean");
    expect(await inspectProviderWorktree(worktree)).toEqual({
      kind: "clean",
      repoRoot: repo,
      branch: "clean",
    });
  });

  it("names everything removing it would lose", async () => {
    const worktree = addWorktree("risky", "--detach");
    git(worktree.path, "commit", "-q", "--allow-empty", "-m", "only here");
    writeFileSync(path.join(worktree.path, "work.txt"), "unsaved");
    git(repo, "worktree", "lock", worktree.path);

    expect(await inspectProviderWorktree(worktree)).toEqual({
      kind: "at_risk",
      repoRoot: repo,
      branch: null,
      reasons: ["uncommitted_changes", "locked", "unreachable_commits"],
    });
  });

  it("does not count a detached commit a branch holds", async () => {
    const worktree = addWorktree("detached-held", "--detach");
    expect((await inspectProviderWorktree(worktree)).kind).toBe("clean");
  });

  it("finds the repository of a registration that did not record it", async () => {
    const worktree = addWorktree("unrecorded", "-b", "unrecorded");
    expect(await inspectProviderWorktree({ ...worktree, repoRoot: null })).toEqual({
      kind: "clean",
      repoRoot: repo,
      branch: "unrecorded",
    });
  });

  it("calls a folder git cannot read at risk", async () => {
    const plain = path.join(root, "plain");
    mkdirSync(plain);
    expect(
      await inspectProviderWorktree({
        path: plain,
        branch: null,
        repoRoot: null,
        createdAt: "2026-11-17T00:00:00.000Z",
      }),
    ).toMatchObject({ kind: "at_risk", reasons: ["unknown_state"] });
  });

  it("reports a folder already gone as missing", async () => {
    const worktree = addWorktree("gone", "-b", "gone");
    rmSync(worktree.path, { recursive: true, force: true });
    expect(await inspectProviderWorktree(worktree)).toEqual({ kind: "missing" });
  });
});

describe("removeProviderWorktree", () => {
  it("removes a clean worktree and keeps its branch", async () => {
    const worktree = addWorktree("clean", "-b", "clean");

    await removeProviderWorktree(worktree, { force: false });

    expect(existsSync(worktree.path)).toBe(false);
    expect(worktreePaths()).not.toContain(worktree.path);
    expect(git(repo, "branch", "--list", "clean").trim()).toBe("clean");
  });

  it("refuses, keeping it, a worktree with work at risk unless forced", async () => {
    const worktree = addWorktree("dirty", "-b", "dirty");
    writeFileSync(path.join(worktree.path, "work.txt"), "unsaved");

    await expect(removeProviderWorktree(worktree, { force: false })).rejects.toThrow(
      `The worktree ${worktree.path} now holds work that would be lost (uncommitted_changes).`,
    );
    expect(existsSync(path.join(worktree.path, "work.txt"))).toBe(true);
  });

  it("removes a dirty, locked worktree when forced, keeping its branch", async () => {
    const worktree = addWorktree("forced", "-b", "forced");
    writeFileSync(path.join(worktree.path, "work.txt"), "unsaved");
    git(repo, "worktree", "lock", worktree.path);

    await removeProviderWorktree(worktree, { force: true });

    expect(existsSync(worktree.path)).toBe(false);
    expect(worktreePaths()).not.toContain(worktree.path);
    expect(git(repo, "branch", "--list", "forced").trim()).toBe("forced");
  });

  it("prunes git's entry for a worktree whose directory is already gone", async () => {
    const worktree = addWorktree("gone", "-b", "gone");
    rmSync(worktree.path, { recursive: true, force: true });

    await removeProviderWorktree(worktree, { force: false });

    expect(worktreePaths()).not.toContain(worktree.path);
  });

  it("has nothing to do for a directory gone with its repository", async () => {
    const worktree = addWorktree("orphan", "-b", "orphan");
    rmSync(worktree.path, { recursive: true, force: true });

    await expect(
      removeProviderWorktree({ ...worktree, repoRoot: path.join(root, "nope") }, { force: false }),
    ).resolves.toBeUndefined();
  });
});

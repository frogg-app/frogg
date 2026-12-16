import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  statSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { deleteFroggWorktree } from "../../utils/worktree.js";
import {
  WorktreeInventory,
  parseWorktreeList,
  referencedWorktreePaths,
} from "./worktree-inventory.js";

const DAY_MS = 24 * 60 * 60 * 1000;
let root: string;
let repo: string;

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, encoding: "utf8" });
}

function addWorktree(name: string, branch: string): string {
  const dir = path.join(repo, ".claude", "worktrees", name);
  git(repo, "worktree", "add", "-q", "-b", branch, dir);
  return dir;
}

function inventory(options: { now?: number; referenced?: string[] } = {}): WorktreeInventory {
  return new WorktreeInventory({
    worktreesBaseRoot: path.join(root, "frogg-worktrees"),
    listRepoRoots: async () => [repo],
    listReferencedPaths: async () => options.referenced ?? [],
    now: () => options.now ?? Date.now(),
    logger: pino({ level: "silent" }),
  });
}

beforeEach(() => {
  root = realpathSync(mkdtempSync(path.join(os.tmpdir(), "worktree-inventory-test-")));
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

describe("WorktreeInventory", () => {
  it("marks merged, clean, unreferenced worktrees stale after the grace period", async () => {
    const dir = addWorktree("agent-merged", "merged");
    const [fresh] = await inventory().list();
    expect(fresh).toMatchObject({
      path: dir,
      owner: "external",
      merged: true,
      stale: false,
    });

    const [later] = await inventory({ now: Date.now() + 2 * DAY_MS }).list();
    expect(later?.stale).toBe(true);
  });

  it("keeps unmerged worktrees until retention elapses", async () => {
    const dir = addWorktree("agent-work", "work");
    writeFileSync(path.join(dir, "b.txt"), "b");
    git(dir, "add", ".");
    git(dir, "commit", "-q", "-m", "work");

    const [soon] = await inventory({ now: Date.now() + 2 * DAY_MS }).list();
    expect(soon).toMatchObject({ merged: false, stale: false });
    const [late] = await inventory({ now: Date.now() + 8 * DAY_MS }).list();
    expect(late?.stale).toBe(true);
  });

  it("never marks dirty, referenced or locked worktrees stale", async () => {
    const dirty = addWorktree("agent-dirty", "dirty");
    writeFileSync(path.join(dirty, "untracked.txt"), "x");
    const used = addWorktree("agent-used", "used");
    const locked = addWorktree("agent-locked", "locked");
    git(repo, "worktree", "lock", locked);

    const entries = await inventory({
      now: Date.now() + 30 * DAY_MS,
      referenced: [path.join(used, "sub")],
    }).list();
    expect(entries.map((entry) => entry.stale)).toEqual([false, false, false]);
    expect(entries.find((entry) => entry.path === dirty)?.dirty).toBe(true);
    expect(entries.find((entry) => entry.path === used)?.referenced).toBe(true);
  });

  it("reaps an idle worktree whose reflog was just rewritten by git gc", async () => {
    // Regression: activity read logs/HEAD, which `git gc` rewrites for every
    // worktree at once, so on a real clock nothing ever looked idle.
    const dir = addWorktree("agent-old", "old");
    const old = new Date(Date.now() - 30 * DAY_MS);
    writeFileSync(path.join(dir, "b.txt"), "b");
    git(dir, "add", ".");
    execFileSync("git", ["commit", "-q", "-m", "old work"], {
      cwd: dir,
      env: {
        ...process.env,
        GIT_AUTHOR_DATE: old.toISOString(),
        GIT_COMMITTER_DATE: old.toISOString(),
      },
    });
    git(repo, "merge", "-q", "--ff-only", "old");
    const gitDir = git(dir, "rev-parse", "--absolute-git-dir").trim();
    for (const target of [dir, path.join(gitDir, "HEAD"), path.join(gitDir, "index")]) {
      utimesSync(target, old, old);
    }
    // What `git gc` / `git reflog expire --all` leaves behind.
    const now = new Date();
    utimesSync(path.join(gitDir, "logs", "HEAD"), now, now);

    const [entry] = await inventory().list();
    expect(entry).toMatchObject({
      path: dir,
      merged: true,
      dirty: false,
      stale: true,
    });
    expect(entry!.lastActivityAt).toBeLessThan(Date.now() - 29 * DAY_MS);
    // The dirty check must not refresh the index and reset the idle clock.
    expect(statSync(path.join(gitDir, "index")).mtimeMs).toBeLessThan(Date.now() - 29 * DAY_MS);

    const result = await inventory().removeStale();
    expect(result.removed).toEqual([dir]);
  });

  it("counts a squash-merged branch as merged", async () => {
    const dir = addWorktree("agent-squash", "squash");
    writeFileSync(path.join(dir, "b.txt"), "b");
    git(dir, "add", ".");
    git(dir, "commit", "-q", "-m", "one");
    writeFileSync(path.join(dir, "c.txt"), "c");
    git(dir, "add", ".");
    git(dir, "commit", "-q", "-m", "two");
    git(repo, "merge", "-q", "--squash", "squash");
    git(repo, "commit", "-q", "-m", "squashed");

    const [entry] = await inventory({
      now: Date.now() + 2 * 24 * 60 * 60 * 1000,
    }).list();
    expect(entry).toMatchObject({ path: dir, merged: true, stale: true });
  });

  it("removes stale merged worktrees and deletes their upstream branches", async () => {
    const dir = addWorktree("agent-done", "done");
    const result = await inventory({
      now: Date.now() + 2 * DAY_MS,
    }).removeStale();
    expect(result.removed).toEqual([dir]);
    expect(existsSync(dir)).toBe(false);
    expect(git(repo, "branch", "--list", "done").trim()).toBe("");
  });

  it("deletes the branch of a reaped worktree whose patch was cherry-picked", async () => {
    const dir = addWorktree("agent-picked", "picked");
    writeFileSync(path.join(dir, "p.txt"), "p");
    git(dir, "add", ".");
    git(dir, "commit", "-q", "-m", "picked");
    writeFileSync(path.join(repo, "other.txt"), "o");
    git(repo, "add", "other.txt");
    git(repo, "commit", "-q", "-m", "other");
    git(repo, "cherry-pick", "picked");
    const result = await inventory({ now: Date.now() + 2 * DAY_MS }).removeStale();
    expect(result.removed).toEqual([dir]);
    expect(git(repo, "branch", "--list", "picked").trim()).toBe("");
  });

  it("keeps the branch of a reaped unmerged worktree", async () => {
    const dir = addWorktree("agent-wip", "wip");
    writeFileSync(path.join(dir, "w.txt"), "w");
    git(dir, "add", ".");
    git(dir, "commit", "-q", "-m", "wip");
    const result = await inventory({ now: Date.now() + 30 * DAY_MS }).removeStale();
    expect(result.removed).toEqual([dir]);
    expect(git(repo, "branch", "--list", "wip").trim()).toContain("wip");
  });

  it("discovers repositories from worktrees under account dirs", async () => {
    const accountDir = path.join(root, "codex");
    const dir = path.join(accountDir, "worktrees", "abc", "repo");
    git(repo, "worktree", "add", "-q", "-b", "codex", dir);
    const entries = await new WorktreeInventory({
      worktreesBaseRoot: path.join(root, "frogg-worktrees"),
      listRepoRoots: async () => [],
      listAccountDirs: () => [accountDir],
      listReferencedPaths: async () => [],
      logger: pino({ level: "silent" }),
    }).list();
    expect(entries.map((entry) => entry.path)).toEqual([dir]);
  });
});

describe("parseWorktreeList", () => {
  it("parses porcelain output", () => {
    const parsed = parseWorktreeList(
      "worktree /r\nHEAD aaa\nbranch refs/heads/main\n\nworktree /r/w\nHEAD bbb\ndetached\nlocked reason\nprunable gitdir file points to non-existent location\n",
    );
    expect(parsed).toEqual([
      {
        path: path.resolve("/r"),
        head: "aaa",
        branch: "main",
        locked: false,
        prunable: false,
      },
      {
        path: path.resolve("/r/w"),
        head: "bbb",
        branch: null,
        locked: true,
        prunable: true,
      },
    ]);
  });
});

describe("stale sweep blockers (#147)", () => {
  const later = () => Date.now() + 2 * DAY_MS;

  function flatFroggWorktree(slug: string, branch: string): string {
    const dir = path.join(root, "frogg-worktrees", slug);
    git(repo, "worktree", "add", "-q", "-b", branch, dir);
    return dir;
  }

  it("does not let a workspace record with no live agents pin its worktree", async () => {
    const dir = addWorktree("ghost", "ghost");
    const ghost = referencedWorktreePaths({ projectRoots: [repo], agentCwds: [] });
    const [ghostEntry] = await inventory({ now: later(), referenced: ghost }).list();
    expect(ghostEntry?.referenced).toBe(false);
    expect(ghostEntry?.stale).toBe(true);

    const live = referencedWorktreePaths({
      projectRoots: [repo],
      agentCwds: [path.join(dir, "packages")],
    });
    const [liveEntry] = await inventory({ now: later(), referenced: live }).list();
    expect(liveEntry?.referenced).toBe(true);
    expect(liveEntry?.stale).toBe(false);
  });

  it("treats every worktree as in use when references can't be read", async () => {
    addWorktree("unknown", "unknown");
    const inv = new WorktreeInventory({
      worktreesBaseRoot: path.join(root, "frogg-worktrees"),
      listRepoRoots: async () => [repo],
      listReferencedPaths: async () => {
        throw new Error("registry unavailable");
      },
      now: later,
      logger: pino({ level: "silent" }),
    });
    expect((await inv.list()).map((e) => e.stale)).toEqual([false]);
    expect((await inv.removeStale()).removed).toEqual([]);
  });

  it("ignores untracked build output but not untracked source in the dirty check", async () => {
    // Mirror the monorepo: packages/protocol is tracked, its dist/ is not ignored.
    mkdirSync(path.join(repo, "packages", "protocol"), { recursive: true });
    writeFileSync(path.join(repo, "packages", "protocol", "package.json"), "{}");
    git(repo, "add", ".");
    git(repo, "commit", "-q", "-m", "protocol");
    const built = flatFroggWorktree("built", "built");
    mkdirSync(path.join(built, "packages", "protocol", "dist"), { recursive: true });
    writeFileSync(path.join(built, "packages", "protocol", "dist", "index.js"), "x");
    const wip = flatFroggWorktree("wip", "wip");
    writeFileSync(path.join(wip, "notes.ts"), "unsaved work");

    const byPath = new Map((await inventory({ now: later() }).list()).map((e) => [e.path, e]));
    expect(byPath.get(built)).toMatchObject({ dirty: false, stale: true });
    expect(byPath.get(wip)).toMatchObject({ dirty: true, stale: false });

    const result = await inventory({ now: later() }).removeStale();
    expect(result.removed).toEqual([built]);
    expect(existsSync(path.join(wip, "notes.ts"))).toBe(true);
  });

  it("reaps a registered worktree in the flat worktrees/<slug> layout", async () => {
    const dir = flatFroggWorktree("flat-slug", "flat");
    const result = await inventory({ now: later() }).removeStale();
    expect(result.removed).toEqual([dir]);
    expect(existsSync(dir)).toBe(false);
    // Merged into main, so the reaped worktree's branch goes too.
    expect(git(repo, "branch", "--list", "flat").trim()).toBe("");
  });

  it("refuses to delete a flat-layout directory git does not list as a worktree", async () => {
    const stray = path.join(root, "frogg-worktrees", "stray");
    mkdirSync(stray, { recursive: true });
    writeFileSync(path.join(stray, "keep.txt"), "x");
    await expect(
      deleteFroggWorktree({
        cwd: repo,
        worktreePath: stray,
        worktreesBaseRoot: path.join(root, "frogg-worktrees"),
      }),
    ).rejects.toThrow(/did not create/);
    expect(existsSync(path.join(stray, "keep.txt"))).toBe(true);
  });

  it("re-checks references immediately before removing", async () => {
    const dir = flatFroggWorktree("racy", "racy");
    let calls = 0;
    const inv = new WorktreeInventory({
      worktreesBaseRoot: path.join(root, "frogg-worktrees"),
      listRepoRoots: async () => [repo],
      // Unreferenced at scan time; an agent starts in it before removal.
      listReferencedPaths: async () => (calls++ === 0 ? [] : [dir]),
      now: later,
      logger: pino({ level: "silent" }),
    });
    expect((await inv.removeStale()).removed).toEqual([]);
    expect(existsSync(dir)).toBe(true);
  });
});

import { execFileSync } from "child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync, existsSync } from "fs";
import { tmpdir } from "os";
import { join } from "path";
import { afterEach, describe, expect, it } from "vitest";
import {
  applyArchiveSnapshot,
  archiveSnapshotRef,
  hasRealChanges,
  pruneBuildOutput,
  snapshotWorktree,
} from "./worktree-archive-disk.js";

const git = (cwd: string, ...args: string[]) =>
  execFileSync("git", args, { cwd, encoding: "utf8" }).trim();

const dirs: string[] = [];
function repo(): string {
  const dir = mkdtempSync(join(tmpdir(), "frogg-archive-"));
  dirs.push(dir);
  git(dir, "init", "-q", "-b", "main");
  git(dir, "config", "user.email", "t@t");
  git(dir, "config", "user.name", "t");
  writeFileSync(join(dir, ".gitignore"), "node_modules\ndist\n");
  writeFileSync(join(dir, "a.txt"), "one\n");
  mkdirSync(join(dir, "build"));
  writeFileSync(join(dir, "build", "tracked.txt"), "source\n");
  git(dir, "add", ".");
  git(dir, "commit", "-qm", "init");
  return dir;
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("hasRealChanges", () => {
  it("ignores untracked build output but not tracked edits", () => {
    expect(hasRealChanges("?? packages/x/dist/\n?? target/\n")).toBe(false);
    expect(hasRealChanges("?? notes.md\n")).toBe(true);
    expect(hasRealChanges(" M dist/index.js\n")).toBe(true);
    expect(hasRealChanges("")).toBe(false);
  });
});

describe("pruneBuildOutput", () => {
  it("removes ignored build dirs and keeps tracked ones", async () => {
    const dir = repo();
    mkdirSync(join(dir, "node_modules", "x"), { recursive: true });
    mkdirSync(join(dir, "pkg", "dist"), { recursive: true });
    const result = await pruneBuildOutput(dir);
    expect(result.removed.sort()).toEqual([join(dir, "node_modules"), join(dir, "pkg", "dist")]);
    expect(existsSync(join(dir, "build", "tracked.txt"))).toBe(true);
  });
});

describe("snapshotWorktree", () => {
  it("returns null for a clean tree", async () => {
    expect(await snapshotWorktree(repo(), "ws1")).toBeNull();
  });

  it("captures edits and untracked files, and restores them", async () => {
    const dir = repo();
    writeFileSync(join(dir, "a.txt"), "two\n");
    writeFileSync(join(dir, "new.txt"), "fresh\n");
    const head = git(dir, "rev-parse", "HEAD");
    const commit = await snapshotWorktree(dir, "ws/1");
    expect(commit).toBeTruthy();
    expect(git(dir, "rev-parse", archiveSnapshotRef("ws/1"))).toBe(commit);
    // Working tree, index and HEAD are untouched.
    expect(git(dir, "rev-parse", "HEAD")).toBe(head);
    expect(git(dir, "status", "--porcelain")).toContain("new.txt");

    git(dir, "checkout", "-q", "--", "a.txt");
    rmSync(join(dir, "new.txt"));
    expect(await applyArchiveSnapshot(dir, "ws/1")).toBe(true);
    expect(readFileSync(join(dir, "a.txt"), "utf8")).toBe("two\n");
    expect(readFileSync(join(dir, "new.txt"), "utf8")).toBe("fresh\n");
  });
});

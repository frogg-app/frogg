import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import pino from "pino";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  StorageScanner,
  findMergedInto,
  lowSpaceThreshold,
  parseDockerSize,
  type ScanProgress,
} from "./storage-scan.js";
import { WorktreeInventory } from "./worktree-inventory.js";

const GIB = 1024 ** 3;
let root: string;
let repo: string;

function git(cwd: string, ...args: string[]): string {
  return execFileSync("git", args, { cwd, encoding: "utf8" });
}

function commitFile(cwd: string, name: string): void {
  writeFileSync(path.join(cwd, name), name);
  git(cwd, "add", ".");
  git(cwd, "commit", "-q", "-m", name);
}

function addWorktree(name: string, branch: string): string {
  const dir = path.join(repo, ".claude", "worktrees", name);
  git(repo, "worktree", "add", "-q", "-b", branch, dir);
  return dir;
}

function scanner(
  referenced: string[] = [],
  now: () => number = () => Date.now() + 60 * 60 * 1000,
): StorageScanner {
  const logger = pino({ level: "silent" });
  const worktreesBaseRoot = path.join(root, "frogg-worktrees");
  return new StorageScanner({
    froggHome: path.join(root, "home"),
    worktreesBaseRoot,
    inventory: new WorktreeInventory({
      worktreesBaseRoot,
      listRepoRoots: async () => [repo],
      listReferencedPaths: async () => referenced,
      logger,
    }),
    listProjects: async () => [
      {
        projectId: "p1",
        rootPath: repo,
        displayName: "repo",
        archivedAt: null,
      },
    ],
    listWorkspaces: async () => [],
    listAgents: async () => [],
    listLiveAgentIds: () => [],
    listReferencedPaths: async () => referenced,
    readDocker: async () => null,
    pruneDockerBuildCache: async () => 0,
    // Past the window in which a freshly touched external worktree counts as in use.
    now,
    logger,
  });
}

beforeEach(() => {
  root = realpathSync(mkdtempSync(path.join(os.tmpdir(), "storage-scan-test-")));
  repo = path.join(root, "repo");
  mkdirSync(repo);
  mkdirSync(path.join(root, "home"));
  git(repo, "init", "-q", "-b", "main");
  git(repo, "config", "user.email", "t@example.com");
  git(repo, "config", "user.name", "t");
  commitFile(repo, "a.txt");
});

afterEach(() => {
  rmSync(root, { recursive: true, force: true });
});

describe("storage helpers", () => {
  it("low-space threshold is the larger of 5 GiB and 10%", () => {
    expect(lowSpaceThreshold(10 * GIB)).toBe(5 * GIB);
    expect(lowSpaceThreshold(100 * GIB)).toBe(10 * GIB);
  });

  it("parses docker's decimal sizes", () => {
    expect(parseDockerSize("0B")).toBe(0);
    expect(parseDockerSize("1.5GB")).toBe(1_500_000_000);
    expect(parseDockerSize("512kB")).toBe(512_000);
  });

  it("finds squash merges and rejects unmerged work", async () => {
    git(repo, "checkout", "-q", "-b", "feat");
    commitFile(repo, "b.txt");
    commitFile(repo, "c.txt");
    const head = git(repo, "rev-parse", "HEAD").trim();
    git(repo, "checkout", "-q", "main");
    expect(await findMergedInto(repo, head, ["main"])).toBeNull();
    git(repo, "merge", "-q", "--squash", "feat");
    git(repo, "commit", "-q", "-m", "squash");
    expect(await findMergedInto(repo, head, ["main"])).toBe("main");
  });
});

describe("StorageScanner", () => {
  it("reports status for the frogg home volume", async () => {
    const status = await scanner().status();
    expect(status.disk?.totalBytes).toBeGreaterThan(0);
    expect(status.lowSpaceThresholdBytes).toBe(lowSpaceThreshold(status.disk!.totalBytes));
  });

  it("scans worktrees with progress before the report", async () => {
    const merged = addWorktree("agent-merged", "merged");
    const dirty = addWorktree("agent-dirty", "dirty");
    writeFileSync(path.join(dirty, "x.txt"), "x");
    const progress: ScanProgress[] = [];
    const report = await scanner().scan({
      onProgress: (p) => progress.push(p),
    });

    expect(progress[0]?.phase).toBe("discovering");
    expect(progress.some((p) => p.node?.id === `worktree:${merged}`)).toBe(true);
    const byPath = new Map(report.worktrees.map((w) => [w.path, w]));
    expect(byPath.get(merged)).toMatchObject({
      agentKind: "claude_agent",
      merged: true,
      uncommittedCount: 0,
      cleanable: true,
      cleanBlockedReason: null,
    });
    expect(byPath.get(dirty)).toMatchObject({
      cleanable: false,
      cleanBlockedReason: "uncommitted",
    });
  });

  it("streams every size before any git state, then git state per worktree", async () => {
    const merged = addWorktree("agent-merged", "merged");
    addWorktree("agent-other", "other");
    const progress: ScanProgress[] = [];
    await scanner().scan({ onProgress: (p) => progress.push(p) });

    const firstGit = progress.findIndex((p) => p.phase === "git");
    const lastNode = progress.findLastIndex((p) => p.node !== null);
    expect(firstGit).toBeGreaterThan(lastNode);
    const gitFrames = progress.filter((p) => p.phase === "git");
    expect(gitFrames).toHaveLength(2);
    expect(gitFrames.find((p) => p.worktree?.path === merged)?.worktree).toMatchObject({
      merged: true,
      cleanable: true,
    });
    // Git frames carry no internal fields.
    expect(gitFrames[0]?.worktree).not.toHaveProperty("head");
    const last = progress.at(-1)!;
    expect(last.phase).toBe("done");
    expect(last.completed).toBe(last.total);
  });

  it("reuses cached git state until HEAD, index or the tree's top level changes", async () => {
    mkdirSync(path.join(repo, "deep"));
    commitFile(repo, "deep/keep.txt");
    const tree = addWorktree("agent-cached", "cached");
    const s = scanner();
    const state = async (refresh = false) =>
      (await s.scan({ refresh })).worktrees.find((w) => w.path === tree)!;
    expect((await state()).uncommittedCount).toBe(0);

    // A deep edit touches no key: served from the cache until a refresh.
    writeFileSync(path.join(tree, "deep", "new.txt"), "x");
    expect((await state()).uncommittedCount).toBe(0);
    expect((await state(true)).uncommittedCount).toBe(1);

    // A top-level change invalidates without a refresh.
    writeFileSync(path.join(tree, "top.txt"), "x");
    expect((await state()).uncommittedCount).toBe(2);
  });

  it("re-measures a cached size when the directory's mtime changes", async () => {
    const tree = addWorktree("agent-sized", "sized");
    const s = scanner();
    const bytes = async () => (await s.scan()).worktrees.find((w) => w.path === tree)!.bytes;
    const before = await bytes();
    writeFileSync(path.join(tree, "big.bin"), Buffer.alloc(256 * 1024));
    expect(await bytes()).toBeGreaterThanOrEqual(before + 256 * 1024);
  });

  it("cleanup validation never trusts cached git state", async () => {
    mkdirSync(path.join(repo, "deep"));
    commitFile(repo, "deep/keep.txt");
    const tree = addWorktree("agent-stale", "stale");
    const s = scanner();
    await s.scan();
    writeFileSync(path.join(tree, "deep", "new.txt"), "x");
    const [item] = await s.previewCleanup([{ kind: "worktree", path: tree }]);
    expect(item).toMatchObject({ safe: false, reason: "uncommitted" });
  });

  it("previews without deleting, then removes only safe targets", async () => {
    const merged = addWorktree("agent-merged", "merged");
    const dirty = addWorktree("agent-dirty", "dirty");
    writeFileSync(path.join(dirty, "x.txt"), "x");
    const targets = [
      { kind: "worktree" as const, path: merged },
      { kind: "worktree" as const, path: dirty },
    ];
    const s = scanner();
    const preview = await s.previewCleanup(targets);
    expect(preview.find((i) => i.path === merged)).toMatchObject({
      safe: true,
      reason: null,
    });
    expect(preview.find((i) => i.path === dirty)).toMatchObject({
      safe: false,
      reason: "uncommitted",
    });
    expect(existsSync(merged)).toBe(true);

    const progress: unknown[] = [];
    const result = await s.runCleanup(targets, {
      onProgress: (p) => progress.push(p),
    });
    expect(result.removed.map((r) => r.path)).toEqual([merged]);
    expect(progress).toEqual([
      expect.objectContaining({ completed: 0, total: 2, current: targets[0] }),
      expect.objectContaining({
        completed: 1,
        total: 2,
        removedCount: 1,
        current: targets[1],
      }),
      {
        completed: 2,
        total: 2,
        bytesFreed: result.bytesFreed,
        removedCount: 1,
        skippedCount: 1,
        current: null,
      },
    ]);
    expect(result.skipped).toEqual([{ kind: "worktree", path: dirty, reason: "uncommitted" }]);
    expect(existsSync(merged)).toBe(false);
    expect(existsSync(dirty)).toBe(true);
    // Branch kept.
    expect(git(repo, "branch", "--list", "merged").trim()).toContain("merged");
  });

  it("treats a just-touched external worktree as in use", async () => {
    const fresh = addWorktree("agent-fresh", "fresh");
    const s = scanner([], () => Date.now());
    const [item] = await s.previewCleanup([{ kind: "worktree", path: fresh }]);
    expect(item).toMatchObject({ safe: false, reason: "in_use" });
  });

  it("refuses a worktree a live agent is using", async () => {
    const merged = addWorktree("agent-merged", "merged");
    const result = await scanner([merged]).runCleanup([{ kind: "worktree", path: merged }]);
    expect(result.removed).toEqual([]);
    expect(result.skipped[0]?.reason).toBe("in_use");
    expect(existsSync(merged)).toBe(true);
  });

  it("removes a node_modules cache next to package.json, not an arbitrary dir", async () => {
    writeFileSync(path.join(repo, "package.json"), "{}");
    mkdirSync(path.join(repo, "node_modules", "x"), { recursive: true });
    mkdirSync(path.join(repo, "src"));
    const s = scanner();
    const preview = await s.previewCleanup([
      { kind: "build_cache", path: path.join(repo, "node_modules") },
      { kind: "build_cache", path: path.join(repo, "src") },
    ]);
    expect(preview.map((i) => i.safe)).toEqual([true, false]);
    expect(preview[1]?.reason).toBe("not_a_cache");
  });
});

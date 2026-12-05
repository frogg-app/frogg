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

    const result = await s.runCleanup(targets);
    expect(result.removed.map((r) => r.path)).toEqual([merged]);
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

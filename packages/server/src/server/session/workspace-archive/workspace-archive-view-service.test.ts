import { execFileSync } from "child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join } from "path";
import { afterEach, describe, expect, it } from "vitest";
import type { PersistedWorkspaceRecord } from "../../workspace-registry.js";
import { getFroggWorktreesRoot } from "../../../utils/worktree.js";
import { createWorkspaceArchiveViewService } from "./workspace-archive-view-service.js";

const git = (cwd: string, ...args: string[]) =>
  execFileSync("git", args, { cwd, encoding: "utf8" }).trim();

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

async function setup(options: { archivedDaysAgo?: number; pinned?: boolean } = {}) {
  const home = mkdtempSync(join(tmpdir(), "frogg-av-"));
  dirs.push(home);
  const repo = join(home, "repo");
  mkdirSync(repo);
  git(repo, "init", "-q", "-b", "main");
  git(repo, "config", "user.email", "t@t");
  git(repo, "config", "user.name", "t");
  writeFileSync(join(repo, ".gitignore"), "node_modules\n");
  writeFileSync(join(repo, "a.txt"), "one\n");
  git(repo, "add", ".");
  git(repo, "commit", "-qm", "init");
  const worktreesRoot = join(home, "worktrees");
  const projectRoot = await getFroggWorktreesRoot(repo, home, worktreesRoot);
  const worktree = join(projectRoot, "wt1");
  mkdirSync(projectRoot, { recursive: true });
  git(repo, "worktree", "add", "-q", "-b", "feat/x", worktree);
  mkdirSync(join(worktree, "node_modules", "dep"), { recursive: true });
  writeFileSync(join(worktree, "node_modules", "dep", "index.js"), "x".repeat(10_000));
  const now = Date.now();
  const archivedAt = new Date(now - (options.archivedDaysAgo ?? 1) * 86_400_000).toISOString();
  const records: PersistedWorkspaceRecord[] = [
    {
      workspaceId: "ws1",
      projectId: "p1",
      cwd: worktree,
      kind: "worktree",
      displayName: "feat/x",
      title: "Fix the thing",
      branch: "feat/x",
      worktreeRoot: worktree,
      baseBranch: "main",
      isFroggOwnedWorktree: true,
      mainRepoRoot: repo,
      createdAt: archivedAt,
      updatedAt: archivedAt,
      archivedAt,
      autoArchivedChangeRequestUrl: null,
      pinnedAt: options.pinned ? archivedAt : null,
    },
  ];
  const service = createWorkspaceArchiveViewService({
    froggHome: home,
    worktreesRoot,
    listWorkspaces: async () => records,
    removeWorkspaceRecord: async (id) => {
      records.splice(
        records.findIndex((r) => r.workspaceId === id),
        1,
      );
    },
  });
  return { service, worktree, repo, records };
}

describe("workspace archive view service", () => {
  it("lists, clears build files, shelves with a snapshot and deletes", async () => {
    const { service, worktree, repo, records } = await setup();
    let [entry] = await service.list();
    expect(entry).toMatchObject({ workspaceId: "ws1", state: "full", title: "Fix the thing" });
    expect(entry!.buildBytes).toBeGreaterThan(0);

    expect(await service.apply({ workspaceIds: ["ws1"], action: "prune" })).toEqual([
      { workspaceId: "ws1", ok: true, error: null },
    ]);
    expect(existsSync(join(worktree, "node_modules"))).toBe(false);
    [entry] = await service.list({ refresh: true });
    expect(entry!.state).toBe("pruned");

    writeFileSync(join(worktree, "wip.txt"), "unsaved\n");
    expect(await service.apply({ workspaceIds: ["ws1"], action: "shelve" })).toEqual([
      { workspaceId: "ws1", ok: true, error: null },
    ]);
    expect(existsSync(worktree)).toBe(false);
    expect(git(repo, "show", "refs/frogg/archive/ws1:wip.txt")).toBe("unsaved");
    [entry] = await service.list();
    expect(entry).toMatchObject({ state: "shelved", hasSnapshot: true, eligible: false });

    // Guarded by the snapshot: refused until ticked.
    let [result] = await service.apply({ workspaceIds: ["ws1"], action: "delete" });
    expect(result!.ok).toBe(false);
    [result] = await service.apply({
      workspaceIds: ["ws1"],
      action: "delete",
      confirmGuarded: ["ws1"],
    });
    expect(result!.ok).toBe(true);
    expect(records).toHaveLength(0);
    expect(git(repo, "for-each-ref", "refs/frogg/archive")).toBe("");
  });

  it("auto-shelves only after the idle threshold and never pinned sessions", async () => {
    const recent = await setup({ archivedDaysAgo: 2 });
    expect(await recent.service.autoShelve()).toEqual([]);
    const pinned = await setup({ archivedDaysAgo: 10, pinned: true });
    expect(await pinned.service.autoShelve()).toEqual([]);
    const old = await setup({ archivedDaysAgo: 10 });
    expect(await old.service.autoShelve()).toEqual(["ws1"]);
    expect(existsSync(old.worktree)).toBe(false);
  });
});

describe("ghost migration", () => {
  it("archives active worktrees whose every agent is archived, and nothing else", async () => {
    const { worktree, records } = await setup();
    records[0]!.archivedAt = null;
    const archived: string[] = [];
    const make = (agents: Array<{ cwd: string; archivedAt: string | null }>) =>
      createWorkspaceArchiveViewService({
        listWorkspaces: async () => records,
        removeWorkspaceRecord: async () => undefined,
        archiveWorkspaceRecord: async (id) => {
          archived.push(id);
        },
        listAgentRecords: async () => agents,
      });
    // A live agent keeps it active; no agents at all keeps it too.
    expect(await make([{ cwd: worktree, archivedAt: null }]).migrateGhosts()).toEqual([]);
    expect(await make([]).migrateGhosts()).toEqual([]);
    const ghost = make([
      { cwd: worktree, archivedAt: "2026-11-01T00:00:00.000Z" },
      { cwd: join(worktree, "sub"), archivedAt: "2026-11-02T00:00:00.000Z" },
    ]);
    expect(await ghost.migrateGhosts()).toEqual(["ws1"]);
    expect(archived).toEqual(["ws1"]);
    expect(existsSync(join(worktree, "node_modules"))).toBe(false);
    expect(existsSync(join(worktree, "a.txt"))).toBe(true);
  });
});

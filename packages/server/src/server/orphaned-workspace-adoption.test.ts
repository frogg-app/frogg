import { describe, expect, it, vi } from "vitest";

import { adoptOrphanedWorkspaces } from "./orphaned-workspace-adoption.js";
import type { PersistedProjectRecord, PersistedWorkspaceRecord } from "./workspace-registry.js";

function project(overrides: Partial<PersistedProjectRecord>): PersistedProjectRecord {
  return {
    projectId: "p-new",
    rootPath: "/home/user/repo",
    kind: "git",
    displayName: "repo",
    projectKey: null,
    customName: null,
    customIconRevision: null,
    createdAt: "2026-11-20T00:00:00.000Z",
    updatedAt: "2026-11-20T00:00:00.000Z",
    archivedAt: null,
    ...overrides,
  } as PersistedProjectRecord;
}

function workspace(overrides: Partial<PersistedWorkspaceRecord>): PersistedWorkspaceRecord {
  return {
    workspaceId: "ws-1",
    projectId: "p-gone",
    cwd: "/home/user/repo",
    kind: "local_checkout",
    displayName: "repo",
    title: null,
    branch: null,
    worktreeRoot: null,
    baseBranch: null,
    isFroggOwnedWorktree: false,
    mainRepoRoot: null,
    createdAt: "2026-11-01T00:00:00.000Z",
    updatedAt: "2026-11-01T00:00:00.000Z",
    archivedAt: "2026-11-10T00:00:00.000Z",
    autoArchivedChangeRequestUrl: null,
    pinnedAt: null,
    ...overrides,
  } as PersistedWorkspaceRecord;
}

function setup(projects: PersistedProjectRecord[], workspaces: PersistedWorkspaceRecord[]) {
  const updates: Array<{ workspaceId: string; projectId: string }> = [];
  return {
    updates,
    deps: {
      projectRegistry: { list: vi.fn(async () => projects) },
      workspaceRegistry: {
        list: vi.fn(async () => workspaces),
        update: vi.fn(
          async (
            workspaceId: string,
            updater: (record: PersistedWorkspaceRecord) => PersistedWorkspaceRecord,
          ) => {
            const record = workspaces.find((candidate) => candidate.workspaceId === workspaceId)!;
            const next = updater(record);
            updates.push({ workspaceId, projectId: next.projectId });
            return next;
          },
        ),
      },
    },
  };
}

describe("adoptOrphanedWorkspaces", () => {
  it("adopts an archived workspace whose project is gone into the project at its place", async () => {
    const { deps, updates } = setup([project({})], [workspace({})]);
    const adopted = await adoptOrphanedWorkspaces(deps);
    expect(adopted).toEqual(["ws-1"]);
    expect(updates).toEqual([{ workspaceId: "ws-1", projectId: "p-new" }]);
  });

  it("matches a worktree session by the repository it was cut from, not its folder", async () => {
    const { deps, updates } = setup(
      [project({})],
      [
        workspace({
          kind: "worktree",
          cwd: "/home/user/.frogg/worktrees/repo/feature",
          worktreeRoot: "/home/user/.frogg/worktrees/repo/feature",
          mainRepoRoot: "/home/user/repo",
          isFroggOwnedWorktree: true,
        }),
      ],
    );
    expect(await adoptOrphanedWorkspaces(deps)).toEqual(["ws-1"]);
    expect(updates[0]?.projectId).toBe("p-new");
  });

  it("adopts a workspace in a subdirectory of the project root", async () => {
    const { deps } = setup([project({})], [workspace({ cwd: "/home/user/repo/packages/app" })]);
    expect(await adoptOrphanedWorkspaces(deps)).toEqual(["ws-1"]);
  });

  it("prefers the deepest project root when several contain the workspace", async () => {
    const { deps, updates } = setup(
      [
        project({ projectId: "p-outer", rootPath: "/home/user" }),
        project({ projectId: "p-inner", rootPath: "/home/user/repo" }),
      ],
      [workspace({})],
    );
    await adoptOrphanedWorkspaces(deps);
    expect(updates[0]?.projectId).toBe("p-inner");
  });

  it("leaves workspaces whose project still exists alone, archived projects included", async () => {
    const { deps } = setup(
      [
        project({}),
        project({
          projectId: "p-gone",
          rootPath: "/home/user/repo",
          archivedAt: "2026-11-01T00:00:00.000Z",
        }),
      ],
      [workspace({})],
    );
    expect(await adoptOrphanedWorkspaces(deps)).toEqual([]);
  });

  it("leaves orphans outside every project root alone", async () => {
    const { deps } = setup([project({})], [workspace({ cwd: "/somewhere/else" })]);
    expect(await adoptOrphanedWorkspaces(deps)).toEqual([]);
  });

  it("never adopts into an archived project", async () => {
    const { deps } = setup([project({ archivedAt: "2026-11-01T00:00:00.000Z" })], [workspace({})]);
    expect(await adoptOrphanedWorkspaces(deps)).toEqual([]);
  });

  it("scopes to one project when asked, as the add-project hook does", async () => {
    const { deps } = setup(
      [project({ projectId: "p-other", rootPath: "/home/user/other" }), project({})],
      [workspace({}), workspace({ workspaceId: "ws-2", cwd: "/home/user/other" })],
    );
    expect(await adoptOrphanedWorkspaces({ ...deps, projectId: "p-new" })).toEqual(["ws-1"]);
  });

  it("adopts active orphans too, not only archived ones", async () => {
    const { deps } = setup([project({})], [workspace({ archivedAt: null })]);
    expect(await adoptOrphanedWorkspaces(deps)).toEqual(["ws-1"]);
  });

  it("keeps adopting after one orphan's record cannot be written", async () => {
    const { deps } = setup(
      [project({})],
      [workspace({ workspaceId: "ws-1" }), workspace({ workspaceId: "ws-2" })],
    );
    deps.workspaceRegistry.update.mockImplementationOnce(async () => {
      throw new Error("EACCES");
    });
    expect(await adoptOrphanedWorkspaces(deps)).toEqual(["ws-2"]);
  });
});

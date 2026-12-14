import { describe, expect, it, vi } from "vitest";

import {
  ProjectDeleteService,
  type ProjectDeleteDependencies,
  type ProjectWorkspaceDeleteResult,
  type ProjectWorkspaceInspect,
} from "./project-delete-service.js";

const atRiskWorktree = {
  agentId: "agent-1",
  agentTitle: "Maker",
  path: "/repo/.worktrees/made",
  branch: "made/branch",
  reasons: ["uncommitted_changes"],
};

function setup(
  options: {
    workspaceIds?: string[];
    inspects?: Record<string, Partial<ProjectWorkspaceInspect>>;
    folderLosses?: Record<string, { path: string; reasons: string[] } | null>;
    deletes?: Record<string, Partial<ProjectWorkspaceDeleteResult>>;
    deleteThrows?: Record<string, Error>;
    importedCount?: number | null;
    importedGaps?: string[];
    iconFailure?: Error;
    recordFailure?: Error;
    missingProject?: boolean;
  } = {},
) {
  const calls: string[] = [];
  const workspaceIds = options.workspaceIds ?? ["ws-1", "ws-2"];
  const deps: ProjectDeleteDependencies = {
    getProject: vi.fn(async () => (options.missingProject ? null : { projectId: "p-1" })),
    listProjectWorkspaceIds: vi.fn(async () => workspaceIds),
    inspectWorkspace: vi.fn(async (workspaceId) => ({
      conversationCount: 2,
      uploadCount: 1,
      undeletableAgents: [],
      error: null,
      ...options.inspects?.[workspaceId],
    })),
    inspectFolderLoss: vi.fn(async (workspaceId) => options.folderLosses?.[workspaceId] ?? null),
    deleteWorkspace: vi.fn(async (workspaceId) => {
      calls.push(`delete:${workspaceId}`);
      if (options.deleteThrows?.[workspaceId]) throw options.deleteThrows[workspaceId];
      return {
        workspaceDeleted: true,
        error: null,
        ...options.deletes?.[workspaceId],
      };
    }),
    countImportedConversations: vi.fn(async () =>
      options.importedCount !== undefined ? options.importedCount : 3,
    ),
    removeImportedConversations: vi.fn(async () => {
      calls.push("imported");
      return options.importedGaps ?? [];
    }),
    removeProjectIcon: vi.fn(async () => {
      calls.push("icon");
      if (options.iconFailure) throw options.iconFailure;
    }),
    removeProjectRecord: vi.fn(async () => {
      calls.push("record");
      if (options.recordFailure) throw options.recordFailure;
    }),
  };
  return { service: new ProjectDeleteService(deps), deps, calls };
}

describe("ProjectDeleteService.inspect", () => {
  it("sums the sessions' counts and reports the imported conversations", async () => {
    const { service } = setup({
      inspects: {
        "ws-2": { conversationCount: 5, uploadCount: 2, worktreesAtRisk: [atRiskWorktree] },
      },
    });
    const payload = await service.inspect("p-1");
    expect(payload).toMatchObject({
      projectId: "p-1",
      sessionCount: 2,
      conversationCount: 7,
      uploadCount: 3,
      atRiskWorktreeCount: 1,
      importedConversationCount: 3,
      undeletableAgents: [],
      error: null,
    });
  });

  it("counts a session folder holding work like a worktree at risk", async () => {
    const { service } = setup({
      inspects: { "ws-2": { worktreesAtRisk: [atRiskWorktree] } },
      folderLosses: {
        "ws-1": { path: "/wt/own", reasons: ["uncommitted_changes"] },
        "ws-2": { path: "/wt/clean", reasons: [] },
      },
    });
    expect((await service.inspect("p-1")).atRiskWorktreeCount).toBe(2);
  });

  it("aggregates undeletable conversations across sessions", async () => {
    const blocked = { agentId: "a-9", title: null, provider: "acp" };
    const { service } = setup({ inspects: { "ws-1": { undeletableAgents: [blocked] } } });
    const payload = await service.inspect("p-1");
    expect(payload.undeletableAgents).toEqual([blocked]);
  });

  it("reports an uncountable imported-conversations folder as null", async () => {
    const { service } = setup({ importedCount: null });
    expect((await service.inspect("p-1")).importedConversationCount).toBeNull();
  });

  it("throws for a project that does not exist", async () => {
    const { service } = setup({ missingProject: true });
    await expect(service.inspect("p-404")).rejects.toThrow("Project not found: p-404");
  });
});

describe("ProjectDeleteService.delete", () => {
  it("deletes every session, then the imported conversations, icon and record", async () => {
    const { service, calls } = setup();
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload).toMatchObject({
      projectId: "p-1",
      deletedWorkspaceIds: ["ws-1", "ws-2"],
      failedWorkspaceId: null,
      projectDeleted: true,
      error: null,
    });
    expect(payload.gaps).toBeUndefined();
    expect(calls).toEqual(["delete:ws-1", "delete:ws-2", "imported", "icon", "record"]);
  });

  it("refuses before deleting anything when a provider has no delete", async () => {
    const { service, deps } = setup({
      inspects: {
        "ws-2": { undeletableAgents: [{ agentId: "a-9", title: null, provider: "acp" }] },
      },
    });
    await expect(service.delete("p-1", { forceWorktrees: false })).rejects.toThrow(
      "1 conversation(s) use a provider without a delete (acp); nothing was deleted.",
    );
    expect(deps.deleteWorkspace).not.toHaveBeenCalled();
    expect(deps.removeProjectRecord).not.toHaveBeenCalled();
  });

  it("refuses before deleting anything when worktrees hold work and force is off", async () => {
    const { service, deps } = setup({
      inspects: { "ws-1": { worktreesAtRisk: [atRiskWorktree] } },
    });
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload.projectDeleted).toBe(false);
    expect(payload.worktreesAtRisk).toEqual([atRiskWorktree]);
    expect(payload.error).toContain("/repo/.worktrees/made");
    expect(deps.deleteWorkspace).not.toHaveBeenCalled();
  });

  it("refuses when a session folder holds work and force is off", async () => {
    const { service, deps } = setup({
      folderLosses: { "ws-1": { path: "/wt/own", reasons: ["uncommitted_changes"] } },
    });
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload.projectDeleted).toBe(false);
    expect(payload.worktreesAtRisk).toBeUndefined();
    expect(payload.error).toBe(
      "Nothing was deleted: the session folder /wt/own holds work the delete would lose (uncommitted changes).",
    );
    expect(deps.deleteWorkspace).not.toHaveBeenCalled();
  });

  it("removes a session folder holding work when the user confirmed with force", async () => {
    const { service, deps } = setup({
      folderLosses: { "ws-1": { path: "/wt/own", reasons: ["uncommitted_changes"] } },
    });
    const payload = await service.delete("p-1", { forceWorktrees: true });
    expect(payload.projectDeleted).toBe(true);
    expect(deps.deleteWorkspace).toHaveBeenCalledWith("ws-1", { forceWorktrees: true });
  });

  it("deletes at-risk worktrees when the user confirmed with force", async () => {
    const { service, deps } = setup({
      inspects: { "ws-1": { worktreesAtRisk: [atRiskWorktree] } },
    });
    const payload = await service.delete("p-1", { forceWorktrees: true });
    expect(payload.projectDeleted).toBe(true);
    expect(deps.deleteWorkspace).toHaveBeenCalledWith("ws-1", { forceWorktrees: true });
  });

  it("stops at the first failed session, keeping the record and what is left", async () => {
    const { service, deps, calls } = setup({
      workspaceIds: ["ws-1", "ws-2", "ws-3"],
      deletes: { "ws-2": { workspaceDeleted: false, error: "provider refused" } },
    });
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload).toMatchObject({
      deletedWorkspaceIds: ["ws-1"],
      failedWorkspaceId: "ws-2",
      projectDeleted: false,
      error: "provider refused",
    });
    expect(calls).toEqual(["delete:ws-1", "delete:ws-2"]);
    expect(deps.removeProjectRecord).not.toHaveBeenCalled();
  });

  it("reports what is already gone when a session delete throws mid-loop", async () => {
    const { service, deps, calls } = setup({
      workspaceIds: ["ws-1", "ws-2", "ws-3"],
      deletes: { "ws-1": { gaps: ["memory kept"] } },
      deleteThrows: { "ws-2": new Error("disk gone") },
    });
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload).toMatchObject({
      deletedWorkspaceIds: ["ws-1"],
      failedWorkspaceId: "ws-2",
      projectDeleted: false,
      error: "disk gone",
    });
    expect(payload.gaps).toEqual(["memory kept"]);
    expect(calls).toEqual(["delete:ws-1", "delete:ws-2"]);
    expect(deps.removeProjectRecord).not.toHaveBeenCalled();
  });

  it("reports the deleted sessions when removing the project record throws", async () => {
    const { service } = setup({
      deletes: { "ws-1": { gaps: ["memory kept"] } },
      recordFailure: new Error("EACCES"),
    });
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload).toMatchObject({
      deletedWorkspaceIds: ["ws-1", "ws-2"],
      projectDeleted: false,
      error: "The project record was kept: EACCES.",
    });
    expect(payload.gaps).toEqual(["memory kept"]);
  });

  it("flags every refusal forceWorktrees remedies, folder-only ones included", async () => {
    const worktreeRefusal = await setup({
      inspects: { "ws-1": { worktreesAtRisk: [atRiskWorktree] } },
    }).service.delete("p-1", { forceWorktrees: false });
    expect(worktreeRefusal.refusedForWorktrees).toBe(true);
    const folderRefusal = await setup({
      folderLosses: { "ws-1": { path: "/wt/own", reasons: ["uncommitted_changes"] } },
    }).service.delete("p-1", { forceWorktrees: false });
    expect(folderRefusal.refusedForWorktrees).toBe(true);
    expect(folderRefusal.worktreesAtRisk).toBeUndefined();
    const failure = await setup({
      deletes: { "ws-1": { workspaceDeleted: false, error: "provider refused" } },
    }).service.delete("p-1", { forceWorktrees: false });
    expect(failure.refusedForWorktrees).toBeUndefined();
  });

  it("collects gaps from the sessions, the imported conversations and the icon", async () => {
    const { service } = setup({
      deletes: { "ws-1": { gaps: ["memory kept"] } },
      importedGaps: ["imported folder kept"],
      iconFailure: new Error("EACCES"),
    });
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload.projectDeleted).toBe(true);
    expect(payload.gaps).toEqual([
      "memory kept",
      "imported folder kept",
      "The project's icon was kept: EACCES.",
    ]);
  });

  it("deletes a project with no sessions", async () => {
    const { service, calls } = setup({ workspaceIds: [] });
    const payload = await service.delete("p-1", { forceWorktrees: false });
    expect(payload.projectDeleted).toBe(true);
    expect(calls).toEqual(["imported", "icon", "record"]);
  });
});

import { describe, expect, it, vi } from "vitest";

import type { PersistedWorkspaceRecord } from "../../workspace-registry.js";
import type { ChatMemorySearch } from "./chat-memory.js";
import {
  WorkspaceDeleteService,
  type WorkspaceDeleteAgent,
  type WorkspaceDeleteDependencies,
} from "./workspace-delete-service.js";

const worktree = {
  workspaceId: "ws-1",
  projectId: "p-1",
  cwd: "/repo/.worktrees/feature",
  kind: "worktree",
  displayName: "feature",
  title: null,
  branch: "feature/thing",
  worktreeRoot: "/repo/.worktrees/feature",
  baseBranch: "main",
  isFroggOwnedWorktree: true,
  mainRepoRoot: "/repo",
  createdAt: "2026-11-01T00:00:00.000Z",
  updatedAt: "2026-11-01T00:00:00.000Z",
  archivedAt: null,
  autoArchivedChangeRequestUrl: null,
  pinnedAt: null,
} as PersistedWorkspaceRecord;

function setup(
  options: {
    workspace?: PersistedWorkspaceRecord;
    agents?: WorkspaceDeleteAgent[];
    failAgent?: { id: string; deleted: boolean };
    removedDirectory?: boolean;
    branchFailure?: Error;
    cascades?: Record<string, string[]>;
    gaps?: Record<string, string[]>;
    chatDirectory?: string;
    folderExists?: boolean;
    leftoverFailures?: string[];
    chatMemory?: ChatMemorySearch;
    memoryFailures?: string[];
    worktreesAtRisk?: {
      agentId: string;
      agentTitle: string | null;
      path: string;
      branch: string | null;
      reasons: ("uncommitted_changes" | "locked")[];
    }[];
    keptWorktrees?: { agentId: string; path: string; usedBy: string[] }[];
    keptDirectory?: { path: string; reason: "in_use" | "failed"; error?: string };
    agentBranches?: {
      name: string;
      repoRoot: string;
      uniqueCommitCount: number | null;
      usedBy: string[];
    }[];
    branchUsers?: string[];
    branchErrors?: Record<string, string[]>;
    folderLoss?: { path: string; reasons: string[] } | null;
  } = {},
) {
  const calls: string[] = [];
  const agents = options.agents ?? [
    { id: "a-1", provider: "claude", title: "First", cwd: worktree.cwd },
    { id: "a-2", provider: "opencode", title: "Second", cwd: worktree.cwd },
  ];
  const deps: WorkspaceDeleteDependencies = {
    getWorkspace: vi.fn(async () => options.workspace ?? worktree),
    listWorkspaceAgents: vi.fn(async () => agents),
    supportsNativeSessionDelete: (provider) => provider === "claude" || provider === "opencode",
    inspectAgents: vi.fn(async (agentIds: string[]) => ({
      atRisk: options.worktreesAtRisk ?? [],
      worktrees: options.worktreesAtRisk ?? [],
      kept: options.keptWorktrees ?? [],
      deleting: [...agentIds, "cascaded-child"],
      branches: options.agentBranches ?? [],
      uploadCount: 4,
    })),
    inspectFolderLoss: vi.fn(async () => options.folderLoss ?? null),
    findBranchUsers: vi.fn(async () => options.branchUsers ?? []),
    deleteAgent: vi.fn(async (agentId: string) => {
      calls.push(`agent:${agentId}`);
      const gaps = options.gaps?.[agentId] ?? [];
      if (options.failAgent?.id === agentId) {
        return {
          deletedAgentIds: options.failAgent.deleted ? [agentId] : [],
          error: `could not delete ${agentId}`,
          gaps,
        };
      }
      return {
        deletedAgentIds: [...(options.cascades?.[agentId] ?? []), agentId],
        error: null,
        gaps,
        ...(options.branchErrors?.[agentId] ? { branchErrors: options.branchErrors[agentId] } : {}),
      };
    }),
    releaseFolder: vi.fn(async () => {
      calls.push("release-folder");
      return options.keptDirectory
        ? { removedDirectory: false, keptDirectory: options.keptDirectory }
        : { removedDirectory: options.removedDirectory ?? true };
    }),
    removeWorkspaceRecord: vi.fn(async () => {
      calls.push("remove-record");
    }),
    removeLeftoverFolders: vi.fn(async () => {
      calls.push("remove-leftovers");
      return options.leftoverFailures ?? [];
    }),
    chatDirectory: () => options.chatDirectory ?? null,
    removeDirectory: vi.fn(async (directory: string) => {
      calls.push(`rm:${directory}`);
    }),
    findChatMemory: vi.fn((directory: string) => {
      calls.push(`find-memory:${directory}`);
      return options.chatMemory ?? { memories: [], gaps: [] };
    }),
    removeChatMemory: vi.fn(async (memories: ChatMemorySearch["memories"]) => {
      calls.push(...memories.map((memory) => `rm-memory:${memory.directory}`));
      return options.memoryFailures ?? [];
    }),
    countBranchOnlyCommits: vi.fn(async () => 3),
    pathExists: vi.fn(async () => options.folderExists ?? true),
    deleteBranch: vi.fn(async () => {
      calls.push("delete-branch");
      if (options.branchFailure) throw options.branchFailure;
    }),
  };
  return { service: new WorkspaceDeleteService(deps), deps, calls };
}

const dirty = [
  {
    agentId: "a-1",
    agentTitle: "Fix login",
    path: "/wt/x",
    branch: null,
    reasons: ["uncommitted_changes" as const],
  },
];

describe("WorkspaceDeleteService.delete with agents' worktrees", () => {
  it("refuses before deleting any conversation while worktrees hold unconfirmed work", async () => {
    const { service, calls } = setup({ worktreesAtRisk: dirty });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(calls).toEqual([]);
    expect(result).toMatchObject({
      workspaceDeleted: false,
      deletedAgentIds: [],
      worktreesAtRisk: dirty,
      error:
        'Nothing was deleted: these worktrees hold work the delete would lose: /wt/x, made by "Fix login" (uncommitted changes).',
    });
  });

  it("passes the confirmation and everything it deletes to each conversation's delete", async () => {
    const { service, deps } = setup({ worktreesAtRisk: dirty });

    await service.delete("ws-1", { deleteBranch: false, forceWorktrees: true });

    expect(deps.inspectAgents).toHaveBeenCalledWith(["a-1", "a-2"], "ws-1");
    expect(deps.deleteAgent).toHaveBeenCalledWith("a-1", {
      forceWorktrees: true,
      alsoDeleting: new Set(["a-1", "a-2", "cascaded-child"]),
      deletingWorkspaceId: "ws-1",
      deleteBranches: false,
    });
  });

  it("lists the worktrees at risk, every worktree and the session's folder for the dialog", async () => {
    const kept = [{ agentId: "a-2", path: "/wt/y", usedBy: ["session ws-9"] }];
    const { service } = setup({ worktreesAtRisk: dirty, keptWorktrees: kept });

    const inspect = await service.inspect("ws-1");

    expect(inspect.worktreesAtRisk).toEqual(dirty);
    expect(inspect.worktrees).toEqual(dirty);
    expect(inspect.keptWorktrees).toEqual([{ path: "/wt/y", usedBy: ["session ws-9"] }]);
    expect(inspect.folder).toBe(worktree.cwd);
  });

  it("reports what removing the session's own folder loses, from the shared archive read", async () => {
    const { service, deps } = setup({
      folderLoss: { path: worktree.cwd, reasons: ["uncommitted_changes"] },
    });

    const inspect = await service.inspect("ws-1");

    expect(inspect.folderRisks).toEqual(["uncommitted_changes"]);
    expect(deps.inspectFolderLoss).toHaveBeenCalledWith("ws-1");
  });

  it("reports an empty folder loss when removing the folder loses nothing", async () => {
    const { service } = setup({ folderLoss: null });

    const inspect = await service.inspect("ws-1");

    expect(inspect.folderRisks).toEqual([]);
  });

  it("says nothing about folder loss for a workspace without a folder of its own", async () => {
    const { service, deps } = setup({
      workspace: { ...worktree, kind: "directory", isFroggOwnedWorktree: false },
    });

    const inspect = await service.inspect("ws-1");

    expect(inspect.folder).toBeNull();
    expect(inspect.folderRisks).toBeUndefined();
    expect(deps.inspectFolderLoss).not.toHaveBeenCalled();
  });
});

describe("WorkspaceDeleteService branch options", () => {
  const agentBranch = { name: "fix", repoRoot: "/repo", uniqueCommitCount: 1, usedBy: [] };

  it("lists the agents' branches and what still uses the session's own", async () => {
    const { service, deps } = setup({
      agentBranches: [agentBranch],
      branchUsers: ["archived session ws-9, which is restored from it"],
    });

    const inspect = await service.inspect("ws-1");

    expect(inspect.agentBranches).toEqual([{ name: "fix", uniqueCommitCount: 1, usedBy: [] }]);
    expect(inspect.branch).toEqual({
      name: "feature/thing",
      uniqueCommitCount: 3,
      usedBy: ["archived session ws-9, which is restored from it"],
    });
    expect(deps.findBranchUsers).toHaveBeenCalledWith({
      repoRoot: "/repo",
      branch: "feature/thing",
      ignoreWorktreePaths: [worktree.cwd],
      ignoreWorkspaceIds: ["ws-1"],
    });
  });

  it("passes the opt-in for the agents' branches to each conversation's delete", async () => {
    const { service, deps } = setup();

    await service.delete("ws-1", { deleteBranch: false, deleteAgentBranches: true });

    expect(deps.deleteAgent).toHaveBeenCalledWith(
      "a-1",
      expect.objectContaining({ deleteBranches: true }),
    );
  });

  it("keeps the session's branch, reported, when something else started using it", async () => {
    const { service, calls } = setup({ branchUsers: ["session ws-2"] });

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(calls).not.toContain("delete-branch");
    expect(result).toMatchObject({ workspaceDeleted: true, branchDeleted: false, error: null });
    expect(result.gaps).toEqual(["Branch feature/thing was kept: session ws-2 still uses it."]);
  });

  it("deletes every conversation, then reports agents' branches git refused", async () => {
    const { service, calls } = setup({
      branchErrors: { "a-1": ["The conversation was deleted, but branch fix was not: busy"] },
    });

    const result = await service.delete("ws-1", { deleteBranch: false, deleteAgentBranches: true });

    expect(calls).toContain("agent:a-2");
    expect(result).toMatchObject({
      workspaceDeleted: true,
      error: "The conversation was deleted, but branch fix was not: busy",
    });
  });
});

describe("WorkspaceDeleteService.delete when the worktree folder is kept", () => {
  it("deletes nothing, archives nothing, when the folder could not be removed", async () => {
    const { service, calls, deps } = setup({
      keptDirectory: { path: worktree.cwd, reason: "failed", error: "EBUSY" },
    });

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(calls).toEqual(["release-folder"]);
    expect(deps.deleteAgent).not.toHaveBeenCalled();
    expect(deps.removeWorkspaceRecord).not.toHaveBeenCalled();
    expect(result).toMatchObject({
      deletedAgentIds: [],
      workspaceDeleted: false,
      branchDeleted: false,
      error: `Nothing was deleted: the worktree folder ${worktree.cwd} could not be removed (EBUSY).`,
    });
  });

  it("removes the folder before deleting any conversation", async () => {
    const { service, calls } = setup();

    await service.delete("ws-1", { deleteBranch: false });

    expect(calls.indexOf("release-folder")).toBeLessThan(calls.indexOf("agent:a-1"));
  });

  it("deletes the session and reports a folder another session still uses", async () => {
    const { service } = setup({ keptDirectory: { path: worktree.cwd, reason: "in_use" } });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(result.workspaceDeleted).toBe(true);
    expect(result.gaps).toEqual([
      `The worktree folder ${worktree.cwd} was kept: another session still uses it.`,
    ]);
  });
});

describe("WorkspaceDeleteService.delete", () => {
  it("deletes every conversation, tears down like archive, then removes the record", async () => {
    const { service, calls } = setup();

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(calls).toEqual([
      "release-folder",
      "agent:a-1",
      "agent:a-2",
      "remove-record",
      "remove-leftovers",
    ]);
    expect(result).toEqual({
      workspaceId: "ws-1",
      deletedAgentIds: ["a-1", "a-2"],
      failedAgentId: null,
      workspaceDeleted: true,
      removedDirectory: true,
      branchDeleted: false,
      error: null,
    });
  });

  it("removes the folders the delete left empty, reporting any it could not", async () => {
    const { service, deps } = setup({
      leftoverFailures: ["Could not remove /x"],
    });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(deps.removeLeftoverFolders).toHaveBeenCalledWith(worktree, [worktree.cwd, worktree.cwd]);
    expect(result.gaps).toEqual(["Could not remove /x"]);
  });

  it("keeps the branch unless the user opts in", async () => {
    const { service, deps } = setup();

    await service.delete("ws-1", { deleteBranch: false });

    expect(deps.deleteBranch).not.toHaveBeenCalled();
  });

  it("deletes the branch on opt-in, after the worktree folder is gone", async () => {
    const { service, deps, calls } = setup();

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(deps.deleteBranch).toHaveBeenCalledWith("/repo", "feature/thing");
    expect(calls.at(-1)).toBe("delete-branch");
    expect(result.branchDeleted).toBe(true);
    expect(result.error).toBeNull();
  });

  it("stops at the first failed conversation and reports what is already gone", async () => {
    const { service, deps, calls } = setup({
      agents: [
        { id: "a-1", provider: "claude", title: null, cwd: worktree.cwd },
        { id: "a-2", provider: "claude", title: null, cwd: worktree.cwd },
        { id: "a-3", provider: "claude", title: null, cwd: worktree.cwd },
      ],
      failAgent: { id: "a-2", deleted: false },
    });

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(calls).toEqual(["release-folder", "agent:a-1", "agent:a-2"]);
    expect(deps.removeWorkspaceRecord).not.toHaveBeenCalled();
    expect(deps.deleteBranch).not.toHaveBeenCalled();
    expect(result).toMatchObject({
      deletedAgentIds: ["a-1"],
      failedAgentId: "a-2",
      workspaceDeleted: false,
      error: "could not delete a-2",
    });
  });

  it("counts a conversation whose uploads failed as deleted, and still stops", async () => {
    const { service, calls } = setup({
      failAgent: { id: "a-1", deleted: true },
    });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(calls).toEqual(["release-folder", "agent:a-1"]);
    expect(result.deletedAgentIds).toEqual(["a-1"]);
    expect(result.failedAgentId).toBe("a-1");
  });

  it("refuses before touching anything when a provider has no delete", async () => {
    const { service, deps } = setup({
      agents: [
        { id: "a-1", provider: "claude", title: null, cwd: worktree.cwd },
        {
          id: "a-2",
          provider: "codex",
          title: "Archived codex run",
          cwd: worktree.cwd,
        },
      ],
    });

    await expect(service.delete("ws-1", { deleteBranch: false })).rejects.toThrow(
      /provider without a delete \(codex\); nothing was deleted/,
    );
    expect(deps.deleteAgent).not.toHaveBeenCalled();
  });

  it("keeps the branch when the worktree folder is still in use", async () => {
    const { service, deps } = setup({ removedDirectory: false });

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(deps.deleteBranch).not.toHaveBeenCalled();
    expect(result.workspaceDeleted).toBe(true);
    expect(result.branchDeleted).toBe(false);
    expect(result.error).toMatch(/branch feature\/thing was kept/);
  });

  it("reports a failed branch delete after the workspace is gone", async () => {
    const { service } = setup({ branchFailure: new Error("not fully merged") });

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(result.workspaceDeleted).toBe(true);
    expect(result.branchDeleted).toBe(false);
    expect(result.error).toBe(
      "The workspace was deleted, but branch feature/thing was not: not fully merged",
    );
  });

  it("refuses a branch delete for a workspace that is not its own worktree", async () => {
    const { service, deps } = setup({
      workspace: {
        ...worktree,
        kind: "local_checkout",
        isFroggOwnedWorktree: false,
      },
    });

    await expect(service.delete("ws-1", { deleteBranch: true })).rejects.toThrow(
      /no worktree branch of its own/,
    );
    expect(deps.deleteAgent).not.toHaveBeenCalled();
  });
});

describe("WorkspaceDeleteService.delete, cascades and leftovers", () => {
  it("skips conversations already deleted with their parent", async () => {
    const { service, calls } = setup({
      agents: [
        { id: "parent", provider: "claude", title: null, cwd: worktree.cwd },
        { id: "child", provider: "claude", title: null, cwd: worktree.cwd },
      ],
      cascades: { parent: ["child"] },
    });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(calls).toEqual(["release-folder", "agent:parent", "remove-record", "remove-leftovers"]);
    expect(result.deletedAgentIds).toEqual(["child", "parent"]);
  });

  it("collects what each conversation left behind", async () => {
    const { service } = setup({
      gaps: { "a-1": ["gap one"], "a-2": ["gap one", "gap two"] },
    });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(result.gaps).toEqual(["gap one", "gap two"]);
  });

  it("removes a chat's own directory with the chat", async () => {
    const { service, calls } = setup({
      workspace: {
        ...worktree,
        kind: "directory",
        isFroggOwnedWorktree: false,
        branch: null,
      },
      chatDirectory: "/home/u/.frogg/chats/c-1",
      removedDirectory: false,
    });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(calls).toEqual([
      "release-folder",
      "agent:a-1",
      "agent:a-2",
      "find-memory:/home/u/.frogg/chats/c-1",
      "rm:/home/u/.frogg/chats/c-1",
      "remove-record",
      "remove-leftovers",
    ]);
    expect(result.removedDirectory).toBe(true);
  });

  it("finds a chat's Claude memory before its folder goes, removes it after, and reports what it kept", async () => {
    const memory = {
      directory: "/home/u/.claude/projects/-home-u--frogg-chats-c-1/memory",
      projectDir: "/home/u/.claude/projects/-home-u--frogg-chats-c-1",
    };
    const { service, calls } = setup({
      workspace: { ...worktree, kind: "directory", isFroggOwnedWorktree: false, branch: null },
      chatDirectory: "/home/u/.frogg/chats/c-1",
      chatMemory: { memories: [memory], gaps: ["shared memory kept"] },
      memoryFailures: ["could not remove"],
    });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(calls).toEqual([
      "release-folder",
      "agent:a-1",
      "agent:a-2",
      "find-memory:/home/u/.frogg/chats/c-1",
      "rm:/home/u/.frogg/chats/c-1",
      `rm-memory:${memory.directory}`,
      "remove-record",
      "remove-leftovers",
    ]);
    expect(result.gaps).toEqual(["shared memory kept", "could not remove"]);
  });

  it("never looks for Claude memory for a workspace that is not a chat", async () => {
    const { service, deps } = setup();

    await service.delete("ws-1", { deleteBranch: false });

    expect(deps.findChatMemory).not.toHaveBeenCalled();
    expect(deps.removeChatMemory).not.toHaveBeenCalled();
  });
});

describe("WorkspaceDeleteService.delete on an archived workspace", () => {
  const archived = {
    ...worktree,
    archivedAt: "2026-11-01T00:00:00.000Z",
  } as PersistedWorkspaceRecord;

  it("deletes its archived conversations and its record", async () => {
    const { service, calls } = setup({
      workspace: archived,
      removedDirectory: false,
    });

    const result = await service.delete("ws-1", { deleteBranch: false });

    expect(calls).toEqual([
      "release-folder",
      "agent:a-1",
      "agent:a-2",
      "remove-record",
      "remove-leftovers",
    ]);
    expect(result).toMatchObject({ workspaceDeleted: true, error: null });
  });

  it("deletes the branch when the archived worktree folder is already gone", async () => {
    const { service, deps } = setup({
      workspace: archived,
      removedDirectory: false,
      folderExists: false,
    });

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(deps.pathExists).toHaveBeenCalledWith(worktree.worktreeRoot);
    expect(deps.deleteBranch).toHaveBeenCalledWith("/repo", "feature/thing");
    expect(result).toMatchObject({ branchDeleted: true, error: null });
  });

  it("still keeps the branch when the folder exists and another session uses it", async () => {
    const { service, deps } = setup({
      workspace: archived,
      removedDirectory: false,
      folderExists: true,
    });

    const result = await service.delete("ws-1", { deleteBranch: true });

    expect(deps.deleteBranch).not.toHaveBeenCalled();
    expect(result.error).toMatch(/still in use/);
  });
});

describe("WorkspaceDeleteService.inspect", () => {
  it("reports blocking providers, the conversation count and the branch's own commits", async () => {
    const { service } = setup({
      agents: [
        { id: "a-1", provider: "claude", title: "First", cwd: worktree.cwd },
        { id: "a-2", provider: "codex", title: "Codex run", cwd: worktree.cwd },
      ],
    });

    await expect(service.inspect("ws-1")).resolves.toEqual({
      workspaceId: "ws-1",
      conversationCount: 2,
      folder: worktree.cwd,
      folderRisks: [],
      worktrees: [],
      keptWorktrees: [],
      uploadCount: 4,
      undeletableAgents: [{ agentId: "a-2", title: "Codex run", provider: "codex" }],
      branch: { name: "feature/thing", uniqueCommitCount: 3 },
      error: null,
    });
  });

  it("offers no branch for a plain directory workspace", async () => {
    const { service } = setup({
      workspace: {
        ...worktree,
        kind: "directory",
        branch: null,
        isFroggOwnedWorktree: false,
      },
    });

    expect((await service.inspect("ws-1")).branch).toBeNull();
  });
});

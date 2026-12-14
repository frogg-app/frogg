import pino from "pino";
import { describe, expect, it, vi } from "vitest";

import type { AgentManager } from "../../agent/agent-manager.js";
import type { AgentStorage, StoredAgentRecord } from "../../agent/agent-storage.js";
import type { SessionOutboundMessage } from "../../messages.js";
import type { AgentUpdatesService } from "../agent-updates/agent-updates-service.js";
import { AgentLifecycleSession } from "./agent-lifecycle-session.js";

function record(id: string, overrides: Partial<StoredAgentRecord> = {}): StoredAgentRecord {
  return {
    id,
    provider: "claude",
    cwd: "/repo",
    workspaceId: "ws-1",
    createdAt: "2026-11-10T12:00:00.000Z",
    config: { providerAccountId: "acct-1" },
    persistence: { provider: "claude", sessionId: `s-${id}` },
    ...overrides,
  } as unknown as StoredAgentRecord;
}

function setup(
  options: {
    live?: boolean;
    records?: StoredAgentRecord[];
    plan?: { deletions: string[]; detachIds: string[] };
    nativeDelete?: (agentId: string) => Promise<{ gaps: string[] }>;
    deleteUploads?: () => Promise<string[]>;
    trackingSince?: string | null;
    deletable?: (provider: string) => boolean;
    chatMemory?: { memories: string[]; gaps?: string[] };
    worktreeRisks?: Record<string, string[]>;
    worktreeRemovalError?: (path: string) => Error | null;
    references?: { path: string; user: string; workspaceId: string | null }[];
    /** The branch each worktree path has checked out now; defaults to its registration's. */
    checkedOut?: Record<string, string | null>;
    branchUsers?: Record<string, string[]>;
    branchDeleteError?: Error;
  } = {},
) {
  const calls: string[] = [];
  const emitted: SessionOutboundMessage[] = [];
  const records = new Map(
    (options.records ?? [record("agent-1")]).map((entry) => [entry.id, entry]),
  );
  const live = new Set(options.live === false ? [] : ["agent-1"]);
  const plan = options.plan ?? { deletions: ["agent-1"], detachIds: [] };
  const agentManager = {
    getAgent: vi.fn((id: string) => (live.has(id) ? { workspaceId: "ws-1" } : null)),
    closeAgent: vi.fn(async (id: string) => {
      calls.push(`close:${id}`);
      live.delete(id);
    }),
    flush: vi.fn(async () => {}),
    planDeleteCascade: vi.fn(async () => ({
      deletions: plan.deletions.map((id) => records.get(id)!),
      detachIds: plan.detachIds,
    })),
    supportsNativeSessionDelete: vi.fn(options.deletable ?? (() => true)),
    detachAgent: vi.fn(async (id: string) => {
      calls.push(`detach:${id}`);
      return { detached: true };
    }),
    deleteNativeSession: vi.fn(async ({ id }: { id: string }) => {
      calls.push(`native:${id}`);
      return (await options.nativeDelete?.(id)) ?? { gaps: [] };
    }),
    deleteAgentState: vi.fn(async (id: string) => {
      calls.push(`state:${id}`);
    }),
    deleteAgentOwnUploads: vi.fn(async () => (await options.deleteUploads?.()) ?? []),
    archiveSnapshot: vi.fn(async (id: string, archivedAt: string) => {
      calls.push(`archive:${id}`);
      const archived = { ...records.get(id)!, archivedAt };
      records.set(id, archived);
      return archived;
    }),
    uploadTrackingSince: vi.fn(async () =>
      options.trackingSince === undefined ? "2026-11-01T00:00:00.000Z" : options.trackingSince,
    ),
  };
  const agentStorage = {
    list: vi.fn(async () => [...records.values()]),
    get: vi.fn(async (id: string) => records.get(id) ?? null),
    remove: vi.fn(async (id: string) => {
      calls.push(`remove:${id}`);
      records.delete(id);
    }),
    removeProviderWorktree: vi.fn(async (id: string, path: string) => {
      calls.push(`unregister:${id}:${path}`);
      const existing = records.get(id)!;
      records.set(id, {
        ...existing,
        providerWorktrees: (existing.providerWorktrees ?? []).filter((w) => w.path !== path),
      });
      return true;
    }),
  };
  const findChatMemory = vi.fn((directory: string) => ({
    memories: (options.chatMemory?.memories ?? []).map((name) => ({
      directory: `${directory}/${name}`,
      projectDir: directory,
    })),
    gaps: options.chatMemory?.gaps ?? [],
  }));
  const removeChatMemory = vi.fn(async (memories: { directory: string }[]) => {
    for (const memory of memories) calls.push(`memory:${memory.directory}`);
    return [];
  });
  const inspectProviderWorktree = vi.fn(
    async (worktree: { path: string; branch: string | null }) => {
      const reasons = options.worktreeRisks?.[worktree.path];
      const branch =
        options.checkedOut && worktree.path in options.checkedOut
          ? options.checkedOut[worktree.path]!
          : worktree.branch;
      return reasons
        ? { kind: "at_risk" as const, repoRoot: "/repo", branch, reasons }
        : { kind: "clean" as const, repoRoot: "/repo", branch };
    },
  );
  const findBranchUsers = vi.fn(
    async (input: { branch: string; ignoreWorktreePaths: readonly string[] }) =>
      options.branchUsers?.[input.branch] ?? [],
  );
  const deleteLocalBranch = vi.fn(async (_repoRoot: string, branch: string) => {
    calls.push(`branch:${branch}`);
    if (options.branchDeleteError) throw options.branchDeleteError;
  });
  const removeProviderWorktree = vi.fn(
    async (worktree: { path: string }, { force }: { force: boolean }) => {
      calls.push(`worktree:${worktree.path}${force ? ":force" : ""}`);
      const error = options.worktreeRemovalError?.(worktree.path);
      if (error) throw error;
    },
  );
  const emitWorkspaceUpdate = vi.fn(async () => {});
  const session = new AgentLifecycleSession({
    agentManager: agentManager as unknown as AgentManager,
    agentStorage: agentStorage as unknown as AgentStorage,
    agentUpdates: {
      removeAgent: vi.fn(async () => {}),
      hasSubscription: () => false,
    } as unknown as AgentUpdatesService,
    logger: pino({ level: "silent" }),
    emit: (message) => emitted.push(message),
    emitWorkspaceUpdate,
    emitWorkspaceUpdates: vi.fn(async () => {}),
    resolveDelegationRootWorkspaceId: vi.fn(async () => null),
    chatDirectory: (cwd) => (cwd.startsWith("/home/chats/") ? cwd : null),
    findChatMemory: findChatMemory as never,
    removeChatMemory: removeChatMemory as never,
    inspectProviderWorktree: inspectProviderWorktree as never,
    removeProviderWorktree,
    listReferencedPaths: vi.fn(async () => options.references ?? []),
    countBranchOnlyCommits: vi.fn(async () => 2),
    findBranchUsers,
    deleteLocalBranch,
    countUploadsOnlyClaimedBy: vi.fn(async () => 3),
  });
  return {
    session,
    calls,
    emitted,
    agentManager,
    agentStorage,
    emitWorkspaceUpdate,
    findChatMemory,
    removeChatMemory,
    removeProviderWorktree,
    findBranchUsers,
    deleteLocalBranch,
  };
}

function response(emitted: SessionOutboundMessage[]) {
  const message = emitted.find((entry) => entry.type === "agent.delete.response");
  return message?.type === "agent.delete.response" ? message.payload : undefined;
}

describe("AgentLifecycleSession.deleteWithNativeSession", () => {
  it("stops the agent, deletes the provider session, then Frogg's record", async () => {
    const { session, calls, emitted, agentManager } = setup();

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(calls).toEqual(["close:agent-1", "native:agent-1", "remove:agent-1", "state:agent-1"]);
    expect(agentManager.deleteNativeSession).toHaveBeenCalledWith({
      id: "agent-1",
      provider: "claude",
      cwd: "/repo",
      persistence: { provider: "claude", sessionId: "s-agent-1" },
      providerAccountId: "acct-1",
    });
    expect(emitted.some((message) => message.type === "agent_deleted")).toBe(true);
    expect(response(emitted)).toEqual({ requestId: "req-1", agentId: "agent-1", error: null });
  });

  it("keeps Frogg's record and reports the error when the provider delete fails", async () => {
    const { session, calls, emitted, agentStorage } = setup({
      nativeDelete: async () => {
        throw new Error("No Claude transcript for session s-1");
      },
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(agentStorage.remove).not.toHaveBeenCalled();
    expect(calls).not.toContain("state:agent-1");
    expect(emitted.some((message) => message.type === "agent_deleted")).toBe(false);
    expect(response(emitted)?.error).toBe("No Claude transcript for session s-1");
  });

  it("does not try to close an agent that is not loaded", async () => {
    const { session, agentManager, emitted } = setup({ live: false });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(agentManager.closeAgent).not.toHaveBeenCalled();
    expect(response(emitted)?.error).toBeNull();
  });

  it("reports uploads it could not delete after the conversation is gone", async () => {
    const { session, emitted } = setup({
      deleteUploads: async () => {
        throw new Error("Upload references cannot be read");
      },
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(emitted.some((message) => message.type === "agent_deleted")).toBe(true);
    expect(response(emitted)?.error).toBe(
      "The conversation was deleted, but its uploads were not: Upload references cannot be read",
    );
  });

  // Matt, 2026-11-10: like archiving the last conversation, deleting it leaves the workspace.
  it("leaves the workspace in place, refreshed, when its only conversation is deleted", async () => {
    const { session, emitted, emitWorkspaceUpdate } = setup();

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(response(emitted)?.error).toBeNull();
    expect(emitWorkspaceUpdate).toHaveBeenCalledWith("ws-1");
    expect(emitted.some((message) => message.type === "workspace.delete.response")).toBe(false);
  });

  it("reports what the provider left behind for the user to acknowledge", async () => {
    const { session, emitted } = setup({
      nativeDelete: async () => ({ gaps: ["Claude account folder /x is missing."] }),
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(response(emitted)).toEqual({
      requestId: "req-1",
      agentId: "agent-1",
      error: null,
      gaps: ["Claude account folder /x is missing."],
    });
  });

  it("says uploads from before tracking were kept for a conversation that old", async () => {
    const { session, emitted } = setup({
      records: [record("agent-1", { createdAt: "2026-10-01T00:00:00.000Z" })],
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(response(emitted)?.gaps).toEqual([
      "Files attached before upload tracking began (2026-11-01T00:00:00.000Z) were kept: nothing records which conversation sent them.",
    ]);
  });
});

describe("AgentLifecycleSession.deleteWithNativeSession on an archived conversation", () => {
  it("deletes it like any other, without loading it", async () => {
    const { session, calls, emitted, agentManager } = setup({
      live: false,
      records: [record("agent-1", { archivedAt: "2026-11-01T00:00:00.000Z" })],
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(agentManager.closeAgent).not.toHaveBeenCalled();
    expect(calls).toEqual(["native:agent-1", "remove:agent-1", "state:agent-1"]);
    expect(response(emitted)?.error).toBeNull();
  });
});

describe("AgentLifecycleSession.deleteConversation with create_agent children", () => {
  const family = [
    record("agent-1"),
    record("child", { labels: { "frogg.parent-agent-id": "agent-1" } }),
    record("grandchild", { labels: { "frogg.parent-agent-id": "child" } }),
    record("elsewhere", {
      workspaceId: "ws-2",
      labels: { "frogg.parent-agent-id": "agent-1" },
    }),
  ];
  const plan = { deletions: ["grandchild", "child", "agent-1"], detachIds: ["elsewhere"] };

  it("detaches what archive would detach and deletes the rest, children first", async () => {
    const { session, calls } = setup({ records: family, plan, live: false });

    const result = await session.deleteConversation("agent-1", "req-1");

    expect(result).toEqual({
      deletedAgentIds: ["grandchild", "child", "agent-1"],
      error: null,
      gaps: [],
    });
    expect(calls.filter((call) => !call.startsWith("state:"))).toEqual([
      "detach:elsewhere",
      "native:grandchild",
      "remove:grandchild",
      "native:child",
      "remove:child",
      "native:agent-1",
      "remove:agent-1",
    ]);
  });

  it("deletes nothing when a child's provider has no delete", async () => {
    const { session, calls } = setup({
      records: family.map((entry) =>
        entry.id === "grandchild" ? { ...entry, provider: "codex" } : entry,
      ),
      plan,
      live: false,
      deletable: (provider) => provider === "claude",
    });

    const result = await session.deleteConversation("agent-1", "req-1");

    expect(result.deletedAgentIds).toEqual([]);
    expect(result.error).toMatch(/subagents whose provider cannot delete conversations \(codex\)/);
    expect(calls).toEqual([]);
  });

  it("stops at a failed child, keeping its parent so nothing points at a deleted agent", async () => {
    const { session, calls } = setup({
      records: family,
      plan,
      live: false,
      nativeDelete: async (id) => {
        if (id === "child") throw new Error("child failed");
        return { gaps: [] };
      },
    });

    const result = await session.deleteConversation("agent-1", "req-1");

    expect(result.deletedAgentIds).toEqual(["grandchild"]);
    expect(result.error).toBe("child failed");
    expect(calls).not.toContain("native:agent-1");
  });
});

function deletedMessages(emitted: SessionOutboundMessage[]) {
  return emitted.flatMap((message) => (message.type === "agent_deleted" ? [message.payload] : []));
}

describe("AgentLifecycleSession.delete (legacy delete_agent_request)", () => {
  it("runs the full delete: provider conversation, record, then uploads", async () => {
    const { session, calls, emitted, agentManager } = setup();

    await session.delete("agent-1", "req-1");

    expect(calls).toEqual(["close:agent-1", "native:agent-1", "remove:agent-1", "state:agent-1"]);
    expect(agentManager.deleteAgentOwnUploads).toHaveBeenCalledWith("agent-1");
    expect(deletedMessages(emitted)).toEqual([{ agentId: "agent-1", requestId: "req-1" }]);
    expect(emitted.some((message) => message.type === "rpc_error")).toBe(false);
  });

  it("takes create_agent children with it, answering with the root's agent_deleted last", async () => {
    const { session, calls, emitted } = setup({
      records: [
        record("agent-1"),
        record("child", { labels: { "frogg.parent-agent-id": "agent-1" } }),
      ],
      plan: { deletions: ["child", "agent-1"], detachIds: [] },
      live: false,
    });

    await session.delete("agent-1", "req-1");

    expect(calls).toContain("native:child");
    const deleted = deletedMessages(emitted);
    expect(deleted.map((payload) => payload.agentId)).toEqual(["child", "agent-1"]);
    expect(deleted.find((payload) => payload.requestId === "req-1")?.agentId).toBe("agent-1");
  });

  it("keeps the agent and answers rpc_error when its provider has no delete", async () => {
    const { session, emitted, agentStorage } = setup({
      records: [record("agent-1", { provider: "codex" })],
      deletable: () => false,
    });

    await session.delete("agent-1", "req-1");

    expect(agentStorage.remove).not.toHaveBeenCalled();
    expect(deletedMessages(emitted)).toEqual([]);
    const error = emitted.find((message) => message.type === "rpc_error");
    expect(error?.type === "rpc_error" && error.payload).toMatchObject({
      requestId: "req-1",
      requestType: "delete_agent_request",
      error:
        '"codex" conversations cannot be deleted: the provider has no delete. Archive the agent instead.',
    });
  });

  it("still answers agent_deleted for an id with no stored record", async () => {
    const { session, emitted, agentManager } = setup({ records: [], live: false });

    await session.delete("missing", "req-1");

    expect(agentManager.deleteNativeSession).not.toHaveBeenCalled();
    expect(deletedMessages(emitted)).toEqual([{ agentId: "missing", requestId: "req-1" }]);
  });
});

describe("AgentLifecycleSession delete of a chat's conversation", () => {
  const chat = "/home/chats/c1";

  it("removes the chat's Claude memory when it was the chat's last conversation", async () => {
    const { session, calls, emitted, findChatMemory } = setup({
      records: [record("agent-1", { cwd: chat })],
      chatMemory: { memories: ["memory"], gaps: ["one account was refused"] },
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(findChatMemory).toHaveBeenCalledWith(chat);
    expect(calls.at(-1)).toBe(`memory:${chat}/memory`);
    expect(calls.indexOf(`memory:${chat}/memory`)).toBeGreaterThan(calls.indexOf("remove:agent-1"));
    expect(response(emitted)?.gaps).toEqual(["one account was refused"]);
  });

  it("keeps the memory while another conversation in the chat remains", async () => {
    const { session, findChatMemory, removeChatMemory } = setup({
      records: [record("agent-1", { cwd: chat }), record("agent-2", { cwd: chat })],
      chatMemory: { memories: ["memory"] },
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(findChatMemory).not.toHaveBeenCalled();
    expect(removeChatMemory).not.toHaveBeenCalled();
  });

  it("does not look for chat memory for a conversation outside a chat", async () => {
    const { session, findChatMemory } = setup();

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(findChatMemory).not.toHaveBeenCalled();
  });
});

function registered(path: string) {
  return { path, branch: "wt", repoRoot: "/repo", createdAt: "2026-11-17T00:00:00.000Z" };
}

describe("AgentLifecycleSession delete of a conversation's registered worktrees", () => {
  it("removes clean ones once the agent is stopped, before the provider's copy and record", async () => {
    const { session, calls, emitted } = setup({
      records: [
        record("agent-1", { providerWorktrees: [registered("/wt/a"), registered("/wt/b")] }),
      ],
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(calls).toEqual([
      "close:agent-1",
      "worktree:/wt/a",
      "unregister:agent-1:/wt/a",
      "worktree:/wt/b",
      "unregister:agent-1:/wt/b",
      "native:agent-1",
      "remove:agent-1",
      "state:agent-1",
    ]);
    expect(response(emitted)).toMatchObject({ error: null });
  });

  it("refuses, deleting nothing, while a worktree holds work and nobody confirmed", async () => {
    const { session, calls, emitted, agentStorage } = setup({
      records: [
        record("agent-1"),
        record("child", {
          title: "Child task",
          labels: { "frogg.parent-agent-id": "agent-1" },
          providerWorktrees: [registered("/wt/child")],
        }),
      ],
      plan: { deletions: ["child", "agent-1"], detachIds: ["other"] },
      worktreeRisks: { "/wt/child": ["uncommitted_changes", "locked"] },
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(calls).toEqual([]);
    expect(agentStorage.remove).not.toHaveBeenCalled();
    expect(response(emitted)).toMatchObject({
      error:
        'Nothing was deleted: these worktrees hold work the delete would lose: /wt/child, made by "Child task" (uncommitted changes, locked).',
      worktreesAtRisk: [
        {
          agentId: "child",
          agentTitle: "Child task",
          path: "/wt/child",
          branch: "wt",
          reasons: ["uncommitted_changes", "locked"],
        },
      ],
    });
  });

  it("removes every worktree, forcing the at-risk ones, once confirmed", async () => {
    const { session, calls, emitted } = setup({
      records: [
        record("agent-1", {
          providerWorktrees: [registered("/wt/dirty"), registered("/wt/clean")],
        }),
      ],
      worktreeRisks: { "/wt/dirty": ["uncommitted_changes"] },
    });

    await session.deleteWithNativeSession("agent-1", "req-1", { forceWorktrees: true });

    expect(calls).toContain("worktree:/wt/dirty:force");
    expect(calls).toContain("worktree:/wt/clean");
    expect(calls).toContain("remove:agent-1");
    expect(response(emitted)).toMatchObject({ error: null });
    expect(response(emitted)?.worktreesAtRisk).toBeUndefined();
  });

  it("keeps the conversation when git will not remove a worktree", async () => {
    const { session, calls, emitted, agentStorage } = setup({
      records: [record("agent-1", { providerWorktrees: [registered("/wt/a")] })],
      worktreeRemovalError: () => new Error("permission denied"),
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(calls).not.toContain("native:agent-1");
    expect(agentStorage.remove).not.toHaveBeenCalled();
    expect(response(emitted)?.error).toBe(
      "The worktree /wt/a could not be removed, so the conversation was not deleted: permission denied",
    );
  });

  it("keeps, without asking, a dirty worktree an agent that stays works in", async () => {
    const { session, emitted, removeProviderWorktree } = setup({
      records: [
        record("agent-1", { providerWorktrees: [registered("/wt/a")] }),
        record("agent-2", { cwd: "/wt/a/sub" }),
      ],
      worktreeRisks: { "/wt/a": ["uncommitted_changes"] },
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(removeProviderWorktree).not.toHaveBeenCalled();
    expect(response(emitted)).toMatchObject({
      error: null,
      gaps: ["The worktree /wt/a was kept: agent agent-2 still uses it."],
    });
  });

  it("keeps a worktree a session or project that stays has its folder in", async () => {
    const { session, emitted, removeProviderWorktree } = setup({
      records: [record("agent-1", { providerWorktrees: [registered("/wt/a")] })],
      references: [{ path: "/wt/a", user: "session ws-9", workspaceId: "ws-9" }],
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(removeProviderWorktree).not.toHaveBeenCalled();
    expect(response(emitted)?.gaps).toEqual([
      "The worktree /wt/a was kept: session ws-9 still uses it.",
    ]);
  });

  it("does not count agents or the session the same delete removes as users", async () => {
    const { session, removeProviderWorktree } = setup({
      records: [
        record("agent-1", { providerWorktrees: [registered("/wt/a")] }),
        record("agent-2", { cwd: "/wt/a" }),
      ],
      references: [{ path: "/wt/a", user: "session ws-1", workspaceId: "ws-1" }],
    });

    await session.deleteConversation("agent-1", "req-1", {
      alsoDeleting: new Set(["agent-2"]),
      deletingWorkspaceId: "ws-1",
    });

    expect(removeProviderWorktree).toHaveBeenCalledTimes(1);
  });

  it("refuses the legacy delete, which cannot confirm, while a worktree holds work", async () => {
    const { session, emitted, agentStorage } = setup({
      records: [record("agent-1", { providerWorktrees: [registered("/wt/a")] })],
      worktreeRisks: { "/wt/a": ["unreachable_commits"] },
    });

    await session.delete("agent-1", "req-1");

    expect(agentStorage.remove).not.toHaveBeenCalled();
    expect(emitted.find((message) => message.type === "rpc_error")).toBeDefined();
  });

  it("lists what a delete of several agents would put at risk", async () => {
    const { session } = setup({
      records: [record("agent-1", { providerWorktrees: [registered("/wt/a")] })],
      worktreeRisks: { "/wt/a": ["locked"] },
    });

    const atRisk = {
      agentId: "agent-1",
      agentTitle: null,
      path: "/wt/a",
      branch: "wt",
      reasons: ["locked"],
    };
    expect(await session.inspectDelete(["agent-1"])).toEqual({
      atRisk: [atRisk],
      worktrees: [atRisk],
      kept: [],
      deleting: ["agent-1"],
      branches: [{ name: "wt", repoRoot: "/repo", uniqueCommitCount: 2, usedBy: [] }],
      uploadCount: 3,
    });
  });
});

describe("AgentLifecycleSession delete of the removed worktrees' branches", () => {
  it("offers the branch each worktree has checked out now, with what else uses it", async () => {
    const { session, emitted, findBranchUsers } = setup({
      records: [
        record("agent-1", { providerWorktrees: [registered("/wt/a"), registered("/wt/b")] }),
      ],
      checkedOut: { "/wt/a": "moved-on", "/wt/b": null },
      branchUsers: { "moved-on": ["session ws-2"] },
    });

    await session.inspectForDelete("agent-1", "req-1");

    expect(findBranchUsers).toHaveBeenCalledWith(
      expect.objectContaining({ branch: "moved-on", ignoreWorktreePaths: ["/wt/a", "/wt/b"] }),
    );
    const inspect = emitted.find((message) => message.type === "agent.delete.inspect.response");
    expect(inspect?.type === "agent.delete.inspect.response" && inspect.payload).toEqual({
      requestId: "req-1",
      agentId: "agent-1",
      worktreesAtRisk: [],
      worktrees: [
        { agentId: "agent-1", agentTitle: null, path: "/wt/a", branch: "moved-on", reasons: [] },
        { agentId: "agent-1", agentTitle: null, path: "/wt/b", branch: null, reasons: [] },
      ],
      keptWorktrees: [],
      uploadCount: 3,
      branches: [{ name: "moved-on", uniqueCommitCount: 2, usedBy: ["session ws-2"] }],
      error: null,
    });
  });

  it("deletes them last when opted in, keeping and reporting one still in use", async () => {
    const { session, calls, emitted } = setup({
      records: [
        record("agent-1", {
          providerWorktrees: [registered("/wt/a"), { ...registered("/wt/b"), branch: "other" }],
        }),
      ],
      branchUsers: { other: ["the checkout at /repo"] },
    });

    await session.deleteWithNativeSession("agent-1", "req-1", { deleteBranches: true });

    expect(calls.at(-1)).toBe("branch:wt");
    expect(calls.indexOf("branch:wt")).toBeGreaterThan(calls.indexOf("remove:agent-1"));
    expect(calls).not.toContain("branch:other");
    expect(response(emitted)).toMatchObject({
      error: null,
      gaps: ["Branch other was kept: the checkout at /repo still uses it."],
    });
  });

  it("keeps every branch unless opted in", async () => {
    const { session, deleteLocalBranch } = setup({
      records: [record("agent-1", { providerWorktrees: [registered("/wt/a")] })],
    });

    await session.deleteWithNativeSession("agent-1", "req-1");

    expect(deleteLocalBranch).not.toHaveBeenCalled();
  });

  it("reports a branch git would not delete after the conversation is gone", async () => {
    const { session, agentStorage } = setup({
      records: [record("agent-1", { providerWorktrees: [registered("/wt/a")] })],
      branchDeleteError: new Error("not fully merged"),
    });

    const result = await session.deleteConversation("agent-1", "req-1", { deleteBranches: true });

    expect(agentStorage.remove).toHaveBeenCalledWith("agent-1");
    expect(result).toMatchObject({
      deletedAgentIds: ["agent-1"],
      error: null,
      branchErrors: ["The conversation was deleted, but branch wt was not: not fully merged"],
    });
  });

  it("keeps a branch whose users git could not list", async () => {
    const { session, emitted, deleteLocalBranch, findBranchUsers } = setup({
      records: [record("agent-1", { providerWorktrees: [registered("/wt/a")] })],
    });
    findBranchUsers.mockRejectedValue(new Error("no repo"));

    await session.deleteWithNativeSession("agent-1", "req-1", { deleteBranches: true });

    expect(deleteLocalBranch).not.toHaveBeenCalled();
    expect(response(emitted)?.gaps).toEqual([
      "Branch wt was kept: whatever git could not list (no repo) still uses it.",
    ]);
  });
});

describe("AgentLifecycleSession.archive", () => {
  it("keeps the conversation, record, uploads and chat memory", async () => {
    const {
      session,
      calls,
      agentManager,
      agentStorage,
      findChatMemory,
      removeProviderWorktree,
      emitted,
    } = setup({
      records: [
        record("agent-1", { cwd: "/home/chats/c1", providerWorktrees: [registered("/wt/a")] }),
      ],
      live: false,
    });

    await session.archive("agent-1", "req-1");

    expect(calls).toEqual(["archive:agent-1"]);
    expect(agentManager.deleteNativeSession).not.toHaveBeenCalled();
    expect(agentManager.deleteAgentOwnUploads).not.toHaveBeenCalled();
    expect(agentStorage.remove).not.toHaveBeenCalled();
    expect(findChatMemory).not.toHaveBeenCalled();
    expect(removeProviderWorktree).not.toHaveBeenCalled();
    expect(emitted.some((message) => message.type === "agent_archived")).toBe(true);
  });
});

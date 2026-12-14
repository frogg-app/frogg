import { describe, expect, it } from "vitest";
import type { Agent } from "@/stores/session-store";
import {
  canMarkAgentRead,
  canMarkAgentUnread,
  pickAttentionAgent,
  pickWorkspaceUnreadAgentId,
  resolveAutoReadDelayMs,
  shouldClearAgentAttention,
} from "@/utils/agent-attention";

function createAgent(input: Partial<Agent> & Pick<Agent, "id">): Agent {
  const { id, ...rest } = input;
  return {
    serverId: "server-1",
    id,
    provider: "codex",
    status: "idle",
    createdAt: new Date("2026-01-01T00:00:00.000Z"),
    updatedAt: new Date("2026-01-01T00:00:00.000Z"),
    lastUserMessageAt: null,
    lastActivityAt: new Date("2026-01-01T00:00:00.000Z"),
    capabilities: {
      supportsStreaming: true,
      supportsSessionPersistence: true,
      supportsDynamicModes: true,
      supportsMcpServers: true,
      supportsReasoningStream: true,
      supportsToolInvocations: true,
    },
    currentModeId: null,
    availableModes: [],
    pendingPermissions: [],
    persistence: null,
    title: null,
    cwd: "/repo/worktree",
    model: null,
    parentAgentId: null,
    labels: {},
    requiresAttention: false,
    attentionReason: null,
    attentionTimestamp: null,
    ...rest,
    activeTurn: rest.activeTurn ?? null,
  };
}

describe("shouldClearAgentAttention", () => {
  it("returns true only when the agent is connected and requires attention", () => {
    expect(
      shouldClearAgentAttention({
        agentId: "agent-1",
        isConnected: true,
        requiresAttention: true,
        attentionReason: "finished",
      }),
    ).toBe(true);
  });

  it("returns false when the app is disconnected", () => {
    expect(
      shouldClearAgentAttention({
        agentId: "agent-1",
        isConnected: false,
        requiresAttention: true,
        attentionReason: "finished",
      }),
    ).toBe(false);
  });

  it("returns false when attention is already clear", () => {
    expect(
      shouldClearAgentAttention({
        agentId: "agent-1",
        isConnected: true,
        requiresAttention: false,
        attentionReason: null,
      }),
    ).toBe(false);
  });

  it("returns false for empty agent ids", () => {
    expect(
      shouldClearAgentAttention({
        agentId: "",
        isConnected: true,
        requiresAttention: true,
        attentionReason: "finished",
      }),
    ).toBe(false);
  });

  it("returns false for permission-shaped attention", () => {
    expect(
      shouldClearAgentAttention({
        agentId: "agent-1",
        isConnected: true,
        requiresAttention: true,
        attentionReason: "permission",
      }),
    ).toBe(false);
  });
});

describe("resolveAutoReadDelayMs", () => {
  const base = {
    mode: "automatic" as const,
    delaySeconds: 5,
    isActivelyViewed: true,
    isUnreadHeld: false,
  };

  it("waits the read delay while the agent is in view", () => {
    expect(resolveAutoReadDelayMs(base)).toBe(5000);
  });

  it("marks read at once with a zero delay", () => {
    expect(resolveAutoReadDelayMs({ ...base, delaySeconds: 0 })).toBe(0);
  });

  it("never marks read in manual mode", () => {
    expect(resolveAutoReadDelayMs({ ...base, mode: "manual" })).toBeNull();
  });

  it("does not mark read when the agent is out of view", () => {
    expect(resolveAutoReadDelayMs({ ...base, isActivelyViewed: false })).toBeNull();
  });

  it("does not undo a mark-as-unread made while the agent was in view", () => {
    expect(resolveAutoReadDelayMs({ ...base, isUnreadHeld: true })).toBeNull();
  });
});

describe("pickAttentionAgent", () => {
  it("returns null for empty input", () => {
    expect(pickAttentionAgent([])).toBeNull();
  });

  it("returns null when no agent requires attention", () => {
    expect(
      pickAttentionAgent([
        createAgent({ id: "agent-1", requiresAttention: false, attentionReason: "permission" }),
        createAgent({ id: "agent-2", requiresAttention: false, attentionReason: null }),
      ]),
    ).toBeNull();
  });

  it("returns the single permission agent", () => {
    expect(
      pickAttentionAgent([
        createAgent({
          id: "agent-1",
          requiresAttention: true,
          attentionReason: "permission",
          attentionTimestamp: new Date("2026-01-03T00:00:00.000Z"),
        }),
      ]),
    ).toBe("agent-1");
  });

  it("prioritizes permission over error over finished", () => {
    expect(
      pickAttentionAgent([
        createAgent({
          id: "finished-agent",
          requiresAttention: true,
          attentionReason: "finished",
          attentionTimestamp: new Date("2026-01-01T00:00:00.000Z"),
        }),
        createAgent({
          id: "error-agent",
          requiresAttention: true,
          attentionReason: "error",
          attentionTimestamp: new Date("2026-01-02T00:00:00.000Z"),
        }),
        createAgent({
          id: "permission-agent",
          requiresAttention: true,
          attentionReason: "permission",
          attentionTimestamp: new Date("2026-01-03T00:00:00.000Z"),
        }),
      ]),
    ).toBe("permission-agent");
  });

  it("breaks ties by oldest attention timestamp", () => {
    expect(
      pickAttentionAgent([
        createAgent({
          id: "newer-permission-agent",
          requiresAttention: true,
          attentionReason: "permission",
          attentionTimestamp: new Date("2026-01-03T00:00:00.000Z"),
        }),
        createAgent({
          id: "older-permission-agent",
          requiresAttention: true,
          attentionReason: "permission",
          attentionTimestamp: new Date("2026-01-01T00:00:00.000Z"),
        }),
      ]),
    ).toBe("older-permission-agent");
  });

  it("ignores subagents even when they require attention", () => {
    expect(
      pickAttentionAgent([
        createAgent({
          id: "subagent",
          parentAgentId: "parent-agent",
          requiresAttention: true,
          attentionReason: "permission",
          attentionTimestamp: new Date("2026-01-01T00:00:00.000Z"),
        }),
        createAgent({
          id: "top-level-agent",
          requiresAttention: true,
          attentionReason: "finished",
          attentionTimestamp: new Date("2026-01-02T00:00:00.000Z"),
        }),
      ]),
    ).toBe("top-level-agent");
  });

  it("returns null when only subagents require attention", () => {
    expect(
      pickAttentionAgent([
        createAgent({
          id: "subagent",
          parentAgentId: "parent-agent",
          requiresAttention: true,
          attentionReason: "permission",
          attentionTimestamp: new Date("2026-01-01T00:00:00.000Z"),
        }),
      ]),
    ).toBeNull();
  });

  it("ignores agents with requiresAttention true but null reason", () => {
    expect(
      pickAttentionAgent([
        createAgent({
          id: "ignored-agent",
          requiresAttention: true,
          attentionReason: null,
          attentionTimestamp: new Date("2026-01-01T00:00:00.000Z"),
        }),
        createAgent({
          id: "error-agent",
          requiresAttention: true,
          attentionReason: "error",
          attentionTimestamp: new Date("2026-01-02T00:00:00.000Z"),
        }),
      ]),
    ).toBe("error-agent");
  });
});

describe("read actions", () => {
  it("marks read only an agent waiting for review, not one waiting for an answer", () => {
    expect(
      canMarkAgentRead(
        createAgent({
          id: "a",
          requiresAttention: true,
          attentionReason: "finished",
        }),
      ),
    ).toBe(true);
    expect(
      canMarkAgentRead(
        createAgent({
          id: "a",
          requiresAttention: true,
          attentionReason: "permission",
        }),
      ),
    ).toBe(false);
    expect(canMarkAgentRead(createAgent({ id: "a" }))).toBe(false);
  });

  it("marks unread only a settled, read, unarchived agent", () => {
    expect(canMarkAgentUnread(createAgent({ id: "a" }))).toBe(true);
    expect(canMarkAgentUnread(createAgent({ id: "a", status: "closed" }))).toBe(true);
    expect(canMarkAgentUnread(createAgent({ id: "a", status: "running" }))).toBe(false);
    expect(canMarkAgentUnread(createAgent({ id: "a", status: "error" }))).toBe(false);
    expect(
      canMarkAgentUnread(createAgent({ id: "a", archivedAt: new Date("2026-01-02T00:00:00Z") })),
    ).toBe(false);
    expect(
      canMarkAgentUnread(
        createAgent({
          id: "a",
          requiresAttention: true,
          attentionReason: "finished",
        }),
      ),
    ).toBe(false);
  });

  it("puts back the session's most recently active top-level agent", () => {
    const older = createAgent({
      id: "older",
      workspaceId: "ws",
      lastActivityAt: new Date("2026-01-01T00:00:00Z"),
    });
    const newer = createAgent({
      id: "newer",
      workspaceId: "ws",
      lastActivityAt: new Date("2026-01-02T00:00:00Z"),
    });
    const child = createAgent({
      id: "child",
      workspaceId: "ws",
      parentAgentId: "newer",
      lastActivityAt: new Date("2026-01-03T00:00:00Z"),
    });
    const elsewhere = createAgent({
      id: "elsewhere",
      workspaceId: "other",
      lastActivityAt: new Date("2026-01-04T00:00:00Z"),
    });
    expect(pickWorkspaceUnreadAgentId([older, newer, child, elsewhere], "ws")).toBe("newer");
  });

  it("treats a subagent whose parent lives in another session as that session's own", () => {
    const delegated = createAgent({
      id: "delegated",
      workspaceId: "ws",
      parentAgentId: "parent",
    });
    const parent = createAgent({ id: "parent", workspaceId: "other" });
    expect(pickWorkspaceUnreadAgentId([parent, delegated], "ws")).toBe("delegated");
  });

  it("finds nothing to mark unread in a session with no settled agent", () => {
    const running = createAgent({
      id: "running",
      workspaceId: "ws",
      status: "running",
    });
    expect(pickWorkspaceUnreadAgentId([running], "ws")).toBeNull();
  });
});

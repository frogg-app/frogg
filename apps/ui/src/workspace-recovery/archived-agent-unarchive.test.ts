import { describe, expect, it, vi } from "vitest";
import {
  resolveArchivedAgentUnarchivePlan,
  runArchivedAgentUnarchive,
} from "./archived-agent-unarchive";

const base = { workspaceId: "ws-1", supportsRecovery: true };

describe("resolveArchivedAgentUnarchivePlan", () => {
  it("brings back an archived session first, with the screen's action", () => {
    for (const action of ["restore", "unarchive"] as const) {
      expect(
        resolveArchivedAgentUnarchivePlan({
          ...base,
          inspection: {
            error: null,
            data: {
              kind: "recoverable",
              workspaceId: "ws-1",
              workspaceName: "feature",
              action,
              branch: "feature",
            },
          },
        }),
      ).toEqual({ kind: "session", action });
    }
  });

  it("unarchives only the conversation when its session is still active", () => {
    expect(
      resolveArchivedAgentUnarchivePlan({
        ...base,
        inspection: {
          error: null,
          data: {
            kind: "unavailable",
            workspaceId: "ws-1",
            reason: "workspace_not_archived",
            message: "not archived",
          },
        },
      }),
    ).toEqual({ kind: "conversation" });
  });

  it("gives the host's reason when the session cannot come back, and waits for the check", () => {
    expect(
      resolveArchivedAgentUnarchivePlan({
        ...base,
        inspection: {
          error: null,
          data: {
            kind: "unavailable",
            workspaceId: "ws-1",
            reason: "worktree_branch_missing",
            message: "The worktree branch is gone.",
          },
        },
      }),
    ).toEqual({ kind: "unavailable", message: "The worktree branch is gone." });
    expect(
      resolveArchivedAgentUnarchivePlan({ ...base, inspection: { error: null, data: undefined } }),
    ).toEqual({ kind: "checking" });
    expect(
      resolveArchivedAgentUnarchivePlan({
        ...base,
        inspection: { error: "offline", data: undefined },
      }),
    ).toEqual({ kind: "unavailable", message: "offline" });
  });

  it("falls back to the conversation alone without a session or recovery support", () => {
    const inspection = { error: null, data: undefined };
    expect(resolveArchivedAgentUnarchivePlan({ ...base, workspaceId: null, inspection })).toEqual({
      kind: "conversation",
    });
    expect(
      resolveArchivedAgentUnarchivePlan({ ...base, supportsRecovery: false, inspection }),
    ).toEqual({ kind: "conversation" });
  });
});

describe("runArchivedAgentUnarchive", () => {
  it("restores the session before the conversation, then refreshes the lists", async () => {
    const calls: string[] = [];
    const client = {
      restoreWorkspace: vi.fn(async () => calls.push("workspace")),
      refreshAgent: vi.fn(async () => calls.push("agent")),
    };
    await runArchivedAgentUnarchive({
      client,
      plan: { kind: "session", action: "restore" },
      workspaceId: "ws-1",
      agentId: "a-1",
      refresh: async () => {
        calls.push("refresh");
      },
    });
    expect(calls).toEqual(["workspace", "agent", "refresh"]);
  });

  it("refreshes nothing when the unarchive fails, the row is still archived", async () => {
    const refresh = vi.fn(async () => undefined);
    const client = {
      restoreWorkspace: vi.fn(async () => {
        throw new Error("branch gone");
      }),
      refreshAgent: vi.fn(async () => undefined),
    };
    await expect(
      runArchivedAgentUnarchive({
        client,
        plan: { kind: "session", action: "restore" },
        workspaceId: "ws-1",
        agentId: "a-1",
        refresh,
      }),
    ).rejects.toThrow("branch gone");
    expect(client.refreshAgent).not.toHaveBeenCalled();
    expect(refresh).not.toHaveBeenCalled();
  });

  it("touches only the conversation when its session is active", async () => {
    const client = { restoreWorkspace: vi.fn(), refreshAgent: vi.fn(async () => undefined) };
    await runArchivedAgentUnarchive({
      client,
      plan: { kind: "conversation" },
      workspaceId: "ws-1",
      agentId: "a-1",
      refresh: async () => undefined,
    });
    expect(client.restoreWorkspace).not.toHaveBeenCalled();
    expect(client.refreshAgent).toHaveBeenCalledWith("a-1");
  });
});

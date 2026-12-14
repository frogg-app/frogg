import { beforeEach, describe, expect, it, vi } from "vitest";

import { WorktreesAtRiskError } from "@frogg/client/internal/daemon-client";

import { runDeleteCommand } from "./delete.js";

const agent = {
  id: "11111111-1111-4111-8111-111111111111",
  status: "running",
  archivedAt: null,
  cwd: "/tmp/project",
};
const child = {
  id: "22222222-2222-4222-8222-222222222222",
  status: "idle",
  archivedAt: null,
  cwd: "/tmp/project",
};
let features: { agentDelete?: boolean } = { agentDelete: true };
let listed = [agent];
const stored = new Set<string>();
const cancelAgent = vi.fn(async () => {
  throw new Error("active run cancellation was not acknowledged");
});
const deleteAgent = vi.fn(
  async (
    _id: string,
    _options?: { forceWorktrees?: boolean; deleteBranches?: boolean },
  ): Promise<{ gaps: string[] }> => ({
    gaps: [],
  }),
);
const fetchAgent = vi.fn(async ({ agentId }: { agentId: string }) =>
  stored.has(agentId) ? { agent: listed.find((entry) => entry.id === agentId)! } : null,
);
const fetchAgents = vi.fn(async () => ({ entries: listed.map((entry) => ({ agent: entry })) }));
const close = vi.fn(async () => undefined);

vi.mock("../../utils/client.js", () => ({
  connectToDaemon: vi.fn(async () => ({
    getLastServerInfoMessage: () => ({ features }),
    fetchAgents,
    fetchAgent,
    cancelAgent,
    deleteAgent,
    close,
  })),
  getDaemonHost: vi.fn(() => "ws://127.0.0.1:9999"),
}));

beforeEach(() => {
  vi.clearAllMocks();
  features = { agentDelete: true };
  listed = [agent];
  stored.clear();
  stored.add(agent.id);
  vi.spyOn(console, "error").mockImplementation(() => {});
});

describe("runDeleteCommand", () => {
  it("force-deletes a running agent when graceful cancellation is refused", async () => {
    const result = await runDeleteCommand(agent.id, {}, {} as never);

    expect(cancelAgent).toHaveBeenCalledWith(agent.id);
    expect(deleteAgent).toHaveBeenCalledWith(agent.id, {
      forceWorktrees: false,
      deleteBranches: false,
    });
    expect(result.data).toEqual({ deletedCount: 1, agentIds: [agent.id], gaps: [] });
  });

  it("reports what the delete left behind", async () => {
    deleteAgent.mockResolvedValueOnce({ gaps: ["The worktree /wt/a was kept."] });

    const result = await runDeleteCommand(agent.id, {}, {} as never);

    expect(result.data.gaps).toEqual(["1111111: The worktree /wt/a was kept."]);
    expect(console.error).toHaveBeenCalledWith("Warning: 1111111: The worktree /wt/a was kept.");
  });

  it("fails when the daemon refuses to delete the agent", async () => {
    deleteAgent.mockRejectedValueOnce(new Error('"pi" conversations cannot be deleted.'));

    await expect(runDeleteCommand(agent.id, {}, {} as never)).rejects.toMatchObject({
      code: "DELETE_AGENT_FAILED",
      message: 'Failed to delete agent 1111111: "pi" conversations cannot be deleted.',
    });
  });

  it("fails, naming the flag, when worktrees hold work and it was not given", async () => {
    deleteAgent.mockRejectedValueOnce(
      new WorktreesAtRiskError("Nothing was deleted: /wt/a (uncommitted changes).", []),
    );

    await expect(runDeleteCommand(agent.id, {}, {} as never)).rejects.toMatchObject({
      code: "WORKTREES_AT_RISK",
      message: "Failed to delete agent 1111111: Nothing was deleted: /wt/a (uncommitted changes).",
      details: "Rerun with --force-worktrees to delete those worktrees and the work in them too.",
    });
  });

  it("confirms losing the worktrees' work with --force-worktrees", async () => {
    await runDeleteCommand(agent.id, { forceWorktrees: true, deleteBranches: false }, {} as never);

    expect(deleteAgent).toHaveBeenCalledWith(agent.id, {
      forceWorktrees: true,
      deleteBranches: false,
    });
  });

  it("deletes the removed worktrees' branches with --delete-branches", async () => {
    deleteAgent.mockResolvedValueOnce({
      gaps: ["Branch fix was kept: session ws-2 still uses it."],
    });

    const result = await runDeleteCommand(agent.id, { deleteBranches: true }, {} as never);

    expect(deleteAgent).toHaveBeenCalledWith(agent.id, {
      forceWorktrees: false,
      deleteBranches: true,
    });
    expect(result.data.gaps).toEqual(["1111111: Branch fix was kept: session ws-2 still uses it."]);
  });

  it("refuses a host without the full delete instead of dropping only its record", async () => {
    features = {};

    await expect(runDeleteCommand(agent.id, {}, {} as never)).rejects.toMatchObject({
      code: "DAEMON_UPDATE_REQUIRED",
    });
    expect(deleteAgent).not.toHaveBeenCalled();
  });

  it("counts a child its parent's delete already took as deleted", async () => {
    listed = [agent, child];
    stored.add(child.id);
    deleteAgent.mockImplementation(async (id) => {
      if (!stored.has(id)) throw new Error(`Agent ${id} has no stored record to delete.`);
      stored.delete(id);
      if (id === agent.id) stored.delete(child.id);
      return { gaps: [] };
    });

    const result = await runDeleteCommand(undefined, { all: true }, {} as never);

    expect(result.data.agentIds).toEqual([agent.id, child.id]);
    expect(console.error).not.toHaveBeenCalled();
  });
});

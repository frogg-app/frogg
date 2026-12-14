import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  applyAgentWorktree,
  resolveAgentWorktreeRequest,
  type AgentWorktreeClient,
  type AgentWorktreeRequest,
} from "./worktree.js";

function fakeClient(options: { supported?: boolean; error?: string } = {}) {
  const calls: Array<{ mode: string; request: AgentWorktreeRequest }> = [];
  const client: AgentWorktreeClient = {
    getLastServerInfoMessage: () => ({
      features: { agentSessionData: options.supported ?? true },
    }),
    registerAgentWorktree: async (request) => {
      calls.push({ mode: "register", request });
      return options.error
        ? { requestId: "r", agentId: null, worktree: null, error: options.error }
        : {
            requestId: "r",
            agentId: "agent-1",
            worktree: {
              path: request.path,
              branch: "worktree-x",
              repoRoot: "/repo",
              createdAt: "2026-11-17T00:00:00.000Z",
            },
            error: null,
          };
    },
    unregisterAgentWorktree: async (request) => {
      calls.push({ mode: "unregister", request });
      return { requestId: "r", agentId: "agent-1", removed: false, error: null };
    },
  };
  return { client, calls };
}

describe("resolveAgentWorktreeRequest", () => {
  it("takes the agent from the environment and resolves the path", () => {
    expect(
      resolveAgentWorktreeRequest({ path: "rel/wt" }, { FROGG_AGENT_ID: " agent-1 " }),
    ).toEqual({ path: path.resolve("rel/wt"), agentId: "agent-1" });
  });

  it("falls back to the provider session when no agent id is set", () => {
    expect(resolveAgentWorktreeRequest({ path: "/wt", providerSession: "s-1" }, {})).toEqual({
      path: "/wt",
      providerSessionId: "s-1",
    });
  });

  it("refuses when nothing names the agent", () => {
    expect(() => resolveAgentWorktreeRequest({ path: "/wt" }, {})).toThrow(
      expect.objectContaining({ code: "MISSING_ARGUMENT" }),
    );
  });
});

describe("applyAgentWorktree", () => {
  it("registers and reports the branch", async () => {
    const { client, calls } = fakeClient();
    await expect(
      applyAgentWorktree(client, "register", { path: "/wt", agentId: "agent-1" }),
    ).resolves.toEqual({
      agentId: "agent-1",
      path: "/wt",
      status: "registered",
      branch: "worktree-x",
    });
    expect(calls).toEqual([{ mode: "register", request: { path: "/wt", agentId: "agent-1" } }]);
  });

  it("reports an unregister of a path that was not registered", async () => {
    const { client } = fakeClient();
    await expect(
      applyAgentWorktree(client, "unregister", { path: "/wt", providerSessionId: "s-1" }),
    ).resolves.toMatchObject({ status: "not-registered" });
  });

  it("surfaces the daemon's error", async () => {
    const { client } = fakeClient({ error: "No agent agent-9 on this daemon." });
    await expect(
      applyAgentWorktree(client, "register", { path: "/wt", agentId: "agent-9" }),
    ).rejects.toMatchObject({
      code: "WORKTREE_REGISTER_FAILED",
      message: "No agent agent-9 on this daemon.",
    });
  });

  it("requires a daemon that advertises session data", async () => {
    const { client, calls } = fakeClient({ supported: false });
    await expect(
      applyAgentWorktree(client, "register", { path: "/wt", agentId: "agent-1" }),
    ).rejects.toMatchObject({ code: "DAEMON_UPDATE_REQUIRED" });
    expect(calls).toEqual([]);
  });
});

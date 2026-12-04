import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  resolveExistingRunWorkspace,
  resolveRunCallerAgentId,
  resolveRunCallerOnDaemon,
  runRunCommand,
  type AgentRunOptions,
} from "./run";

describe("managed agent caller context", () => {
  it("propagates a trimmed FROGG_AGENT_ID", () => {
    expect(resolveRunCallerAgentId({ FROGG_AGENT_ID: "  parent-agent  " })).toBe("parent-agent");
  });

  it("omits blank caller ids", () => {
    expect(resolveRunCallerAgentId({ FROGG_AGENT_ID: "   " })).toBeUndefined();
  });
});

describe("caller agent on the target daemon", () => {
  beforeEach(() => {
    vi.spyOn(console, "error").mockImplementation(() => {});
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("keeps the caller when the target daemon knows it", async () => {
    const fetchAgent = vi.fn().mockResolvedValue({ agent: { id: "parent-agent" }, project: null });

    await expect(resolveRunCallerOnDaemon({ fetchAgent }, "parent-agent")).resolves.toBe(
      "parent-agent",
    );
    expect(fetchAgent).toHaveBeenCalledWith({ agentId: "parent-agent" });
  });

  it("drops a caller that lives on another daemon", async () => {
    const fetchAgent = vi.fn().mockRejectedValue(new Error("Agent not found: parent-agent"));

    await expect(resolveRunCallerOnDaemon({ fetchAgent }, "parent-agent")).resolves.toBeUndefined();
    expect(console.error).toHaveBeenCalledWith(expect.stringContaining("top-level agent"));
  });

  it("drops a caller that only matches a different agent", async () => {
    const fetchAgent = vi.fn().mockResolvedValue({ agent: { id: "other-agent" }, project: null });

    await expect(resolveRunCallerOnDaemon({ fetchAgent }, "parent-agent")).resolves.toBeUndefined();
  });

  it("surfaces transport failures instead of silently dropping the caller", async () => {
    const fetchAgent = vi.fn().mockRejectedValue(new Error("socket closed"));

    await expect(resolveRunCallerOnDaemon({ fetchAgent }, "parent-agent")).rejects.toThrow(
      "socket closed",
    );
  });

  it("skips the lookup outside an agent", async () => {
    const fetchAgent = vi.fn();

    await expect(resolveRunCallerOnDaemon({ fetchAgent }, undefined)).resolves.toBeUndefined();
    expect(fetchAgent).not.toHaveBeenCalled();
  });
});

describe("existing run workspace resolution", () => {
  it("queries the daemon for an exact workspace id and uses its directory", async () => {
    const fetchWorkspaces = vi.fn().mockResolvedValue({
      entries: [{ id: "workspace-2", workspaceDirectory: "/workspace/two" }],
      pageInfo: { nextCursor: null },
    });

    await expect(resolveExistingRunWorkspace({ fetchWorkspaces }, "workspace-2")).resolves.toEqual({
      id: "workspace-2",
      cwd: "/workspace/two",
    });
    expect(fetchWorkspaces).toHaveBeenCalledWith({
      filter: { query: "workspace-2" },
      page: { limit: 200 },
    });
  });

  it("rejects a workspace id absent from daemon state", async () => {
    const fetchWorkspaces = vi.fn().mockResolvedValue({
      entries: [],
      pageInfo: { nextCursor: null },
    });

    await expect(resolveExistingRunWorkspace({ fetchWorkspaces }, "missing")).rejects.toMatchObject(
      {
        code: "WORKSPACE_NOT_FOUND",
        message: "Workspace not found: missing",
      },
    );
  });
});

// validateRunOptions runs before the CLI ever connects to a daemon, so these
// invalid combinations reject without one running.
describe("runRunCommand option validation", () => {
  const originalWorkspaceId = process.env.FROGG_WORKSPACE_ID;

  beforeEach(() => {
    delete process.env.FROGG_WORKSPACE_ID;
  });

  afterEach(() => {
    if (originalWorkspaceId === undefined) {
      delete process.env.FROGG_WORKSPACE_ID;
    } else {
      process.env.FROGG_WORKSPACE_ID = originalWorkspaceId;
    }
  });

  async function expectInvalidOptions(options: AgentRunOptions, messageMatch: RegExp) {
    await expect(runRunCommand("do something", options, {} as never)).rejects.toMatchObject({
      code: "INVALID_OPTIONS",
      message: expect.stringMatching(messageMatch),
    });
  }

  it("rejects --new-workspace combined with --workspace", async () => {
    await expectInvalidOptions(
      { newWorkspace: "worktree", workspace: "ws-1" },
      /--new-workspace and --workspace cannot be combined/,
    );
  });

  it("allows explicit worktree workspace creation through validation", async () => {
    // Explicit workspace creation with no --workspace
    // must clear validation. It still fails later (provider resolution), which
    // is enough to prove the new guard did not reject it.
    await expect(
      runRunCommand("do something", { newWorkspace: "worktree", provider: undefined }, {} as never),
    ).rejects.not.toMatchObject({ code: "INVALID_OPTIONS" });
  });

  it("rejects unknown new workspace kinds", async () => {
    await expectInvalidOptions({ newWorkspace: "container" }, /Unsupported new workspace kind/);
  });

  it("rejects two workspace creation flags", async () => {
    await expectInvalidOptions(
      { newWorkspace: "local", worktree: "legacy-slug" },
      /--new-workspace and --worktree cannot be combined/,
    );
  });

  it("rejects an unknown worktree creation mode before connecting", async () => {
    await expectInvalidOptions(
      { newWorkspace: "worktree", worktreeMode: "container" },
      /Unsupported worktree mode/,
    );
  });
});

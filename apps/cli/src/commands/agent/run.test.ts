import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  findWorkspaceForPath,
  resolveCallerProviderModel,
  resolveRunWorkspace,
  resolveExistingRunWorkspace,
  resolveRunCallerAgentId,
  runRunCommand,
  validateForkOptions,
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

describe("--fork-from option guard", () => {
  it("accepts settings a fork may change", () => {
    expect(() =>
      validateForkOptions("review this", {
        forkFrom: "base",
        title: "t",
        mode: "plan",
        label: ["k=v"],
        env: ["K=V"],
      } as AgentRunOptions),
    ).not.toThrow();
  });

  it("refuses settings that would break the source's cache or session", () => {
    expect(() =>
      validateForkOptions("review this", {
        forkFrom: "base",
        model: "other",
        workspace: "w_1",
      } as AgentRunOptions),
    ).toThrow(
      expect.objectContaining({
        message: "--fork-from cannot be combined with --model, --workspace",
      }),
    );
  });

  it("requires a prompt", () => {
    expect(() => validateForkOptions(" ", { forkFrom: "base" } as AgentRunOptions)).toThrow(
      expect.objectContaining({ code: "MISSING_PROMPT" }),
    );
  });
});

describe("provider for a run inside an agent", () => {
  const fetchAgent = vi.fn(async (id: string) =>
    id === "caller-agent" ? { agent: { provider: "claude" } } : null,
  );

  it("takes the caller's provider when --provider is not given", async () => {
    await expect(
      resolveCallerProviderModel({ fetchAgent } as never, {}, "caller-agent"),
    ).resolves.toEqual({ provider: "claude", model: undefined });
  });

  it("keeps an explicit --model with the caller's provider", async () => {
    await expect(
      resolveCallerProviderModel(
        { fetchAgent } as never,
        { model: "claude-sonnet-5-5" },
        "caller-agent",
      ),
    ).resolves.toEqual({ provider: "claude", model: "claude-sonnet-5-5" });
  });

  it("still requires --provider without a caller", async () => {
    await expect(
      resolveCallerProviderModel({ fetchAgent } as never, {}, undefined),
    ).rejects.toMatchObject({
      code: "MISSING_PROVIDER",
    });
  });

  it("fails when the caller is unknown to the daemon", async () => {
    await expect(
      resolveCallerProviderModel({ fetchAgent } as never, {}, "gone"),
    ).rejects.toMatchObject({ code: "AGENT_NOT_FOUND" });
  });
});

// Inside an agent, an explicit --cwd picks the workspace holding that path instead of the
// caller's; without --cwd the daemon still uses the caller's workspace.
describe("agent run --cwd inside an agent", () => {
  const workspaces = [
    { id: "ws-caller", workspaceDirectory: "/repos/caller" },
    { id: "ws-other", workspaceDirectory: "/repos/other" },
    { id: "ws-other-wt", workspaceDirectory: "/repos/other/.worktrees/fix" },
    { id: "ws-chat", workspaceDirectory: "/repos/chat", chat: true },
  ];
  const client = {
    fetchWorkspaces: vi.fn(async () => ({ entries: workspaces, pageInfo: { nextCursor: null } })),
    listProjects: vi.fn(async () => ({
      projects: [
        { projectId: "p-other", projectRootPath: "/repos/other" },
        { projectId: "p-bmc", projectRootPath: "/repos/bmc" },
      ],
    })),
    createWorkspace: vi.fn(async ({ source }: { source: { path?: string; cwd?: string } }) => ({
      workspace: {
        id: "wks_3327b33e-0000-4000-8000-000000000000",
        workspaceDirectory: source.path ?? source.cwd,
      },
    })),
  };
  const run = (options: AgentRunOptions, cwd: string) =>
    resolveRunWorkspace(client as never, options, cwd, "caller-agent");

  beforeEach(() => {
    vi.spyOn(console, "error").mockImplementation(() => {});
  });

  it("runs in another project's workspace", async () => {
    await expect(run({ cwd: "/repos/other" }, "/repos/other")).resolves.toEqual({
      id: "ws-other",
      cwd: "/repos/other",
    });
  });

  it("picks the deepest workspace, so a worktree beats its checkout", async () => {
    await expect(
      run({ cwd: "/repos/other/.worktrees/fix/src" }, "/repos/other/.worktrees/fix/src"),
    ).resolves.toEqual({ id: "ws-other-wt", cwd: "/repos/other/.worktrees/fix" });
  });

  it("still works inside the caller's own project", async () => {
    await expect(run({ cwd: "/repos/caller" }, "/repos/caller")).resolves.toEqual({
      id: "ws-caller",
      cwd: "/repos/caller",
    });
  });

  it("fails clearly for a path in no known project", async () => {
    await expect(run({ cwd: "/elsewhere" }, "/elsewhere")).rejects.toMatchObject({
      code: "WORKSPACE_NOT_FOUND",
      message: "--cwd /elsewhere is not in a known project",
      details: expect.stringContaining("--new-workspace"),
    });
    expect(findWorkspaceForPath(workspaces, "/repos/chat")).toBeNull();
    expect(findWorkspaceForPath(workspaces, "/repos/other-sibling")).toBeNull();
  });

  it("creates a local workspace for a known project that has none yet", async () => {
    client.createWorkspace.mockClear();
    await expect(run({ cwd: "/repos/bmc/src" }, "/repos/bmc/src")).resolves.toEqual({
      id: "wks_3327b33e-0000-4000-8000-000000000000",
      cwd: "/repos/bmc",
    });
    expect(client.createWorkspace).toHaveBeenCalledTimes(1);
    expect(client.createWorkspace.mock.calls[0]![0].source).toMatchObject({ path: "/repos/bmc" });
  });

  it("does not create a workspace when one already holds the path", async () => {
    client.createWorkspace.mockClear();
    await run({ cwd: "/repos/other" }, "/repos/other");
    expect(client.createWorkspace).not.toHaveBeenCalled();
  });

  it("prints the w_ short workspace ID, not the internal one", async () => {
    const log = vi.mocked(console.error);
    log.mockClear();
    await run({ cwd: "/repos/bmc" }, "/repos/bmc");
    const line = String(log.mock.calls.at(-1)?.[0]);
    expect(line).toMatch(/^Using workspace w_\S+ for --cwd \/repos\/bmc$/);
    expect(line).not.toContain("wks_");
  });

  it("keeps the caller's workspace without --cwd", async () => {
    client.fetchWorkspaces.mockClear();
    await expect(run({}, "/repos/anything")).resolves.toEqual({ cwd: "/repos/anything" });
    expect(client.fetchWorkspaces).not.toHaveBeenCalled();
  });
});

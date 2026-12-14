import { describe, expect, it } from "vitest";
import { AGENT_GROUP_LABEL, PARENT_AGENT_ID_LABEL } from "@frogg/protocol/agent-labels";
import { resolveCreateAgentIntent } from "./intent.js";

describe("resolveCreateAgentIntent", () => {
  it("keeps caller parentage when an explicit workspace changes placement", async () => {
    const intent = await resolveCreateAgentIntent({
      explicitWorkspaceId: "workspace-isolated",
      caller: { id: "parent-agent", cwd: "/parent", workspaceId: "workspace-parent" },
      labels: { purpose: "review" },
      resolveWorkspace: async (workspaceId) => ({ workspaceId, cwd: "/isolated" }),
      createWorkspace: async () => ({ workspaceId: "workspace-created", cwd: "/created" }),
    });

    expect(intent).toEqual({
      workspaceId: "workspace-isolated",
      cwd: "/isolated",
      parentAgentId: "parent-agent",
      labels: {
        purpose: "review",
        [PARENT_AGENT_ID_LABEL]: "parent-agent",
      },
    });
  });

  it("defaults an agent caller to its workspace without creating one", async () => {
    let createCount = 0;
    const intent = await resolveCreateAgentIntent({
      caller: { id: "parent-agent", cwd: "/parent", workspaceId: "workspace-parent" },
      resolveWorkspace: async (workspaceId) => ({ workspaceId, cwd: "/unused" }),
      createWorkspace: async () => {
        createCount += 1;
        return { workspaceId: "workspace-created", cwd: "/created" };
      },
    });

    expect(intent.workspaceId).toBe("workspace-parent");
    expect(intent.cwd).toBe("/parent");
    expect(intent.parentAgentId).toBe("parent-agent");
    expect(createCount).toBe(0);
  });

  it("creates a workspace for a human caller with no workspace context", async () => {
    const intent = await resolveCreateAgentIntent({
      caller: null,
      resolveWorkspace: async (workspaceId) => ({ workspaceId, cwd: "/unused" }),
      createWorkspace: async () => ({ workspaceId: "workspace-created", cwd: "/created" }),
    });

    expect(intent).toEqual({
      workspaceId: "workspace-created",
      cwd: "/created",
      parentAgentId: null,
      labels: {},
    });
  });

  it("keeps legacy detached creation independent", async () => {
    const intent = await resolveCreateAgentIntent({
      caller: { id: "parent-agent", cwd: "/parent", workspaceId: "workspace-parent" },
      labels: { [PARENT_AGENT_ID_LABEL]: "spoofed-parent" },
      legacyDetached: true,
      resolveWorkspace: async (workspaceId) => ({ workspaceId, cwd: "/unused" }),
      createWorkspace: async () => ({ workspaceId: "workspace-created", cwd: "/created" }),
    });

    expect(intent).toEqual({
      workspaceId: "workspace-parent",
      cwd: "/parent",
      parentAgentId: null,
      labels: {},
    });
  });

  it("stores a normalized group label beside the caller parent", async () => {
    const intent = await resolveCreateAgentIntent({
      caller: { id: "parent-agent", cwd: "/parent", workspaceId: "workspace-parent" },
      group: "  scaffold   reviewers ",
      resolveWorkspace: async (workspaceId) => ({ workspaceId, cwd: "/unused" }),
      createWorkspace: async () => ({ workspaceId: "workspace-created", cwd: "/created" }),
    });

    expect(intent.labels).toEqual({
      [PARENT_AGENT_ID_LABEL]: "parent-agent",
      [AGENT_GROUP_LABEL]: "scaffold reviewers",
    });
  });

  it("keeps a detached run's group but not its parent", async () => {
    const intent = await resolveCreateAgentIntent({
      caller: { id: "parent-agent", cwd: "/parent", workspaceId: "workspace-parent" },
      legacyDetached: true,
      group: "scaffold",
      resolveWorkspace: async (workspaceId) => ({ workspaceId, cwd: "/unused" }),
      createWorkspace: async () => ({ workspaceId: "workspace-created", cwd: "/created" }),
    });

    expect(intent.workspaceId).toBe("workspace-parent");
    expect(intent.parentAgentId).toBeNull();
    expect(intent.labels).toEqual({ [AGENT_GROUP_LABEL]: "scaffold" });
  });

  it("rejects an over-long group before placing the agent", async () => {
    let createCount = 0;
    await expect(
      resolveCreateAgentIntent({
        caller: null,
        group: "x".repeat(65),
        resolveWorkspace: async (workspaceId) => ({ workspaceId, cwd: "/unused" }),
        createWorkspace: async () => {
          createCount += 1;
          return { workspaceId: "workspace-created", cwd: "/created" };
        },
      }),
    ).rejects.toThrow(/at most 64/);
    expect(createCount).toBe(0);
  });
});

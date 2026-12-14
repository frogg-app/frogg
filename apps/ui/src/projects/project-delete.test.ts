import { describe, expect, it, vi } from "vitest";
import type {
  ProjectDeleteInspectPayload,
  ProjectDeletePayload,
} from "@frogg/client/internal/daemon-client";
import type { ConfirmDialogInput } from "@/utils/confirm-dialog";
import {
  aggregateProjectDeleteInspects,
  buildProjectDeleteDialog,
  describeProjectDeleteOutcome,
  requestProjectDelete,
  type ProjectDeleteFlowDeps,
} from "./project-delete";

function inspectPayload(
  overrides: Partial<ProjectDeleteInspectPayload> = {},
): ProjectDeleteInspectPayload {
  return {
    requestId: "r-1",
    projectId: "p-1",
    sessionCount: 2,
    conversationCount: 5,
    importedConversationCount: 0,
    uploadCount: 0,
    atRiskWorktreeCount: 0,
    undeletableAgents: [],
    error: null,
    ...overrides,
  };
}

function deletePayload(overrides: Partial<ProjectDeletePayload> = {}): ProjectDeletePayload {
  return {
    requestId: "r-2",
    projectId: "p-1",
    deletedWorkspaceIds: ["ws-1", "ws-2"],
    failedWorkspaceId: null,
    projectDeleted: true,
    error: null,
    ...overrides,
  };
}

function flow(options: {
  confirmed?: boolean;
  inspect?: ProjectDeleteInspectPayload;
  result?: ProjectDeletePayload;
}) {
  const asked: ConfirmDialogInput[] = [];
  const client = {
    inspectProjectDelete: vi.fn(async () => options.inspect ?? inspectPayload()),
    deleteProject: vi.fn(async () => options.result ?? deletePayload()),
  };
  const deps: ProjectDeleteFlowDeps = {
    getClient: vi.fn(() => client),
    confirm: vi.fn(async (input: ConfirmDialogInput) => {
      asked.push(input);
      return options.confirmed ?? true;
    }),
    onStarted: vi.fn(),
    onDeleted: vi.fn(),
    reportError: vi.fn(),
    reportGaps: vi.fn(),
  };
  return { deps, asked, client };
}

const targets = [{ serverId: "host-1", projectId: "p-1" }];

describe("aggregateProjectDeleteInspects", () => {
  it("sums counts across hosts", () => {
    const counts = aggregateProjectDeleteInspects([
      inspectPayload({
        sessionCount: 1,
        importedConversationCount: 2,
        atRiskWorktreeCount: 1,
      }),
      inspectPayload({
        sessionCount: 3,
        importedConversationCount: 4,
        uploadCount: 2,
      }),
    ]);
    expect(counts).toMatchObject({
      sessionCount: 4,
      importedConversationCount: 6,
      uploadCount: 2,
      atRiskWorktreeCount: 1,
    });
  });

  it("makes the imported count unknown when any host could not count", () => {
    const counts = aggregateProjectDeleteInspects([
      inspectPayload({ importedConversationCount: 2 }),
      inspectPayload({ importedConversationCount: null }),
    ]);
    expect(counts.importedConversationCount).toBeNull();
  });
});

describe("buildProjectDeleteDialog", () => {
  const dialog = (overrides: Partial<ProjectDeleteInspectPayload>) =>
    buildProjectDeleteDialog({
      projectName: "frogg",
      counts: aggregateProjectDeleteInspects([inspectPayload(overrides)]),
    });

  it("confirms in general terms and says it cannot be undone", () => {
    const input = dialog({ sessionCount: 3 });
    expect(input.title).toBe('Delete project "frogg"?');
    expect(input.message).toContain("3 sessions");
    expect(input.message).toContain("This cannot be undone.");
    expect(input.message).toContain("branches are kept");
    expect(input.destructive).toBe(true);
    expect(input.message).not.toContain("imported");
  });

  it("says how many imported conversations it deletes", () => {
    expect(dialog({ importedConversationCount: 4 }).message).toContain(
      "It also deletes 4 imported conversations.",
    );
  });

  it("says imported conversations go even when they could not be counted", () => {
    expect(dialog({ importedConversationCount: null }).message).toContain(
      "Its imported conversations are also deleted.",
    );
  });

  it("warns about worktrees holding work that exists nowhere else", () => {
    expect(dialog({ atRiskWorktreeCount: 2 }).message).toContain("2 worktrees hold work");
  });

  it("has a removal message for a project with no sessions", () => {
    expect(dialog({ sessionCount: 0 }).message).toContain(
      "This permanently removes the project from this machine.",
    );
  });
});

describe("describeProjectDeleteOutcome", () => {
  it("is null for a complete delete", () => {
    expect(describeProjectDeleteOutcome(deletePayload(), 2)).toBeNull();
  });

  it("describes a partial delete with the project kept", () => {
    const message = describeProjectDeleteOutcome(
      deletePayload({
        deletedWorkspaceIds: ["ws-1"],
        failedWorkspaceId: "ws-2",
        projectDeleted: false,
        error: "provider refused",
      }),
      3,
    );
    expect(message).toBe(
      "Deleted 1 of 3 sessions, then stopped: provider refused The project was kept.",
    );
  });

  it("names refused worktrees instead of the raw error", () => {
    const message = describeProjectDeleteOutcome(
      deletePayload({
        projectDeleted: false,
        deletedWorkspaceIds: [],
        error: "refused",
        worktreesAtRisk: [
          {
            agentId: "agent-12345",
            agentTitle: null,
            path: "/wt",
            branch: null,
            reasons: ["uncommitted_changes"],
          },
        ],
      }),
      2,
    );
    expect(message).toContain("/wt");
    expect(message).toContain("Uncommitted changes");
  });
});

describe("requestProjectDelete", () => {
  it("inspects, confirms once, deletes, and purges the deleted sessions", async () => {
    const { deps, client } = flow({});
    await requestProjectDelete({ projectName: "frogg", targets }, deps);
    expect(client.inspectProjectDelete).toHaveBeenCalledWith({
      projectId: "p-1",
    });
    expect(deps.onStarted).toHaveBeenCalled();
    expect(client.deleteProject).toHaveBeenCalledWith({
      projectId: "p-1",
      forceWorktrees: false,
    });
    expect(deps.onDeleted).toHaveBeenCalledWith("host-1", ["ws-1", "ws-2"]);
    expect(deps.reportError).not.toHaveBeenCalled();
    expect(deps.reportGaps).not.toHaveBeenCalled();
  });

  it("does nothing when the dialog is cancelled", async () => {
    const { deps, client } = flow({ confirmed: false });
    await requestProjectDelete({ projectName: "frogg", targets }, deps);
    expect(client.deleteProject).not.toHaveBeenCalled();
    expect(deps.onStarted).not.toHaveBeenCalled();
  });

  it("blocks before the dialog when a provider has no delete", async () => {
    const { deps, client } = flow({
      inspect: inspectPayload({
        undeletableAgents: [{ agentId: "a-1", title: null, provider: "acp" }],
      }),
    });
    await requestProjectDelete({ projectName: "frogg", targets }, deps);
    expect(deps.confirm).not.toHaveBeenCalled();
    expect(client.deleteProject).not.toHaveBeenCalled();
    expect(deps.reportError).toHaveBeenCalledWith(
      "acp can't delete conversations. This project can't be deleted.",
    );
  });

  it("forces worktrees only when the host's own inspect counted them", async () => {
    const { deps, client } = flow({
      inspect: inspectPayload({ atRiskWorktreeCount: 1 }),
    });
    await requestProjectDelete({ projectName: "frogg", targets }, deps);
    expect(client.deleteProject).toHaveBeenCalledWith({
      projectId: "p-1",
      forceWorktrees: true,
    });
  });

  it("shows what the delete left behind as one acknowledgeable message", async () => {
    const { deps } = flow({
      result: deletePayload({ gaps: ["memory kept", "icon kept"] }),
    });
    await requestProjectDelete({ projectName: "frogg", targets }, deps);
    expect(deps.reportGaps).toHaveBeenCalledWith(
      "Deleted, but not everything could be removed: memory kept icon kept",
    );
  });

  it("reports a failed inspect and stops", async () => {
    const { deps, client } = flow({
      inspect: inspectPayload({ error: "no such project" }),
    });
    await requestProjectDelete({ projectName: "frogg", targets }, deps);
    expect(deps.reportError).toHaveBeenCalledWith("Can't check this project: no such project");
    expect(client.deleteProject).not.toHaveBeenCalled();
  });

  it("still purges the sessions a failed delete already removed", async () => {
    const { deps } = flow({
      result: deletePayload({
        deletedWorkspaceIds: ["ws-1"],
        failedWorkspaceId: "ws-2",
        projectDeleted: false,
        error: "boom",
      }),
    });
    await requestProjectDelete({ projectName: "frogg", targets }, deps);
    expect(deps.onDeleted).toHaveBeenCalledWith("host-1", ["ws-1"]);
    expect(deps.reportError).toHaveBeenCalledWith(
      "Deleted 1 of 2 sessions, then stopped: boom The project was kept.",
    );
  });
});

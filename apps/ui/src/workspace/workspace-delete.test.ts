import { describe, expect, it, vi } from "vitest";
import type {
  WorkspaceDeleteInspectPayload,
  WorkspaceDeletePayload,
} from "@frogg/client/internal/daemon-client";
import type { ConfirmDialogAnswer, ConfirmDialogInput } from "@/utils/confirm-dialog";
import {
  buildWorkspaceDeleteDialog,
  requestWorkspaceDelete,
  resolveWorkspaceDeleteAvailability,
  type WorkspaceDeleteFlowDeps,
} from "./workspace-delete";

const inspect: WorkspaceDeleteInspectPayload = {
  requestId: "r-1",
  workspaceId: "ws-1",
  conversationCount: 3,
  undeletableAgents: [],
  branch: { name: "feature/thing", uniqueCommitCount: 2 },
  error: null,
};

const deleted: WorkspaceDeletePayload = {
  requestId: "r-2",
  workspaceId: "ws-1",
  deletedAgentIds: ["a-1", "a-2", "a-3"],
  failedAgentId: null,
  workspaceDeleted: true,
  removedDirectory: true,
  branchDeleted: false,
  error: null,
};

const dialogInput = {
  workspaceName: "feature",
  workspaceKind: "worktree" as const,
  risk: { isDirty: true, aheadOfOrigin: 2, diffStat: { additions: 4, deletions: 1 } },
  inspect,
};

function flow(answer: ConfirmDialogAnswer, result: WorkspaceDeletePayload = deleted) {
  const asked: ConfirmDialogInput[] = [];
  const deps: WorkspaceDeleteFlowDeps = {
    confirm: vi.fn(async (input: ConfirmDialogInput) => {
      asked.push(input);
      return answer;
    }),
    deleteWorkspace: vi.fn(async () => result),
    onStarted: vi.fn(),
    onDeleted: vi.fn(),
    reportError: vi.fn(),
    reportGaps: vi.fn(),
  };
  return { deps, asked };
}

describe("resolveWorkspaceDeleteAvailability", () => {
  it("disables Delete with the blocking providers named", () => {
    const availability = resolveWorkspaceDeleteAvailability({
      inspect: {
        ...inspect,
        undeletableAgents: [
          { agentId: "a-1", title: "Old run", provider: "codex" },
          { agentId: "a-2", title: null, provider: "codex" },
        ],
      },
      inspectError: null,
    });
    expect(availability.disabled).toBe(true);
    expect(availability.reason).toBe(
      "codex can't delete conversations. Archive this session instead.",
    );
  });

  it("stays disabled until the daemon has answered, and when it cannot", () => {
    expect(resolveWorkspaceDeleteAvailability({ inspect: undefined, inspectError: null })).toEqual({
      disabled: true,
      reason: "Checking what would be deleted...",
    });
    expect(
      resolveWorkspaceDeleteAvailability({ inspect: undefined, inspectError: new Error("gone") })
        .reason,
    ).toBe("Can't check this session: gone");
  });

  it("enables Delete when every conversation can be deleted", () => {
    expect(resolveWorkspaceDeleteAvailability({ inspect, inspectError: null })).toEqual({
      disabled: false,
      reason: null,
    });
  });
});

describe("buildWorkspaceDeleteDialog", () => {
  it("lists the folder with the daemon's losses and offers the branch as an opt-in", () => {
    const dialog = buildWorkspaceDeleteDialog({
      ...dialogInput,
      inspect: {
        ...inspect,
        folder: "/home/u/.frogg/worktrees/repo/feature",
        folderRisks: ["uncommitted_changes"],
      },
    });
    expect(dialog.destructive).toBe(true);
    expect(dialog.message).toBe(
      [
        "This permanently deletes this session's 3 conversations, including each provider's copy. This cannot be undone.",
        "Worktrees to remove (work may be lost):\n• /home/u/.frogg/worktrees/repo/feature (this session's folder) — Uncommitted changes",
        "Branches to delete (optional):\n• feature/thing — 2 commits only on this branch",
      ].join("\n\n"),
    );
    expect(dialog.option).toEqual({
      label: "Delete branches",
      warning: "2 commits that no other branch, tag or remote has will be lost.",
    });
  });

  it("never warns about unpushed commits when the daemon says the folder loses nothing", () => {
    // The branch keeps them: a clean folder ahead of origin is listed without risks.
    const dialog = buildWorkspaceDeleteDialog({
      ...dialogInput,
      inspect: { ...inspect, folder: "/wt/feature", folderRisks: [] },
    });
    expect(dialog.message).toContain("• /wt/feature (this session's folder)\n");
    expect(dialog.message).not.toContain("unpushed");
    expect(dialog.message).not.toContain("Uncommitted");
  });

  it("falls back to the app's own git state when the daemon does not say what the folder loses", () => {
    // COMPAT(workspaceDeleteFolderRisks): a pre-folderRisks daemon.
    const dialog = buildWorkspaceDeleteDialog({
      ...dialogInput,
      inspect: { ...inspect, folder: "/home/u/.frogg/worktrees/repo/feature" },
    });
    expect(dialog.message).toContain(
      "• /home/u/.frogg/worktrees/repo/feature (this session's folder) — Uncommitted changes (4 added lines, 1 deleted line), 2 unpushed commits",
    );
  });

  it("says how many attached files go, and nothing about them when none do", () => {
    const intro = (uploadCount: number | undefined) =>
      buildWorkspaceDeleteDialog({
        ...dialogInput,
        inspect: { ...inspect, uploadCount },
      }).message.split("\n\n")[0];
    expect(intro(3)).toBe(
      "This permanently deletes this session's 3 conversations, including each provider's copy. It also deletes 3 attached files that nothing else uses. This cannot be undone.",
    );
    expect(intro(1)).toContain("It also deletes 1 attached file that nothing else uses.");
    expect(intro(0)).not.toContain("attached");
    expect(intro(undefined)).not.toContain("attached");
  });

  it("names the folder from the app when the daemon does not", () => {
    const dialog = buildWorkspaceDeleteDialog({ ...dialogInput, folderPath: "/wt/feature" });
    expect(dialog.message).toContain("• /wt/feature (this session's folder)");
  });

  it("counts each branch's own commits, and says when there are none or they are unknown", () => {
    const dialog = buildWorkspaceDeleteDialog({
      ...dialogInput,
      inspect: {
        ...inspect,
        branch: { name: "a", uniqueCommitCount: 1 },
        agentBranches: [
          { name: "b", uniqueCommitCount: 0 },
          { name: "c", uniqueCommitCount: null },
        ],
      },
    });
    expect(dialog.message).toContain("• a — 1 commit only on this branch");
    expect(dialog.message).toContain("• b — Every commit is also on another branch, tag or remote");
    expect(dialog.message).toContain("• c — Commits could not be counted");
    expect(dialog.option).toEqual({
      label: "Delete branches",
      warning:
        "Some commits could not be counted; any that no other branch, tag or remote has will be lost.",
    });
  });

  it("offers no branch option without a branch of its own", () => {
    const dialog = buildWorkspaceDeleteDialog({
      ...dialogInput,
      workspaceKind: "directory",
      inspect: { ...inspect, branch: null },
    });
    expect(dialog.option).toBeUndefined();
    expect(dialog.message).not.toContain("this session's folder");
  });
});

describe("requestWorkspaceDelete", () => {
  it("keeps the branch by default", async () => {
    const { deps } = flow({ confirmed: true, optionChecked: false });
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.deleteWorkspace).toHaveBeenCalledWith({
      deleteBranch: false,
      deleteAgentBranches: false,
      forceWorktrees: false,
    });
    expect(deps.onDeleted).toHaveBeenCalled();
    expect(deps.reportError).not.toHaveBeenCalled();
  });

  it("deletes the branch only when the user opts in", async () => {
    const { deps } = flow({ confirmed: true, optionChecked: true });
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.deleteWorkspace).toHaveBeenCalledWith({
      deleteBranch: true,
      deleteAgentBranches: false,
      forceWorktrees: false,
    });
  });

  it("confirms losing the work in the agents' worktrees the dialog listed", async () => {
    const worktreesAtRisk = [
      { agentId: "a-1", path: "/wt/fix", branch: "fix", reasons: ["uncommitted_changes"] },
    ];
    const { deps, asked } = flow({ confirmed: true, optionChecked: false });
    await requestWorkspaceDelete(
      { ...dialogInput, inspect: { ...inspect, worktreesAtRisk } },
      deps,
    );
    expect(asked[0]?.message).toContain("• /wt/fix (made by agent a-1) — Uncommitted changes");
    expect(deps.deleteWorkspace).toHaveBeenCalledWith({
      deleteBranch: false,
      deleteAgentBranches: false,
      forceWorktrees: true,
    });
  });

  it("offers the agents' branches with the session's in one option", async () => {
    const agentBranches = [{ name: "fix", uniqueCommitCount: 0 }];
    const { deps, asked } = flow({ confirmed: true, optionChecked: true });
    await requestWorkspaceDelete({ ...dialogInput, inspect: { ...inspect, agentBranches } }, deps);
    expect(asked[0]?.option?.label).toBe("Delete branches");
    expect(asked[0]?.message).toContain(
      "Branches to delete (optional):\n• feature/thing — 2 commits only on this branch\n• fix — Every commit",
    );
    expect(deps.deleteWorkspace).toHaveBeenCalledWith({
      deleteBranch: true,
      deleteAgentBranches: true,
      forceWorktrees: false,
    });
  });

  it("never offers a branch something else still uses", async () => {
    const { deps, asked } = flow({ confirmed: true, optionChecked: true });
    const branch = { name: "feature/thing", uniqueCommitCount: 2, usedBy: ["session ws-2"] };
    await requestWorkspaceDelete({ ...dialogInput, inspect: { ...inspect, branch } }, deps);
    expect(asked[0]?.option).toBeUndefined();
    expect(asked[0]?.message).toContain(
      "Branches to keep:\n• feature/thing — Still used by session ws-2",
    );
    expect(deps.deleteWorkspace).toHaveBeenCalledWith({
      deleteBranch: false,
      deleteAgentBranches: false,
      forceWorktrees: false,
    });
  });

  it("shows a refusal that deleted nothing as the daemon's error alone", async () => {
    const error = "Nothing was deleted: the worktree folder /wt could not be removed (EBUSY).";
    const { deps } = flow(
      { confirmed: true, optionChecked: false },
      { ...deleted, deletedAgentIds: [], workspaceDeleted: false, error },
    );
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.reportError).toHaveBeenCalledWith(error);
    expect(deps.onDeleted).not.toHaveBeenCalled();
  });

  it("explains a refusal for worktrees that started holding work after the dialog", async () => {
    const worktreesAtRisk = [
      {
        agentId: "a-1",
        agentTitle: "Fix login",
        path: "/wt/fix",
        branch: "fix",
        reasons: ["uncommitted_changes"],
      },
    ];
    const { deps } = flow(
      { confirmed: true, optionChecked: false },
      {
        ...deleted,
        deletedAgentIds: [],
        workspaceDeleted: false,
        error: "Nothing was deleted: these worktrees hold work the delete would lose: /wt/fix.",
        worktreesAtRisk,
      },
    );
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.reportError).toHaveBeenCalledWith(
      'Nothing was deleted. These worktrees started holding work after you confirmed: /wt/fix (made by "Fix login") — Uncommitted changes. Delete again to review them.',
    );
  });

  it("deletes nothing when cancelled", async () => {
    const { deps } = flow({ confirmed: false, optionChecked: false });
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.deleteWorkspace).not.toHaveBeenCalled();
    expect(deps.onStarted).not.toHaveBeenCalled();
  });

  it("reports a partial delete honestly and keeps the session", async () => {
    const { deps } = flow(
      { confirmed: true, optionChecked: false },
      {
        ...deleted,
        deletedAgentIds: ["a-1"],
        failedAgentId: "a-2",
        workspaceDeleted: false,
        removedDirectory: false,
        error: "No Claude transcript for session s-2",
      },
    );
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.onDeleted).not.toHaveBeenCalled();
    expect(deps.reportError).toHaveBeenCalledWith(
      "Deleted 1 of 3 conversations, then stopped: No Claude transcript for session s-2 The session was kept.",
    );
  });

  it("reports a kept branch after the session itself is gone", async () => {
    const { deps } = flow(
      { confirmed: true, optionChecked: true },
      { ...deleted, error: "The workspace was deleted, but branch feature/thing was not: x" },
    );
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.onDeleted).toHaveBeenCalled();
    expect(deps.reportError).toHaveBeenCalledWith(
      "The workspace was deleted, but branch feature/thing was not: x",
    );
  });

  it("reports what the delete had to leave behind", async () => {
    const { deps } = flow(
      { confirmed: true, optionChecked: false },
      { ...deleted, gaps: ["Claude account folder /x is missing."] },
    );
    await requestWorkspaceDelete(dialogInput, deps);
    expect(deps.reportGaps).toHaveBeenCalledWith(
      "Deleted, but not everything could be removed: Claude account folder /x is missing.",
    );
  });
});

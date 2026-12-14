import { describe, expect, it } from "vitest";
import { resolveNewWorkspaceProgress } from "./new-workspace-progress";

const base = {
  isPending: true,
  pendingAction: "chat" as const,
  hasCreatedWorkspace: false,
  isDraftHandoffActive: false,
  createsWorktree: true,
};

describe("resolveNewWorkspaceProgress", () => {
  it("shows nothing when idle", () => {
    expect(resolveNewWorkspaceProgress({ ...base, isPending: false })).toBeNull();
  });

  it("names the worktree or workspace being created", () => {
    expect(resolveNewWorkspaceProgress(base)).toBe("creatingWorktree");
    expect(resolveNewWorkspaceProgress({ ...base, createsWorktree: false })).toBe(
      "creatingWorkspace",
    );
  });

  it("moves to starting the agent once the workspace exists", () => {
    expect(resolveNewWorkspaceProgress({ ...base, hasCreatedWorkspace: true })).toBe(
      "startingAgent",
    );
    expect(
      resolveNewWorkspaceProgress({ ...base, pendingAction: null, isDraftHandoffActive: true }),
    ).toBe("startingAgent");
  });

  it("shows nothing for a created workspace with no agent to start", () => {
    expect(
      resolveNewWorkspaceProgress({
        ...base,
        pendingAction: "terminal",
        hasCreatedWorkspace: true,
      }),
    ).toBeNull();
  });
});

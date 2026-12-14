export type NewWorkspaceProgress =
  | "creatingWorktree"
  | "creatingWorkspace"
  | "startingAgent"
  | null;

/**
 * What the new session screen is waiting on, so a slow create (a worktree on
 * a slow disk can take 10s+) shows progress instead of looking frozen.
 */
export function resolveNewWorkspaceProgress(input: {
  isPending: boolean;
  pendingAction: "chat" | "empty" | "terminal" | null;
  hasCreatedWorkspace: boolean;
  isDraftHandoffActive: boolean;
  createsWorktree: boolean;
}): NewWorkspaceProgress {
  if (!input.isPending) return null;
  if (input.isDraftHandoffActive || (input.hasCreatedWorkspace && input.pendingAction === "chat")) {
    return "startingAgent";
  }
  if (input.hasCreatedWorkspace) return null;
  return input.createsWorktree ? "creatingWorktree" : "creatingWorkspace";
}

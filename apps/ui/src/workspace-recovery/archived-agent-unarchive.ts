import type { WorkspaceRecoveryState } from "@frogg/protocol/messages";

/**
 * What Unarchive on an archived conversation's row does. It is the same operation as the
 * screen that conversation opens on: when its session is archived too, the **Session archived**
 * screen's Restore or Unarchive (the session first, then the conversation); when the session is
 * still active, the conversation's own Unarchive. Unarchiving only the conversation of an
 * archived session would leave an active conversation in a session nobody can open.
 */
export type ArchivedAgentUnarchivePlan =
  | { kind: "checking" }
  | { kind: "conversation" }
  | { kind: "session"; action: "unarchive" | "restore" }
  /** `message` is the host's reason; null for an action this app does not know. */
  | { kind: "unavailable"; message: string | null };

export function resolveArchivedAgentUnarchivePlan(input: {
  workspaceId: string | null;
  supportsRecovery: boolean;
  inspection: { error: string | null; data: WorkspaceRecoveryState | undefined };
}): ArchivedAgentUnarchivePlan {
  // No session to bring back, or a host that cannot inspect one: the conversation alone, as the
  // conversation's own Unarchive does on such a host.
  if (!input.workspaceId || !input.supportsRecovery) return { kind: "conversation" };
  if (input.inspection.error) return { kind: "unavailable", message: input.inspection.error };
  const state = input.inspection.data;
  if (!state) return { kind: "checking" };
  if (state.kind === "recoverable") {
    if (state.action === "restore" || state.action === "unarchive") {
      return { kind: "session", action: state.action };
    }
    return { kind: "unavailable", message: null };
  }
  if (state.reason === "workspace_not_archived") return { kind: "conversation" };
  return { kind: "unavailable", message: state.message };
}

export interface ArchivedAgentUnarchiveClient {
  restoreWorkspace: (workspaceId: string) => Promise<unknown>;
  refreshAgent: (agentId: string) => Promise<unknown>;
}

/**
 * Runs the plan: the session (as its screen does) and then the conversation. Then `refresh`
 * marks the fetched lists that showed it archived (History, the session check) stale, so the
 * row updates without a reload; a failure refreshes nothing, the row is still archived.
 */
export async function runArchivedAgentUnarchive(input: {
  client: ArchivedAgentUnarchiveClient;
  plan: Extract<ArchivedAgentUnarchivePlan, { kind: "conversation" | "session" }>;
  workspaceId: string | null;
  agentId: string;
  refresh: () => Promise<void>;
}): Promise<void> {
  if (input.plan.kind === "session" && input.workspaceId) {
    await input.client.restoreWorkspace(input.workspaceId);
  }
  await input.client.refreshAgent(input.agentId);
  await input.refresh();
}

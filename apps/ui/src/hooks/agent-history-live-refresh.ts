import type { QueryClient } from "@tanstack/react-query";
import { queryClient as appQueryClient } from "@/data/query-client";
import { invalidateAgentHistory } from "./agent-history-query-key";

/**
 * Keeps History in step with the host. History is a fetched list, so a row's archived state
 * or existence goes stale whenever it changes, whoever changed it: this app's archive,
 * unarchive or delete, a session archived, restored or deleted, another device, the CLI, or the
 * daemon itself (auto-archive on merge). The agent directory sees every such change as it
 * arrives from the host and reports it here; one refresh per host per tick covers a session
 * archive that touches many conversations at once.
 */
export function createAgentHistoryLiveRefresh(
  queryClient: Pick<QueryClient, "invalidateQueries">,
  schedule: (run: () => void) => void = queueMicrotask,
) {
  const pendingHistory = new Set<string>();
  const pendingRecovery = new Map<string, Set<string>>();
  let scheduled = false;

  const flush = () => {
    scheduled = false;
    for (const serverId of pendingHistory) void invalidateAgentHistory(queryClient, serverId);
    for (const [serverId, workspaceIds] of pendingRecovery) {
      for (const workspaceId of workspaceIds) {
        void queryClient.invalidateQueries({
          queryKey: ["workspaceRecovery", serverId, workspaceId],
        });
      }
    }
    pendingHistory.clear();
    pendingRecovery.clear();
  };
  const ensureScheduled = () => {
    if (scheduled) return;
    scheduled = true;
    schedule(flush);
  };

  return {
    /** A conversation on this host was archived, unarchived, or removed. */
    historyChanged(serverId: string): void {
      pendingHistory.add(serverId);
      ensureScheduled();
    },
    /** A session on this host changed, so whether and how it can be recovered may have too. */
    workspaceChanged(serverId: string, workspaceId: string): void {
      const ids = pendingRecovery.get(serverId) ?? new Set<string>();
      ids.add(workspaceId);
      pendingRecovery.set(serverId, ids);
      ensureScheduled();
    },
  };
}

/** Whether a directory change moved a conversation into, out of, or within the archive. */
export function archiveStateChanged(
  before: { archivedAt?: Date | null } | undefined,
  after: { archivedAt?: Date | null } | undefined,
): boolean {
  if (!before || !after) return before !== after;
  return (before.archivedAt?.getTime() ?? null) !== (after.archivedAt?.getTime() ?? null);
}

export const agentHistoryLiveRefresh = createAgentHistoryLiveRefresh(appQueryClient);

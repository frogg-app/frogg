import type { QueryClient } from "@tanstack/react-query";

export function agentHistoryQueryKey(serverId: string | null) {
  return ["agentHistory", serverId] as const;
}

const ALL_AGENT_HISTORY_QUERY_ROOT = ["allAgentHistory"] as const;

export function allAgentHistoryQueryRootKey() {
  return ALL_AGENT_HISTORY_QUERY_ROOT;
}

export function allAgentHistoryQueryKey(serverIds: readonly string[]) {
  return [...ALL_AGENT_HISTORY_QUERY_ROOT, ...[...serverIds].sort()] as const;
}

/**
 * Marks every History list for this host stale (each search and filter is its own entry under
 * these prefixes), so one that is on screen refetches now. History is a fetched list, not live
 * agent state: anything that changes a row (archive, unarchive, delete) must call this.
 */
export async function invalidateAgentHistory(
  queryClient: Pick<QueryClient, "invalidateQueries">,
  serverId: string,
): Promise<void> {
  await Promise.all([
    queryClient.invalidateQueries({ queryKey: agentHistoryQueryKey(serverId) }),
    queryClient.invalidateQueries({ queryKey: allAgentHistoryQueryRootKey() }),
  ]);
}

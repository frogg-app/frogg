import { useCallback } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useToast } from "@/contexts/toast-context";
import { invalidateAgentHistory } from "@/hooks/agent-history-query-key";
import { useProvidersSnapshot } from "@/hooks/use-providers-snapshot";
import { useSessionStore } from "@/stores/session-store";
import { confirmDialogWithOption } from "@/utils/confirm-dialog";
import { toErrorMessage } from "@/utils/error-messages";
import { resolveProviderLabel } from "@/utils/provider-definitions";
import { canDeleteAgent, requestDeleteAgent } from "./delete-agent";

export interface UseDeleteAgentInput {
  serverId: string;
  agentId: string;
  provider: string;
  title: string | null | undefined;
}

/**
 * Delete for one agent: null when the daemon or the agent's provider cannot delete, otherwise
 * a callback that confirms, then deletes the provider's conversation and Frogg's record.
 */
export function useDeleteAgent(input: UseDeleteAgentInput): (() => void) | null {
  const { serverId, agentId, provider, title } = input;
  const { t } = useTranslation();
  const toast = useToast();
  const queryClient = useQueryClient();
  const daemonSupportsDelete = useSessionStore(
    (state) => state.sessions[serverId]?.serverInfo?.features?.agentDelete === true,
  );
  // Home scope, the same shared query the sidebar's account indicator reads.
  const { entries } = useProvidersSnapshot(serverId, {
    cwd: null,
    enabled: daemonSupportsDelete,
  });
  const daemonInspectsDelete = useSessionStore(
    (state) => state.sessions[serverId]?.serverInfo?.features?.agentDeleteBranches === true,
  );
  const supported = canDeleteAgent({ daemonSupportsDelete, provider, snapshotEntries: entries });
  const onDelete = useCallback(() => {
    const requireClient = () => {
      const client = useSessionStore.getState().sessions[serverId]?.client ?? null;
      if (!client) throw new Error(t("common.errors.daemonClientUnavailable"));
      return client;
    };
    void requestDeleteAgent(
      { agentId, title, providerLabel: resolveProviderLabel(provider, entries) },
      {
        ...(daemonInspectsDelete
          ? { inspect: () => requireClient().inspectAgentDelete({ agentId }) }
          : {}),
        confirm: confirmDialogWithOption,
        deleteAgent: async (id, options) => {
          const result = await requireClient().deleteAgent(id, options);
          // A History row is fetched, not live: without this the deleted row stays listed.
          await invalidateAgentHistory(queryClient, serverId);
          return result;
        },
        reportError: (error) => {
          toast.error(toErrorMessage(error));
        },
        reportGaps: (message) => toast.show(message, { variant: "warning", durationMs: null }),
      },
    );
  }, [agentId, daemonInspectsDelete, entries, provider, queryClient, serverId, t, title, toast]);
  return supported ? onDelete : null;
}

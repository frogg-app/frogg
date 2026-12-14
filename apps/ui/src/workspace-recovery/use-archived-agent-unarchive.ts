import { useCallback, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { useToast } from "@/contexts/toast-context";
import { useFetchQuery } from "@/data/query";
import { invalidateAgentHistory } from "@/hooks/agent-history-query-key";
import type { AggregatedAgent } from "@/hooks/use-aggregated-agents";
import { useHostRuntimeClient, useHostRuntimeIsConnected } from "@/runtime/host-runtime";
import { useSessionStore } from "@/stores/session-store";
import { toErrorMessage } from "@/utils/error-messages";
import {
  resolveArchivedAgentUnarchivePlan,
  runArchivedAgentUnarchive,
  type ArchivedAgentUnarchivePlan,
} from "./archived-agent-unarchive";

export interface ArchivedAgentUnarchive {
  /** The label the conversation's screen uses for the same operation. */
  label: string;
  /** Why it cannot run now (checking, or the host's reason); null when it can. */
  reason: string | null;
  pending: boolean;
  /** Resolves true once the conversation is unarchived; a failure is shown as a toast. */
  onUnarchive: () => Promise<boolean>;
}

/**
 * Unarchive for an archived conversation's row. `enabled` gates the session check, so a list of
 * archived rows asks the host only for the row whose menu is open. Null while the host is not
 * connected.
 */
export function useArchivedAgentUnarchive(
  agent: AggregatedAgent,
  enabled: boolean,
): ArchivedAgentUnarchive | null {
  const { t } = useTranslation();
  const toast = useToast();
  const client = useHostRuntimeClient(agent.serverId);
  const isConnected = useHostRuntimeIsConnected(agent.serverId);
  const supportsRecovery = useSessionStore(
    (store) => store.sessions[agent.serverId]?.serverInfo?.features?.workspaceRecovery === true,
  );
  const queryClient = useQueryClient();
  const workspaceId = agent.workspaceId ?? null;
  const [pending, setPending] = useState(false);

  // The same query, and so the same cache, as the Session archived screen's check.
  const inspection = useFetchQuery({
    queryKey: ["workspaceRecovery", agent.serverId, workspaceId],
    dataShape: "value",
    staleTimeMs: 5_000,
    enabled: Boolean(enabled && client && isConnected && supportsRecovery && workspaceId),
    queryFn: async () => {
      if (!client || !workspaceId) throw new Error("The host client is unavailable.");
      return client.inspectWorkspaceRecovery(workspaceId);
    },
    retry: false,
  });

  const plan: ArchivedAgentUnarchivePlan = resolveArchivedAgentUnarchivePlan({
    workspaceId,
    supportsRecovery,
    inspection: {
      error: inspection.isError ? toErrorMessage(inspection.error) : null,
      data: inspection.data,
    },
  });

  const onUnarchive = useCallback(async () => {
    if (!client || pending) return false;
    if (plan.kind !== "conversation" && plan.kind !== "session") return false;
    setPending(true);
    try {
      await runArchivedAgentUnarchive({
        client,
        plan,
        workspaceId,
        agentId: agent.id,
        refresh: async () => {
          await Promise.all([
            invalidateAgentHistory(queryClient, agent.serverId),
            queryClient.invalidateQueries({
              queryKey: ["workspaceRecovery", agent.serverId, workspaceId],
            }),
          ]);
        },
      });
      return true;
    } catch (error) {
      toast.error(toErrorMessage(error));
      return false;
    } finally {
      setPending(false);
    }
  }, [agent.id, agent.serverId, client, pending, plan, queryClient, toast, workspaceId]);

  if (!client || !isConnected) return null;
  let reason: string | null = null;
  if (plan.kind === "checking") reason = t("agentList.archiveSheet.unarchiveChecking");
  if (plan.kind === "unavailable") {
    reason = plan.message ?? t("agentList.archiveSheet.unarchiveUnsupported");
  }
  const label =
    plan.kind === "session" && plan.action === "restore"
      ? t("workspace.route.recovery.restoreAction")
      : t("workspace.route.recovery.unarchiveAction");
  return { label, reason, pending, onUnarchive };
}

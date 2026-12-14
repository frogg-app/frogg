import { useCallback, useMemo } from "react";
import { useTranslation } from "react-i18next";
import type { WorkspaceDeleteInspectPayload } from "@frogg/client/internal/daemon-client";
import type { ToastApi } from "@/components/toast-host";
import { useToast } from "@/contexts/toast-context";
import { useFetchQuery } from "@/data/query";
import { i18n } from "@/localisation/i18next";
import { getHostRuntimeStore } from "@/runtime/host-runtime";
import { useActiveWorkspaceSelection } from "@/stores/navigation-active-workspace-store";
import { useSessionStore } from "@/stores/session-store";
import { confirmDialogWithOption } from "@/utils/confirm-dialog";
import { redirectIfArchivingActiveWorkspace } from "@/utils/sidebar-workspace-archive-redirect";
import { purgeArchivedWorkspaceState } from "@/workspace/use-workspace-archive";
import {
  requestWorkspaceDelete,
  resolveWorkspaceDeleteAvailability,
  type WorkspaceDeleteAvailability,
} from "@/workspace/workspace-delete";

export interface WorkspaceDeleteController extends WorkspaceDeleteAvailability {
  onDelete: () => void;
}

/** COMPAT(workspaceDelete): whether the host can delete workspaces at all. */
export function useWorkspaceDeleteSupported(serverId: string): boolean {
  return useSessionStore(
    (state) => state.sessions[serverId]?.serverInfo?.features?.workspaceDelete === true,
  );
}

/**
 * Confirm and delete one workspace. Asks the daemon what the delete would remove unless the
 * caller already has that answer; a workspace it cannot delete is reported, not attempted.
 */
export async function deleteWorkspaceWithConfirmation(input: {
  serverId: string;
  workspaceId: string;
  isActive: boolean;
  toast: Pick<ToastApi, "error" | "show">;
  inspect?: WorkspaceDeleteInspectPayload;
  /**
   * The name to confirm with when the workspace is not in the live list, as for an archived
   * one, which has no git state to warn about either.
   */
  archivedName?: string;
}): Promise<void> {
  const { serverId, workspaceId, toast } = input;
  const client = getHostRuntimeStore().getClient(serverId);
  if (!client) {
    toast.error(i18n.t("sidebar.workspace.toasts.hostDisconnected"));
    return;
  }
  const workspace = useSessionStore.getState().sessions[serverId]?.workspaces.get(workspaceId);
  if (!workspace && input.archivedName === undefined) {
    toast.error(i18n.t("sidebar.workspace.toasts.hostDisconnected"));
    return;
  }
  let inspect = input.inspect;
  let inspectError: unknown = null;
  if (!inspect) {
    try {
      inspect = await client.inspectWorkspaceDelete({ workspaceId });
    } catch (error) {
      inspectError = error;
    }
  }
  const availability = resolveWorkspaceDeleteAvailability({ inspect, inspectError });
  if (availability.disabled || !inspect) {
    toast.error(availability.reason ?? i18n.t("sidebar.workspace.delete.checking"));
    return;
  }
  await requestWorkspaceDelete(
    {
      workspaceName: workspace ? (workspace.title ?? workspace.name) : (input.archivedName ?? ""),
      ...(workspace?.workspaceDirectory ? { folderPath: workspace.workspaceDirectory } : {}),
      // An archived worktree still has its own branch; anything else has no folder to warn about.
      workspaceKind: workspace?.workspaceKind ?? (inspect.branch ? "worktree" : "directory"),
      risk: workspace
        ? {
            isDirty: workspace.gitRuntime?.isDirty ?? null,
            aheadOfOrigin: workspace.gitRuntime?.aheadOfOrigin ?? null,
            diffStat: workspace.diffStat,
          }
        : {},
      inspect,
    },
    {
      confirm: confirmDialogWithOption,
      deleteWorkspace: (options) => client.deleteWorkspace({ workspaceId, ...options }),
      onStarted: () =>
        redirectIfArchivingActiveWorkspace({
          serverId,
          workspaceId,
          activeWorkspaceSelection: input.isActive ? { serverId, workspaceId } : null,
        }),
      onDeleted: () => purgeArchivedWorkspaceState({ serverId, workspaceId }),
      reportError: (message) => toast.error(message),
      reportGaps: (message) => toast.show(message, { variant: "warning", durationMs: null }),
    },
  );
}

/**
 * COMPAT(workspaceDelete): the workspace menu's Delete. Null on daemons without the feature.
 * Mount it only while the menu is open: every mount asks the daemon afresh what the delete
 * would remove, so the disabled reason and the branch warning are never stale.
 */
export function useWorkspaceDelete(input: {
  serverId: string;
  workspaceId: string;
}): WorkspaceDeleteController | null {
  const { serverId, workspaceId } = input;
  const { t } = useTranslation();
  const toast = useToast();
  const selection = useActiveWorkspaceSelection();
  const supported = useWorkspaceDeleteSupported(serverId);
  // A one-off read, never cached: staleTimeMs 0 refetches on every mount (every menu open).
  const inspectQuery = useFetchQuery({
    queryKey: ["workspace-delete-inspect", serverId, workspaceId],
    enabled: supported,
    dataShape: "value",
    staleTimeMs: 0,
    gcTime: 0,
    retry: false,
    queryFn: async () => {
      const client = getHostRuntimeStore().getClient(serverId);
      if (!client) throw new Error(t("sidebar.workspace.toasts.hostDisconnected"));
      return client.inspectWorkspaceDelete({ workspaceId });
    },
  });
  const availability = useMemo(
    () =>
      resolveWorkspaceDeleteAvailability({
        inspect: inspectQuery.data,
        inspectError: inspectQuery.error,
      }),
    [inspectQuery.data, inspectQuery.error],
  );
  const inspect = inspectQuery.data;
  const isActive = selection?.serverId === serverId && selection.workspaceId === workspaceId;
  const onDelete = useCallback(() => {
    if (!inspect || availability.disabled) return;
    void deleteWorkspaceWithConfirmation({ serverId, workspaceId, isActive, toast, inspect });
  }, [availability.disabled, inspect, isActive, serverId, toast, workspaceId]);
  if (!supported) return null;
  return { ...availability, onDelete };
}

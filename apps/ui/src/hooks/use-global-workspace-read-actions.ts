import { useCallback } from "react";
import { useToast } from "@/contexts/toast-context";
import { i18n } from "@/localisation/i18next";
import { useHostFeature } from "@/runtime/host-features";
import { useKeyboardActionHandler } from "@/hooks/use-keyboard-action-handler";
import { useWorkspaceReadActions } from "@/hooks/use-session-read-actions";
import type {
  KeyboardActionDefinition,
  KeyboardActionId,
} from "@/keyboard/keyboard-action-dispatcher";
import { useActiveWorkspaceSelection } from "@/stores/navigation-active-workspace-store";
import { useWorkspaceFields } from "@/stores/session-store-hooks";

const WORKSPACE_READ_ACTIONS: readonly KeyboardActionId[] = [
  "workspace.mark-read",
  "workspace.mark-unread",
];

// Mark the open session read (Ctrl+Q) or unread (Ctrl+U), registered once against the active
// route selection like the pin shortcut, so it works whether or not the sidebar row is rendered.
export function useGlobalWorkspaceReadActions() {
  const selection = useActiveWorkspaceSelection();
  const serverId = selection?.serverId ?? "";
  // The descriptor id, not the route's opaque id; see useGlobalWorkspacePinAction.
  const workspaceId =
    useWorkspaceFields(
      selection?.serverId ?? null,
      selection?.workspaceId ?? null,
      (workspace) => workspace.id,
    ) ?? "";
  const { onMarkAsRead, onMarkAsUnread } = useWorkspaceReadActions({
    serverId,
    workspaceId,
  });
  const canMarkUnreadOnHost = useHostFeature(serverId, "agentMarkUnread");
  const toast = useToast();

  // A press that has nothing to change is still consumed, so the browser's own Ctrl+U never opens
  // the page source instead, and says why nothing happened rather than doing nothing silently.
  const handle = useCallback(
    (action: KeyboardActionDefinition) => {
      if (action.id === "workspace.mark-read") {
        if (onMarkAsRead) {
          onMarkAsRead();
        } else {
          toast.show(i18n.t("sidebar.workspace.toasts.nothingToMarkRead"));
        }
        return true;
      }
      if (action.id === "workspace.mark-unread") {
        if (onMarkAsUnread) {
          onMarkAsUnread();
        } else if (!canMarkUnreadOnHost) {
          toast.error(i18n.t("sidebar.workspace.toasts.markUnreadUnsupported"));
        } else {
          toast.show(i18n.t("sidebar.workspace.toasts.nothingToMarkUnread"));
        }
        return true;
      }
      return false;
    },
    [canMarkUnreadOnHost, onMarkAsRead, onMarkAsUnread, toast],
  );

  useKeyboardActionHandler({
    handlerId: "workspace-read-global",
    actions: WORKSPACE_READ_ACTIONS,
    enabled: serverId !== "" && workspaceId !== "",
    priority: 0,
    handle,
  });
}

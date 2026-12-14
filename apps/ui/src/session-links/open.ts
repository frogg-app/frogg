import { useCallback } from "react";
import { useIsCompactFormFactor } from "@/constants/layout";
import { useSettings } from "@/hooks/use-settings";
import { navigateToWorkspace } from "@/stores/navigation-active-workspace-store";
import { usePanelStore } from "@/stores/panel-store";
import { navigateToAgent } from "@/utils/navigate-to-agent";
import { buildWorkspaceTabPersistenceKey, type WorkspaceTabTarget } from "@/workspace-tabs/model";
import { openPreferredWorkspaceTarget } from "@/workspace-tabs/open-beside";
import type { SessionLinkTarget } from "./index";

export function sessionLinkTabTarget(target: SessionLinkTarget): WorkspaceTabTarget | undefined {
  if (target.kind === "agent" && target.agentId) {
    return { kind: "agent", agentId: target.agentId };
  }
  if (target.kind === "provider-subagent" && target.agentId && target.subagentId) {
    return {
      kind: "provider_subagent",
      parentAgentId: target.agentId,
      subagentId: target.subagentId,
    };
  }
  return undefined;
}

/**
 * Opens a link's target the same way its sidebar row does (see sidebar/agents/tree.tsx). An
 * archived workspace has no row; navigating to it shows the archived-workspace screen.
 */
export function useOpenSessionLinkTarget(): (target: SessionLinkTarget) => void {
  const isCompact = useIsCompactFormFactor();
  const preferences = useSettings((settings) => settings.openInSidePane);
  return useCallback(
    (target: SessionLinkTarget) => {
      const { serverId, workspaceId } = target;
      // Archived: where the history page's row opens it (agent-list.tsx). Navigating never
      // unarchives; the transcript offers Unarchive.
      if (target.kind === "agent" && target.agentId && target.archived) {
        navigateToAgent({ serverId, agentId: target.agentId, workspaceId, pin: true });
        return;
      }
      const tabTarget = sessionLinkTabTarget(target);
      if (tabTarget) {
        openPreferredWorkspaceTarget({
          isCompact,
          workspaceKey: buildWorkspaceTabPersistenceKey({ serverId, workspaceId }),
          target: tabTarget,
          source: "subagents",
          preferences,
        });
      }
      navigateToWorkspace({ serverId, workspaceId, target: tabTarget });
      if (isCompact && tabTarget) usePanelStore.getState().showMobileAgent();
    },
    [isCompact, preferences],
  );
}

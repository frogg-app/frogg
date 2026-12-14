import type { Href } from "expo-router";
import type { NavigateToWorkspaceInput } from "@/stores/navigation-active-workspace-store/navigation";
import {
  buildHostRootRoute,
  buildHostWorkspaceOpenRoute,
  buildSettingsHostSectionRoute,
  isHostSectionSlug,
} from "@/utils/host-routes";

type NotificationData = Record<string, unknown> | null | undefined;
type NotificationRoute = Extract<Href, string>;

function readNonEmptyString(data: NotificationData, key: string): string | null {
  const value = data?.[key];
  if (typeof value !== "string") {
    return null;
  }
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

export function resolveNotificationTarget(data: NotificationData): {
  serverId: string | null;
  agentId: string | null;
  workspaceId: string | null;
  terminalId: string | null;
} {
  return {
    serverId: readNonEmptyString(data, "serverId"),
    agentId: readNonEmptyString(data, "agentId"),
    workspaceId: readNonEmptyString(data, "workspaceId"),
    terminalId: readNonEmptyString(data, "terminalId"),
  };
}

/** A terminal notification opens its terminal tab the way the app does, or null for any other. */
export function resolveNotificationTerminalNavigation(
  data: NotificationData,
): NavigateToWorkspaceInput | null {
  const { serverId, agentId, workspaceId, terminalId } = resolveNotificationTarget(data);
  if (agentId || !serverId || !workspaceId || !terminalId) {
    return null;
  }
  return { serverId, workspaceId, target: { kind: "terminal", terminalId } };
}

export function buildNotificationRoute(data: NotificationData): NotificationRoute {
  const { serverId, agentId, workspaceId, terminalId } = resolveNotificationTarget(data);
  if (serverId && workspaceId && agentId) {
    return buildHostWorkspaceOpenRoute(serverId, workspaceId, `agent:${agentId}`);
  }
  if (serverId && workspaceId && terminalId) {
    return buildHostWorkspaceOpenRoute(serverId, workspaceId, `terminal:${terminalId}`);
  }
  // A host notification that names a settings section (a storage alert) opens it.
  const section = readNonEmptyString(data, "section");
  if (serverId && section && isHostSectionSlug(section)) {
    return buildSettingsHostSectionRoute(serverId, section);
  }
  if (serverId) {
    return buildHostRootRoute(serverId);
  }
  return "/" as const;
}

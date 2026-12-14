import type { HostRuntimeConnectionStatus } from "@/runtime/host-runtime";

/**
 * The line above a parent's subagents. Only a confirmed disconnect gets one: while a host is
 * starting up or reconnecting the rows are still right, and a "Connecting" line under every
 * parent said more about the sidebar than about the host.
 */
export function sidebarConnectionMessage(status: HostRuntimeConnectionStatus | undefined) {
  switch (status) {
    case "offline":
    case "error":
      return "subagents.offline";
    default:
      return null;
  }
}

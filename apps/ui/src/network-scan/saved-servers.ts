import type { HostRuntimeConnectionStatus } from "@/runtime/host-runtime";
import type { HostProfile } from "@/types/host-connection";
import type { DiscoveredServer } from "./types";

/**
 * Whether a scanned daemon is already in the host list, so listing it again would look like a
 * second machine. A saved host that is offline still shows when it answers at an address we do
 * not have, since connecting there is how its new address gets added.
 */
export function isSavedServer(
  server: Pick<DiscoveredServer, "serverId" | "endpoint">,
  hosts: readonly Pick<HostProfile, "serverId" | "connections">[],
  statuses: ReadonlyMap<string, HostRuntimeConnectionStatus>,
): boolean {
  return hosts.some((host) => {
    if (server.serverId && host.serverId !== server.serverId) return false;
    if (server.serverId && statuses.get(host.serverId) === "online") return true;
    return host.connections.some(
      (connection) => connection.type === "directTcp" && connection.endpoint === server.endpoint,
    );
  });
}

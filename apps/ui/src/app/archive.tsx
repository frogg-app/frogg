import { useLocalSearchParams } from "expo-router";
import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { ArchiveScreen } from "@/archive/archive-screen";

/** `/archive`: archived workspaces and chats, optionally pinned to one host with `serverId`. */
export default function ArchiveRoute() {
  const params = useLocalSearchParams<{ serverId?: string; tab?: string }>();
  const raw = Array.isArray(params.serverId) ? params.serverId[0] : params.serverId;
  const tab = Array.isArray(params.tab) ? params.tab[0] : params.tab;
  return (
    <HostRouteBootstrapBoundary>
      <ArchiveScreen
        serverId={raw?.trim() || null}
        initialTab={tab === "chats" || (!tab && raw) ? "chats" : "workspaces"}
      />
    </HostRouteBootstrapBoundary>
  );
}

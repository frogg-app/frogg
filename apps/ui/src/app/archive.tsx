import { useLocalSearchParams } from "expo-router";
import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { ArchivedChatsScreen } from "@/archive/archived-chats-screen";

/** `/archive`: Archive › Chats, optionally pinned to one host with `serverId`. */
export default function ArchiveRoute() {
  const params = useLocalSearchParams<{ serverId?: string }>();
  const raw = Array.isArray(params.serverId) ? params.serverId[0] : params.serverId;
  return (
    <HostRouteBootstrapBoundary>
      <ArchivedChatsScreen serverId={raw?.trim() || null} />
    </HostRouteBootstrapBoundary>
  );
}

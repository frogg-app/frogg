import { useLocalSearchParams } from "expo-router";
import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { HostsScreen } from "@/hosts-page/hosts-screen";

/** `/hosts`: the rail's Hosts page, optionally opened on one host with `serverId`. */
export default function HostsRoute() {
  const params = useLocalSearchParams<{ serverId?: string }>();
  const raw = Array.isArray(params.serverId) ? params.serverId[0] : params.serverId;
  return (
    <HostRouteBootstrapBoundary>
      <HostsScreen activeServerId={raw?.trim() || null} />
    </HostRouteBootstrapBoundary>
  );
}

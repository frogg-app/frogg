import { useLocalSearchParams } from "expo-router";
import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { useHosts } from "@/runtime/host-runtime";
import { StorageScreen } from "@/storage/storage-screen";

/** `/storage`: the rail's Storage page, for `serverId` or the first host. */
export default function StorageRoute() {
  const params = useLocalSearchParams<{ serverId?: string }>();
  const raw = Array.isArray(params.serverId) ? params.serverId[0] : params.serverId;
  const hosts = useHosts();
  const serverId = raw?.trim() || hosts[0]?.serverId || "";
  return (
    <HostRouteBootstrapBoundary>
      <StorageScreen serverId={serverId} />
    </HostRouteBootstrapBoundary>
  );
}

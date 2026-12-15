import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { PluginsScreen } from "@/plugins/plugins-screen";

/** `/plugins`: the plugins manager as a full page. */
export default function PluginsRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <PluginsScreen />
    </HostRouteBootstrapBoundary>
  );
}

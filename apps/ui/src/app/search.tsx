import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { SearchPageScreen } from "@/search-page/search-page-screen";

/** `/search`: the rail's Search page. */
export default function SearchRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <SearchPageScreen />
    </HostRouteBootstrapBoundary>
  );
}

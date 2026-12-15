import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { FilesPageScreen } from "@/files-page/files-page-screen";

/** `/files`: full-page Files view for the selected workspace. */
export default function FilesRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <FilesPageScreen />
    </HostRouteBootstrapBoundary>
  );
}

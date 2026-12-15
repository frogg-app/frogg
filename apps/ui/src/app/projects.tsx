import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { ProjectsPageScreen } from "@/screens/projects-page-screen";

/** `/projects`: the rail's Projects page, project cards across every host. */
export default function ProjectsRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <ProjectsPageScreen />
    </HostRouteBootstrapBoundary>
  );
}

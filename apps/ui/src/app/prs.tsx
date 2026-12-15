import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { PrsPageScreen } from "@/prs-page/prs-page-screen";

/** `/prs`: PRs & CI for the open workspace. */
export default function PrsRoute() {
  return (
    <HostRouteBootstrapBoundary>
      <PrsPageScreen />
    </HostRouteBootstrapBoundary>
  );
}

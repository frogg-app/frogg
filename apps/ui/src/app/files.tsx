import { useMemo } from "react";
import { useLocalSearchParams } from "expo-router";
import { HostRouteBootstrapBoundary } from "@/components/host-route-bootstrap-boundary";
import { FilesPageScreen } from "@/files-page/files-page-screen";

/** `/files`: full-page Files view for the open workspace, or `server` + `workspace` picked here. */
export default function FilesRoute() {
  const params = useLocalSearchParams<{ server?: string; workspace?: string }>();
  const server = typeof params.server === "string" ? params.server : null;
  const workspace = typeof params.workspace === "string" ? params.workspace : null;
  const pick = useMemo(
    () => (server && workspace ? { serverId: server, workspaceId: workspace } : null),
    [server, workspace],
  );
  return (
    <HostRouteBootstrapBoundary>
      <FilesPageScreen pick={pick} />
    </HostRouteBootstrapBoundary>
  );
}

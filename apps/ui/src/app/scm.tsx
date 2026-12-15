import { useLocalSearchParams } from "expo-router";
import { ScmPageScreen } from "@/scm-page/scm-page-screen";
import { normalizeProjectSettingsRouteId } from "@/utils/host-routes";

export default function ScmPageRoute() {
  const params = useLocalSearchParams<{
    server?: string | string[];
    workspace?: string | string[];
  }>();
  return (
    <ScmPageScreen
      serverId={normalizeProjectSettingsRouteId(params.server)}
      workspaceId={normalizeProjectSettingsRouteId(params.workspace)}
    />
  );
}

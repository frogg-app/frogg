import { useCallback, useMemo } from "react";
import { router } from "expo-router";
import { Archive } from "lucide-react-native";
import { useTranslation } from "react-i18next";
import { Button } from "@/components/ui/button";
import { useHosts } from "@/runtime/host-runtime";
import { useHostFeatureMap } from "@/runtime/host-features";

/** Opens Archive › Chats; shown only when a connected host can browse archived chats. */
export function ArchivedChatsLink({ serverId = null }: { serverId?: string | null }) {
  const { t } = useTranslation();
  const hosts = useHosts();
  const serverIds = useMemo(() => hosts.map((host) => host.serverId), [hosts]);
  const supported = useHostFeatureMap(serverIds, "archivedChats");
  const available = serverId
    ? supported.get(serverId) === true
    : [...supported.values()].some(Boolean);
  const handlePress = useCallback(() => {
    router.push(serverId ? { pathname: "/archive", params: { serverId } } : "/archive");
  }, [serverId]);
  if (!available) return null;
  return (
    <Button
      variant="ghost"
      size="sm"
      leftIcon={Archive}
      onPress={handlePress}
      testID="open-archived-chats"
    >
      {t("archive.chats.open")}
    </Button>
  );
}

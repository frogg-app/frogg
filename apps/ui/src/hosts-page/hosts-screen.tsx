import { useCallback, useMemo, useState, type ReactElement } from "react";
import { Settings } from "lucide-react-native";
import { ScrollView, Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { MenuHeader } from "@/components/headers/menu-header";
import { Button } from "@/components/ui/button";
import { HostsPanel } from "@/components/hosts/hosts-dialog";
import { NetworkServersList } from "@/components/network-servers-list";
import { PairDeviceModal } from "@/desktop/components/pair-device-modal";
import { openAddHostFlow } from "@/hosts/add-host-flow";
import { openHostSettings } from "@/navigation/settings-navigation";
import { useHosts } from "@/runtime/host-runtime";
import { HostOverviewPage } from "@/screens/settings/host-page";
import { HostResourcesPage } from "@/screens/settings/host-resources-section";

/**
 * `/hosts`: the rail's Hosts page. Hosts and ways to add one on the left; the selected host's
 * overview (status and load) on the right, with a big button to the host's settings.
 */
export function HostsScreen({ activeServerId }: { activeServerId: string | null }): ReactElement {
  const { t } = useTranslation();
  const hosts = useHosts();
  const [picked, setPicked] = useState<string | null>(null);
  const selected =
    hosts.find((h) => h.serverId === picked)?.serverId ??
    hosts.find((h) => h.serverId === activeServerId)?.serverId ??
    hosts[0]?.serverId ??
    null;
  const selectedHost = hosts.find((h) => h.serverId === selected) ?? null;
  const [pairOpen, setPairOpen] = useState(false);
  const openPair = useCallback(() => setPairOpen(true), []);
  const openSettings = useCallback(() => {
    if (selected) openHostSettings(selected);
  }, [selected]);
  const closePair = useCallback(() => setPairOpen(false), []);
  const handleConnected = useCallback((result: { serverId: string }) => {
    setPicked(result.serverId);
  }, []);
  const networkList = useMemo(
    () => <NetworkServersList onConnected={handleConnected} testID="hosts-page-scan" />,
    [handleConnected],
  );

  return (
    <View style={styles.root} testID="hosts-page">
      <MenuHeader title={t("sidebar.hostsMenu.trigger")} />
      <View style={styles.columns}>
        <ScrollView style={styles.list} contentContainerStyle={styles.listContent}>
          <HostsPanel
            activeServerId={activeServerId}
            selectedServerId={selected}
            onOpenHost={setPicked}
            onAdd={openAddHostFlow}
            middle={networkList}
          />
        </ScrollView>
        <ScrollView style={styles.detail} contentContainerStyle={styles.detailContent}>
          {selectedHost ? (
            <View key={selectedHost.serverId}>
              <Button
                variant="default"
                size="lg"
                leftIcon={Settings}
                onPress={openSettings}
                style={styles.settingsButton}
                testID="hosts-page-settings"
              >
                {t("hostsPage.settings")}
              </Button>
              <View style={styles.detailHeader}>
                <Text style={styles.eyebrow}>{t("hostsPage.eyebrow")}</Text>
                <View style={styles.actions}>
                  <Button size="sm" onPress={openPair} testID="hosts-page-pair">
                    {t("settings.host.pairDevices.rowTitle")}
                  </Button>
                </View>
              </View>
              <HostOverviewPage serverId={selectedHost.serverId} />
              <HostResourcesPage serverId={selectedHost.serverId} />
              <PairDeviceModal
                serverId={selectedHost.serverId}
                visible={pairOpen}
                onClose={closePair}
                testID="hosts-page-pair-modal"
              />
            </View>
          ) : (
            <Text style={styles.empty}>{t("hostsPage.empty")}</Text>
          )}
        </ScrollView>
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  root: { flex: 1, backgroundColor: theme.colors.surface0 },
  columns: {
    flex: 1,
    flexDirection: { xs: "column", md: "row" },
  },
  list: {
    flexGrow: 0,
    width: { xs: "100%", md: 340 },
    borderRightWidth: { xs: 0, md: 1 },
    borderColor: theme.colors.border,
  },
  listContent: { padding: theme.spacing[4] },
  detail: { flex: 1 },
  detailContent: {
    padding: theme.spacing[6],
    maxWidth: 900,
    width: "100%",
  },
  detailHeader: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    marginBottom: theme.spacing[2],
  },
  settingsButton: { marginBottom: theme.spacing[4] },
  eyebrow: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  actions: { flexDirection: "row", gap: theme.spacing[2] },
  empty: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
}));

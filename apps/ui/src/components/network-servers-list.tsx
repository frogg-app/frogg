import { useCallback, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { RefreshCw } from "lucide-react-native";
import type { HostProfile } from "@/types/host-connection";
import {
  useHostMutations,
  useHostRuntimeConnectionStatuses,
  useHosts,
} from "@/runtime/host-runtime";
import { useNetworkScan } from "@/network-scan/use-network-scan";
import { useLocalDaemon } from "@/network-scan/use-local-daemon";
import { isNetworkScanEnabled } from "@/network-scan/discovery";
import type { DiscoveredServer } from "@/network-scan/types";
import { openAddHostFlow } from "@/hosts/add-host-flow";
import { isSavedServer } from "@/network-scan/saved-servers";
import { resolveDiscoveredConnectionAction } from "@/network-scan/connection-action";
import { Button } from "@/components/ui/button";
import { LoadingSpinner } from "@/components/ui/loading-spinner";
import {
  formatConnectionFailureMessage,
  isCredentialRequiredError,
} from "./add-host-connection-errors";
import { useDirectConnectionErrorLabels } from "./use-direct-connection-error-labels";
import type { Theme } from "@/styles/theme";

const ThemedSpinner = withUnistyles(LoadingSpinner);
const mutedSpinnerMapping = (theme: Theme) => ({
  color: theme.colors.foregroundMuted,
});

export interface NetworkServerConnectedResult {
  profile: HostProfile;
  serverId: string;
  hostname: string | null;
  isNewHost: boolean;
}

export interface NetworkServersListProps {
  onConnected: (result: NetworkServerConnectedResult) => void;
  testID?: string;
}

const styles = StyleSheet.create((theme) => ({
  stack: {
    marginTop: theme.spacing[4],
    gap: theme.spacing[6],
  },
  section: {
    gap: theme.spacing[3],
  },
  header: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: theme.spacing[2],
  },
  title: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  statusRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  statusText: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    flexShrink: 1,
  },
  row: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    paddingVertical: theme.spacing[3],
    paddingHorizontal: theme.spacing[4],
    borderRadius: theme.borderRadius.xl,
    backgroundColor: theme.colors.surface2,
    borderWidth: 1,
    borderColor: theme.colors.border,
  },
  rowBody: {
    flex: 1,
    minWidth: 0,
  },
  rowTitle: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
  },
  rowSubtext: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.base,
    marginTop: theme.spacing[1],
  },
  rowError: {
    color: theme.colors.destructive,
    fontSize: theme.fontSize.base,
    marginTop: theme.spacing[1],
  },
  rowHint: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    marginTop: theme.spacing[1],
  },
  badge: {
    paddingHorizontal: theme.spacing[3],
    paddingVertical: theme.spacing[1],
    borderRadius: theme.borderRadius.full,
    backgroundColor: theme.colors.surface3,
  },
  badgeText: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
  },
}));

const HINT_TEST_ID = {
  upgrade: "upgrade",
  blocked: "origin",
  pair: "pairing",
} as const;
const HINT_KEY = {
  upgrade: "pairing.networkScan.upgradeHint",
  blocked: "pairing.networkScan.originBlockedHint",
  pair: "pairing.networkScan.pairingHint",
} as const;
const BADGE_KEY = {
  upgrade: "pairing.networkScan.needsUpgrade",
  blocked: "pairing.networkScan.originBlocked",
  pair: "pairing.networkScan.needsPairing",
} as const;

function openPairLink() {
  openAddHostFlow("pair-link");
}

function describeServer(server: DiscoveredServer): {
  title: string;
  subtext: string;
} {
  const details = [server.endpoint];
  if (server.version) details.push(`v${server.version}`);
  return {
    title: server.hostname ?? server.endpoint,
    subtext: details.join(" · "),
  };
}

function NetworkServerRow({
  server,
  onConnected,
}: {
  server: DiscoveredServer;
  onConnected: (result: NetworkServerConnectedResult) => void;
}) {
  const { t } = useTranslation();
  const hosts = useHosts();
  const { probeAndUpsertDirectConnection } = useHostMutations();
  const labels = useDirectConnectionErrorLabels();
  const [isConnecting, setIsConnecting] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [needsPairing, setNeedsPairing] = useState(false);
  const { title, subtext } = describeServer(server);

  const handleConnect = useCallback(async () => {
    if (isConnecting) return;
    setIsConnecting(true);
    setError(null);
    try {
      const result = await probeAndUpsertDirectConnection({
        endpoint: server.endpoint,
        useTls: false,
      });
      const isNewHost = !hosts.some((host) => host.serverId === result.serverId);
      onConnected({ ...result, isNewHost });
    } catch (connectError) {
      if (isCredentialRequiredError(connectError)) {
        setNeedsPairing(true);
        return;
      }
      setError(
        formatConnectionFailureMessage({
          endpoint: server.endpoint,
          error: connectError,
          labels,
          detailsLabel: (detail) => t("pairing.direct.errors.details", { detail }),
        }),
      );
    } finally {
      setIsConnecting(false);
    }
  }, [
    hosts,
    isConnecting,
    labels,
    onConnected,
    probeAndUpsertDirectConnection,
    server.endpoint,
    t,
  ]);

  const handlePress = useCallback(() => {
    void handleConnect();
  }, [handleConnect]);

  const connectionAction = resolveDiscoveredConnectionAction(server);
  // Known pre-0.6 daemons need an upgrade before connection or pairing.
  if (connectionAction !== "connect") {
    return (
      <View style={styles.row} testID={`network-server-${server.endpoint}`}>
        <View style={styles.rowBody}>
          <Text style={styles.rowTitle} numberOfLines={1}>
            {title}
          </Text>
          <Text style={styles.rowSubtext} numberOfLines={1}>
            {subtext}
          </Text>
          <Text
            style={styles.rowHint}
            testID={`network-server-${server.endpoint}-${HINT_TEST_ID[connectionAction]}-hint`}
          >
            {t(HINT_KEY[connectionAction], { version: server.version })}
          </Text>
        </View>
        <View style={styles.badge}>
          <Text style={styles.badgeText}>{t(BADGE_KEY[connectionAction])}</Text>
        </View>
      </View>
    );
  }

  if (needsPairing) {
    return (
      <View style={styles.row} testID={`network-server-${server.endpoint}`}>
        <View style={styles.rowBody}>
          <Text style={styles.rowTitle} numberOfLines={1}>
            {title}
          </Text>
          <Text style={styles.rowSubtext} numberOfLines={1}>
            {`${subtext} · ${t("pairing.networkScan.needsPairing")}`}
          </Text>
          <Text
            style={styles.rowHint}
            testID={`network-server-${server.endpoint}-${HINT_TEST_ID.pair}-hint`}
          >
            {t("pairing.networkScan.pairingHint")}
          </Text>
        </View>
        <Button
          variant="secondary"
          size="sm"
          onPress={openPairLink}
          testID={`network-server-${server.endpoint}-pair-link`}
        >
          {t("sidebar.hostsMenu.options.pairLink.title")}
        </Button>
      </View>
    );
  }

  return (
    <View style={styles.row} testID={`network-server-${server.endpoint}`}>
      <View style={styles.rowBody}>
        <Text style={styles.rowTitle} numberOfLines={1}>
          {title}
        </Text>
        <Text style={styles.rowSubtext} numberOfLines={1}>
          {subtext}
        </Text>
        {error ? <Text style={styles.rowError}>{error}</Text> : null}
      </View>
      <Button variant="secondary" size="sm" onPress={handlePress} loading={isConnecting}>
        {isConnecting ? t("pairing.networkScan.connecting") : t("pairing.networkScan.connect")}
      </Button>
    </View>
  );
}

/** Tells whether a found daemon is already one of the saved hosts. */
function useIsSavedServer(): (server: DiscoveredServer) => boolean {
  const hosts = useHosts();
  const serverIds = useMemo(() => hosts.map((host) => host.serverId), [hosts]);
  const statuses = useHostRuntimeConnectionStatuses(serverIds);
  return useCallback((server) => isSavedServer(server, hosts, statuses), [hosts, statuses]);
}

/** A daemon running on this machine, found without touching the network. */
function LocalDaemonSection({
  server,
  onConnected,
}: {
  server: DiscoveredServer;
  onConnected: (result: NetworkServerConnectedResult) => void;
}) {
  const { t } = useTranslation();
  return (
    <View style={styles.section} testID="local-daemon">
      <View style={styles.header}>
        <Text style={styles.title}>{t("pairing.localDaemon.title")}</Text>
      </View>
      <NetworkServerRow server={server} onConnected={onConnected} />
    </View>
  );
}

/** "Servers on your network": daemons found by sweeping the local subnets. */
function NetworkScanSection({
  onConnected,
}: {
  onConnected: (result: NetworkServerConnectedResult) => void;
}) {
  const { t } = useTranslation();
  const scan = useNetworkScan();
  const isSaved = useIsSavedServer();
  const servers = scan.servers.filter((server) => !isSaved(server));

  return (
    <View style={styles.section} testID="network-scan">
      <View style={styles.header}>
        <Text style={styles.title}>{t("pairing.networkScan.title")}</Text>
        {scan.status === "scanning" ? (
          <Button variant="ghost" size="sm" onPress={scan.cancel}>
            {t("common.actions.cancel")}
          </Button>
        ) : (
          <Button variant="ghost" size="sm" leftIcon={RefreshCw} onPress={scan.rescan}>
            {t("pairing.networkScan.rescan")}
          </Button>
        )}
      </View>
      {scan.status === "scanning" ? (
        <View style={styles.statusRow}>
          <ThemedSpinner uniProps={mutedSpinnerMapping} />
          <Text style={styles.statusText}>{t("pairing.networkScan.searching")}</Text>
        </View>
      ) : null}
      {scan.status === "done" && scan.servers.length === 0 ? (
        <Text style={styles.statusText}>{t("pairing.networkScan.empty")}</Text>
      ) : null}
      {scan.status === "done" && scan.servers.length > 0 && servers.length === 0 ? (
        <Text style={styles.statusText}>{t("pairing.networkScan.allAdded")}</Text>
      ) : null}
      {servers.map((server) => (
        <NetworkServerRow key={server.endpoint} server={server} onConnected={onConnected} />
      ))}
      {scan.status === "cancelled" ? (
        <Text style={styles.statusText}>{t("pairing.networkScan.cancelled")}</Text>
      ) : null}
      {scan.status === "failed" ? (
        <Text style={styles.rowError}>{t("pairing.networkScan.failed")}</Text>
      ) : null}
    </View>
  );
}

/**
 * Daemons this device can offer to connect to without being told an address:
 * one running on this machine, and — unless the brand turned local-network
 * scanning off at build time — those found on the local subnets. With scanning
 * off nothing is scanned and nothing invites the user to scan; the whole block
 * disappears when there is also no local daemon.
 */
export function NetworkServersList({ onConnected, testID }: NetworkServersListProps) {
  // Nothing is said while the local check runs, and nothing is said when there
  // is no local daemon: an absent daemon is the ordinary case, not a failure.
  const local = useLocalDaemon();
  const isSaved = useIsSavedServer();
  const localServer =
    local.status === "found" && local.server && !isSaved(local.server) ? local.server : null;
  if (!localServer && !isNetworkScanEnabled) return null;

  return (
    <View style={styles.stack} testID={testID ?? "network-servers"}>
      {localServer ? <LocalDaemonSection server={localServer} onConnected={onConnected} /> : null}
      {isNetworkScanEnabled ? <NetworkScanSection onConnected={onConnected} /> : null}
    </View>
  );
}

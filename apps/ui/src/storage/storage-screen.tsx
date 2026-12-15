/**
 * The rail's Storage page: a full-screen view of one host's disk and Frogg-owned storage.
 * The left column summarises the volume and each category; the right side shows summary
 * tiles above the host Resources section (metrics, cleanup, storage alerts) from Settings.
 */
import { useCallback, useMemo, useState } from "react";
import { Pressable, ScrollView, Text, View } from "react-native";
import { router } from "expo-router";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { useIsFocused } from "@react-navigation/native";
import { useQueryClient } from "@tanstack/react-query";
import { RotateCw } from "lucide-react-native";
import Svg, { Circle } from "react-native-svg";
import { MenuHeader } from "@/components/headers/menu-header";
import { Button } from "@/components/ui/button";
import { useFetchQuery } from "@/data/query";
import { i18n } from "@/localisation/i18next";
import { useHostFeature } from "@/runtime/host-features";
import { useHostRuntimeClient, useHostRuntimeIsConnected, useHosts } from "@/runtime/host-runtime";
import { HostResourcesPage } from "@/screens/settings/host-resources-section";
import { formatBytes } from "@/screens/settings/daemon-update-progress";
import {
  HOST_METRICS_POLL_MS,
  isKnownStorageCategoryId,
  sortStorageCategories,
  totalStorageBytes,
  usageFraction,
} from "@/screens/settings/host-resources-view";
import type { Theme } from "@/styles/theme";

const RING = 44;
const STROKE = 5;
const R = (RING - STROKE) / 2;
const C = 2 * Math.PI * R;

const DiskRing = withUnistyles(
  ({ fraction, track, arc }: { fraction: number; track: string; arc: string }) => (
    <Svg width={RING} height={RING}>
      <Circle cx={RING / 2} cy={RING / 2} r={R} stroke={track} strokeWidth={STROKE} fill="none" />
      <Circle
        cx={RING / 2}
        cy={RING / 2}
        r={R}
        stroke={arc}
        strokeWidth={STROKE}
        fill="none"
        strokeDasharray={`${C * Math.min(Math.max(fraction, 0), 1)} ${C}`}
        strokeLinecap="round"
        transform={`rotate(-90 ${RING / 2} ${RING / 2})`}
      />
    </Svg>
  ),
  (theme: Theme) => ({ track: theme.colors.surface3, arc: theme.colors.accent }),
);

export function StorageScreen({ serverId }: { serverId: string }) {
  const { t } = useTranslation();
  const hosts = useHosts();
  const label = hosts.find((h) => h.serverId === serverId)?.label ?? serverId;
  const client = useHostRuntimeClient(serverId);
  const isConnected = useHostRuntimeIsConnected(serverId);
  const supported = useHostFeature(serverId, "hostResources");
  const isFocused = useIsFocused();
  const queryClient = useQueryClient();
  const [rescanning, setRescanning] = useState(false);
  const enabled = Boolean(client) && supported && isConnected;

  // Same keys as the embedded Resources section, so both share one cache entry.
  const storage = useFetchQuery({
    queryKey: ["host-resources", serverId, "storage"],
    queryFn: async () => {
      if (!client) throw new Error(i18n.t("common.errors.daemonClientUnavailable"));
      const payload = await client.listOwnedStorage();
      if (payload.error) throw new Error(payload.error);
      return payload;
    },
    enabled,
    dataShape: "value",
    staleTimeMs: 60_000,
    retry: false,
  });
  const metrics = useFetchQuery({
    queryKey: ["host-resources", serverId, "metrics"],
    queryFn: async () => {
      if (!client) throw new Error(i18n.t("common.errors.daemonClientUnavailable"));
      const payload = await client.getHostMetrics();
      if (payload.error || !payload.metrics) {
        throw new Error(payload.error ?? t("settings.host.resources.metricsUnavailable"));
      }
      return payload.metrics;
    },
    enabled: enabled && isFocused,
    dataShape: "value",
    staleTimeMs: HOST_METRICS_POLL_MS,
    refetchInterval: isFocused ? HOST_METRICS_POLL_MS : false,
    retry: 1,
  });

  const handleRescan = useCallback(async () => {
    if (!client) return;
    setRescanning(true);
    try {
      await client.listOwnedStorage({ refresh: true });
    } catch {
      // The refetch below surfaces the error state.
    } finally {
      await queryClient.invalidateQueries({
        queryKey: ["host-resources", serverId],
      });
      setRescanning(false);
    }
  }, [client, queryClient, serverId]);
  const onRescan = useCallback(() => void handleRescan(), [handleRescan]);
  const rescanButton = useMemo(
    () => (
      <Button
        variant="secondary"
        size="sm"
        leftIcon={RotateCw}
        onPress={onRescan}
        disabled={!enabled || rescanning}
        testID="storage-rescan"
      >
        {rescanning ? t("storage.rescanning") : t("storage.rescan")}
      </Button>
    ),
    [enabled, onRescan, rescanning, t],
  );

  const categories = useMemo(
    () => sortStorageCategories(storage.data?.categories ?? []).filter((c) => c.exists),
    [storage.data],
  );
  const total = totalStorageBytes(categories);
  const reclaimable = categories.reduce((sum, c) => sum + (c.reclaimableBytes ?? 0), 0);
  const disk = metrics.data?.disk ?? null;
  const diskFraction = disk ? (usageFraction(disk.usedBytes, disk.totalBytes) ?? 0) : 0;
  const categoryLabel = (id: string) =>
    isKnownStorageCategoryId(id) ? t(`settings.host.resources.categories.${id}`) : id;
  const placeholder = storage.isLoading ? t("storage.loading") : "-";

  return (
    <View style={styles.container} testID="storage-screen">
      <MenuHeader title={t("storage.title", { host: label })} rightContent={rescanButton} />
      <View style={styles.body}>
        <ScrollView style={styles.side} contentContainerStyle={styles.sideContent}>
          <Text style={styles.sectionLabel}>{t("storage.host")}</Text>
          {hosts.length > 1 ? (
            <View testID="storage-host-list">
              {hosts.map((host) => (
                <StorageHostRow
                  key={host.serverId}
                  serverId={host.serverId}
                  label={host.label ?? host.serverId}
                  active={host.serverId === serverId}
                />
              ))}
            </View>
          ) : null}
          <View style={styles.hostCard} testID="storage-host-card">
            <DiskRing fraction={diskFraction} />
            <View style={styles.flex}>
              <Text style={styles.hostName} numberOfLines={1}>
                {label}
              </Text>
              <Text style={styles.muted} numberOfLines={1}>
                {disk
                  ? t("storage.diskFree", {
                      free: formatBytes(disk.freeBytes),
                      total: formatBytes(disk.totalBytes),
                    })
                  : placeholder}
              </Text>
            </View>
            {disk ? <Text style={styles.pill}>{Math.round(diskFraction * 100)}%</Text> : null}
          </View>
          <View style={styles.rowBetween}>
            <Text style={styles.sectionLabel}>{t("storage.byCategory")}</Text>
            <Text style={styles.muted}>{formatBytes(total.bytes)}</Text>
          </View>
          {categories.length === 0 ? (
            <Text style={styles.muted}>
              {storage.error ? String(storage.error.message) : placeholder}
            </Text>
          ) : (
            categories.map((c) => (
              <View key={c.id} style={styles.catRow} testID={`storage-category-${c.id}`}>
                <View style={styles.catText}>
                  <Text style={styles.catName} numberOfLines={1}>
                    {categoryLabel(c.id)}
                  </Text>
                  <Text style={styles.catSize}>
                    {formatBytes(c.bytes)}
                    {c.truncated ? "+" : ""}
                  </Text>
                </View>
                <View style={styles.bar}>
                  <View
                    style={[
                      styles.barFill,
                      {
                        width: `${total.bytes ? Math.max((c.bytes / total.bytes) * 100, 1) : 0}%`,
                      },
                    ]}
                  />
                </View>
              </View>
            ))
          )}
        </ScrollView>
        <ScrollView style={styles.flex} contentContainerStyle={styles.mainContent}>
          <View style={styles.tiles}>
            <Tile
              label={t("storage.tiles.managed")}
              value={storage.data ? formatBytes(total.bytes) : placeholder}
              testID="storage-tile-managed"
            />
            <Tile
              label={t("storage.tiles.reclaimable")}
              value={storage.data ? formatBytes(reclaimable) : placeholder}
              accent
              testID="storage-tile-reclaimable"
            />
            <Tile
              label={t("storage.tiles.free")}
              value={disk ? formatBytes(disk.freeBytes) : placeholder}
              testID="storage-tile-free"
            />
          </View>
          <View style={styles.embedded}>
            <HostResourcesPage serverId={serverId} />
          </View>
        </ScrollView>
      </View>
    </View>
  );
}

function StorageHostRow({
  serverId,
  label,
  active,
}: {
  serverId: string;
  label: string;
  active: boolean;
}) {
  const onPress = useCallback(() => router.setParams({ serverId }), [serverId]);
  return (
    <Pressable
      onPress={onPress}
      style={active ? styles.hostRowActive : styles.hostRow}
      testID={`storage-host-${serverId}`}
    >
      <Text style={active ? styles.hostName : styles.muted} numberOfLines={1}>
        {label}
      </Text>
    </Pressable>
  );
}

function Tile(props: { label: string; value: string; accent?: boolean; testID: string }) {
  return (
    <View style={styles.tile} testID={props.testID}>
      <Text style={[styles.tileLabel, props.accent && styles.accentText]}>{props.label}</Text>
      <Text style={[styles.tileValue, props.accent && styles.accentText]}>{props.value}</Text>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  container: { flex: 1, backgroundColor: theme.colors.surface0 },
  body: { flex: 1, flexDirection: { xs: "column", md: "row" } },
  flex: { flex: 1, minWidth: 0 },
  side: {
    flexGrow: 0,
    width: { xs: "100%", md: 260 },
    borderRightWidth: { xs: 0, md: 1 },
    borderColor: theme.colors.border,
  },
  sideContent: { padding: theme.spacing[4], gap: theme.spacing[2] },
  sectionLabel: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  muted: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  hostCard: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface1,
    marginBottom: theme.spacing[3],
  },
  hostRow: {
    paddingVertical: theme.spacing[1],
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
  },
  hostRowActive: {
    paddingVertical: theme.spacing[1],
    paddingHorizontal: theme.spacing[2],
    borderRadius: theme.borderRadius.md,
    backgroundColor: theme.colors.surface2,
  },
  hostName: { color: theme.colors.foreground, fontSize: theme.fontSize.base },
  pill: {
    color: theme.colors.accent,
    fontSize: theme.fontSize.sm,
    borderWidth: 1,
    borderColor: theme.colors.accent,
    borderRadius: theme.borderRadius.full,
    paddingHorizontal: theme.spacing[2],
  },
  rowBetween: {
    flexDirection: "row",
    justifyContent: "space-between",
    alignItems: "center",
  },
  catRow: { gap: theme.spacing[1], paddingVertical: theme.spacing[1] },
  catText: {
    flexDirection: "row",
    justifyContent: "space-between",
    gap: theme.spacing[2],
  },
  catName: {
    flex: 1,
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  catSize: { color: theme.colors.foregroundMuted, fontSize: theme.fontSize.sm },
  bar: {
    height: 4,
    borderRadius: 2,
    backgroundColor: theme.colors.surface2,
    overflow: "hidden",
  },
  barFill: { height: 4, borderRadius: 2, backgroundColor: theme.colors.accent },
  mainContent: {
    padding: { xs: theme.spacing[3], md: theme.spacing[6] },
    gap: theme.spacing[4],
    maxWidth: 960,
    width: "100%",
  },
  tiles: { flexDirection: "row", flexWrap: "wrap", gap: theme.spacing[3] },
  tile: {
    flexGrow: 1,
    flexBasis: 180,
    padding: theme.spacing[4],
    borderRadius: theme.borderRadius.lg,
    backgroundColor: theme.colors.surface1,
    gap: theme.spacing[1],
  },
  tileLabel: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  tileValue: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize["2xl"],
    fontWeight: "600",
  },
  accentText: { color: theme.colors.accent },
  embedded: {},
}));

import { router, usePathname } from "expo-router";
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { createPortal } from "react-dom";
import { Animated, Easing, Pressable, Text, View } from "react-native";
import { useSafeAreaInsets } from "react-native-safe-area-context";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import {
  HEADER_INNER_HEIGHT_MOBILE,
  HEADER_TOP_PADDING_MOBILE,
  useIsCompactFormFactor,
} from "@/constants/layout";
import { isWeb } from "@/constants/platform";
import { getOverlayRoot, OVERLAY_Z } from "@/lib/overlay-root";
import { getHostRuntimeStore, useHosts } from "@/runtime/host-runtime";
import { buildSettingsHostRoute, buildSettingsHostSectionRoute } from "@/utils/host-routes";
import {
  formatOfflineDuration,
  reconcileConnectionNotices,
  type ConnectionNotice,
  type ConnectionNoticeHostInput,
} from "./connection-notice-model";

const TICK_MS = 1_000;

/**
 * Daemon connection feedback outside any one screen. Wide layouts: a card in the bottom-right
 * corner per host that dropped after being online, ticking the offline duration, then a brief
 * "Reconnected" confirmation. A host whose daemon refuses this app's credential gets a card that
 * stays until it is paired again, on every layout and platform: compact layouts and native show
 * only that card, under the header, and keep the agent panel's top toast for a dropped connection.
 */
export function ConnectionNoticeHost() {
  const isCompact = useIsCompactFormFactor();
  const isCorner = !isCompact && isWeb && typeof document !== "undefined";
  return <ConnectionNoticeStack placement={isCorner ? "corner" : "top"} />;
}

function ConnectionNoticeStack({ placement }: { placement: "corner" | "top" }) {
  const insets = useSafeAreaInsets();
  const pathname = usePathname();
  const hosts = useHosts();
  const store = getHostRuntimeStore();
  const version = useSyncExternalStore(
    (onStoreChange) => store.subscribeAll(onStoreChange),
    () => store.getVersion(),
    () => store.getVersion(),
  );
  const [now, setNow] = useState(() => Date.now());
  const noticesRef = useRef<ConnectionNotice[]>([]);
  const seenOnlineRef = useRef(new Set<string>());

  const inputs = useMemo<ConnectionNoticeHostInput[]>(() => {
    void version;
    return hosts.map((host) => {
      const snapshot = store.getSnapshot(host.serverId);
      return {
        serverId: host.serverId,
        label: host.label,
        status: snapshot?.connectionStatus ?? "connecting",
        statusSince: store.getConnectionStatusSince(host.serverId),
        pairingRequired: snapshot?.lastErrorInfo?.code === "pairing_required",
      };
    });
  }, [hosts, store, version]);

  const notices = reconcileConnectionNotices({
    previous: noticesRef.current,
    hosts: inputs,
    seenOnline: seenOnlineRef.current,
    now,
  });
  noticesRef.current = notices;

  const hasNotices = notices.length > 0 || inputs.some((input) => input.status !== "online");
  useEffect(() => {
    if (!hasNotices) {
      return;
    }
    const timer = setInterval(() => setNow(Date.now()), TICK_MS);
    return () => clearInterval(timer);
  }, [hasNotices]);

  const topStackStyle = useMemo(
    () => [
      styles.topStack,
      { paddingTop: insets.top + HEADER_TOP_PADDING_MOBILE + HEADER_INNER_HEIGHT_MOBILE },
    ],
    [insets.top],
  );

  // Under the header the card would cover the settings it points at, and those already say why
  // the host is refused.
  const visible = notices.filter(
    (notice) =>
      now >= notice.showAt &&
      (placement === "corner" ||
        (notice.kind === "unpaired" &&
          !isHostSettingsPath(pathname, buildSettingsHostRoute(notice.serverId)))),
  );
  if (visible.length === 0) {
    return null;
  }

  const cards = visible.map((notice) => (
    <ConnectionNoticeCard
      key={notice.serverId}
      notice={notice}
      now={now}
      isCompact={placement === "top"}
    />
  ));
  if (placement === "corner") {
    return createPortal(
      <View style={styles.stack} pointerEvents="box-none" testID="connection-notice-stack">
        {cards}
      </View>,
      getOverlayRoot(),
    );
  }
  const content = (
    <View style={topStackStyle} pointerEvents="box-none" testID="connection-notice-stack">
      {cards}
    </View>
  );
  return isWeb && typeof document !== "undefined"
    ? createPortal(content, getOverlayRoot())
    : content;
}

function isHostSettingsPath(pathname: string, hostRoute: string): boolean {
  return pathname === hostRoute || pathname.startsWith(`${hostRoute}/`);
}

function ConnectionNoticeCard({
  notice,
  now,
  isCompact,
}: {
  notice: ConnectionNotice;
  now: number;
  isCompact: boolean;
}) {
  const { t } = useTranslation();
  const enter = useRef(new Animated.Value(0)).current;
  const pulse = useRef(new Animated.Value(1)).current;
  const isOffline = notice.kind === "offline";
  const isUnpaired = notice.kind === "unpaired";
  const isProblem = isOffline || isUnpaired;

  useEffect(() => {
    Animated.timing(enter, {
      toValue: 1,
      duration: 180,
      easing: Easing.out(Easing.quad),
      useNativeDriver: true,
    }).start();
  }, [enter]);

  useEffect(() => {
    if (!isOffline) {
      pulse.setValue(1);
      return;
    }
    const loop = Animated.loop(
      Animated.sequence([
        Animated.timing(pulse, { toValue: 0.35, duration: 700, useNativeDriver: true }),
        Animated.timing(pulse, { toValue: 1, duration: 700, useNativeDriver: true }),
      ]),
    );
    loop.start();
    return () => loop.stop();
  }, [isOffline, pulse]);

  const cardStyle = useMemo(
    () => [
      styles.card,
      isProblem ? styles.cardOffline : styles.cardOnline,
      {
        opacity: enter,
        transform: [
          { translateY: enter.interpolate({ inputRange: [0, 1], outputRange: [12, 0] }) },
        ],
      },
    ],
    [enter, isProblem],
  );
  const dotStyle = useMemo(
    () => [styles.dot, isProblem ? styles.dotOffline : styles.dotOnline, { opacity: pulse }],
    [isProblem, pulse],
  );

  const openHostSettings = useCallback(() => {
    // Compact settings open on the section list; go straight to the page with Pair again.
    router.push(
      isCompact
        ? buildSettingsHostSectionRoute(notice.serverId, "host")
        : buildSettingsHostRoute(notice.serverId),
    );
  }, [isCompact, notice.serverId]);

  if (isUnpaired) {
    return (
      <Animated.View
        style={cardStyle}
        accessibilityRole="alert"
        testID="connection-notice-unpaired"
      >
        <Pressable
          style={styles.pressable}
          accessibilityRole="button"
          accessibilityHint={t("agentPanel.connectionNotice.openHostSettingsHint")}
          onPress={openHostSettings}
          testID="connection-notice-unpaired-open"
        >
          <View style={styles.iconSlot}>
            <Animated.View style={dotStyle} />
          </View>
          <View style={styles.body}>
            <Text style={styles.title} numberOfLines={2}>
              {t("agentPanel.connectionNotice.notPaired", { serverLabel: notice.label })}
            </Text>
            <Text style={styles.subtitle}>{t("agentPanel.connectionNotice.pairAgain")}</Text>
          </View>
        </Pressable>
      </Animated.View>
    );
  }

  return (
    <Animated.View
      style={cardStyle}
      accessibilityRole="alert"
      testID={isOffline ? "connection-notice-offline" : "connection-notice-reconnected"}
    >
      <View style={styles.iconSlot}>
        <Animated.View style={dotStyle} />
      </View>
      <View style={styles.body}>
        <Text style={styles.title} numberOfLines={1}>
          {isOffline
            ? t("agentPanel.connectionNotice.lost", { serverLabel: notice.label })
            : t("agentPanel.connectionNotice.reconnected", { serverLabel: notice.label })}
        </Text>
        {isOffline ? (
          <Text style={styles.subtitle} numberOfLines={1}>
            {t("agentPanel.connectionNotice.reconnecting", {
              duration: formatOfflineDuration(now - notice.since),
            })}
          </Text>
        ) : null}
      </View>
    </Animated.View>
  );
}

const styles = StyleSheet.create((theme) => ({
  stack: {
    position: "absolute",
    right: theme.spacing[4],
    bottom: theme.spacing[4],
    zIndex: OVERLAY_Z.toast,
    alignItems: "flex-end",
    gap: theme.spacing[2],
  },
  topStack: {
    position: "absolute",
    top: 0,
    left: 0,
    right: 0,
    marginTop: theme.spacing[2],
    zIndex: OVERLAY_Z.toast,
    alignItems: "center",
    paddingHorizontal: theme.spacing[4],
    gap: theme.spacing[2],
  },
  pressable: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    flexShrink: 1,
  },
  card: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
    minWidth: 260,
    maxWidth: 380,
    paddingVertical: theme.spacing[3],
    paddingHorizontal: theme.spacing[4],
    borderRadius: theme.borderRadius["2xl"],
    borderWidth: theme.borderWidth[1],
    backgroundColor: theme.colors.surface0,
    ...theme.shadow.md,
  },
  cardOffline: {
    borderColor: theme.colors.destructive,
  },
  cardOnline: {
    borderColor: theme.colors.palette.green[600],
  },
  iconSlot: {
    width: 18,
    alignItems: "center",
    justifyContent: "center",
  },
  dot: {
    width: 10,
    height: 10,
    borderRadius: theme.borderRadius.full,
  },
  dotOffline: {
    backgroundColor: theme.colors.destructive,
  },
  dotOnline: {
    backgroundColor: theme.colors.palette.green[500],
  },
  body: {
    flexShrink: 1,
    minWidth: 0,
    gap: 2,
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.base,
    fontWeight: theme.fontWeight.medium,
  },
  subtitle: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
}));

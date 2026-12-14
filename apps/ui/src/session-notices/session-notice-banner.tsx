import { useCallback, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Pressable, Text, View } from "react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { PlugZap, X } from "lucide-react-native";
import { MAX_CONTENT_WIDTH } from "@/constants/layout";
import { useSessionStore } from "@/stores/session-store";
import {
  sessionNoticeSessionKey,
  useSessionNoticeDismissalsStore,
} from "@/stores/session-notice-dismissals-store";
import { buildSessionNoticeLines, selectVisibleNotices } from "./session-notice-lines";

interface SessionNoticeBannerProps {
  serverId: string;
  agentId: string;
}

const ThemedPlugIcon = withUnistyles(PlugZap, (theme) => ({
  size: theme.iconSize.md,
  color: theme.colors.statusWarning,
}));

const ThemedCloseIcon = withUnistyles(X, (theme) => ({
  size: theme.iconSize.sm,
  color: theme.colors.foregroundMuted,
}));

/**
 * Non-transcript session notices from the daemon (today: MCP servers that are unavailable),
 * shown at the top of the agent panel. Dismissal is remembered per session on this device.
 */
export function SessionNoticeBanner({ serverId, agentId }: SessionNoticeBannerProps) {
  const { t } = useTranslation();
  const notices = useSessionStore(
    (state) => state.sessions[serverId]?.agents?.get(agentId)?.sessionNotices,
  );
  const sessionKey = sessionNoticeSessionKey(serverId, agentId);
  const dismissedIds = useSessionNoticeDismissalsStore((state) => state.dismissed[sessionKey]);
  const dismiss = useSessionNoticeDismissalsStore((state) => state.dismiss);

  const visible = useMemo(
    () => selectVisibleNotices(notices, dismissedIds),
    [notices, dismissedIds],
  );
  const lines = useMemo(() => buildSessionNoticeLines(visible), [visible]);

  const handleDismiss = useCallback(() => {
    dismiss(
      sessionKey,
      visible.map((notice) => notice.id),
    );
  }, [dismiss, sessionKey, visible]);

  if (lines.length === 0) return null;

  return (
    <View style={styles.wrapper}>
      <View style={styles.container} testID="session-notice-banner">
        <ThemedPlugIcon />
        <View style={styles.body}>
          <Text style={styles.title}>{t("sessionNotices.mcpUnavailable.title")}</Text>
          {lines.map((line) => (
            <Text key={line.key} style={styles.line} testID="session-notice-line">
              {line.text}
            </Text>
          ))}
        </View>
        <Pressable
          onPress={handleDismiss}
          accessibilityRole="button"
          accessibilityLabel={t("sessionNotices.mcpUnavailable.dismiss")}
          hitSlop={8}
          style={styles.dismiss}
          testID="session-notice-dismiss"
        >
          <ThemedCloseIcon />
        </Pressable>
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  // Same gutter and content cap as the spoken alert banner, so it lines up with the chat column.
  wrapper: {
    width: "100%",
    alignItems: "center",
    paddingHorizontal: theme.spacing[4],
    paddingTop: theme.spacing[2],
  },
  container: {
    width: "100%",
    maxWidth: MAX_CONTENT_WIDTH,
    flexDirection: "row",
    alignItems: "flex-start",
    paddingVertical: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    gap: theme.spacing[2],
    borderRadius: theme.borderRadius.xl,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
  body: {
    flex: 1,
    gap: theme.spacing[1],
  },
  title: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.medium,
  },
  line: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.4,
  },
  dismiss: {
    padding: theme.spacing[1],
  },
}));

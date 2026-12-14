import { memo, useCallback, useMemo } from "react";
import { Pressable, Text, View, type PressableStateCallbackType } from "react-native";
import { useTranslation } from "react-i18next";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { Bot, ChevronDown, ChevronRight } from "lucide-react-native";
import { SessionLinkedText } from "@/session-links/session-linked-text";
import { readPeerMessageSender, summarizePeerMessage } from "@/agent-stream/peer-message-summary";
import type { Theme } from "@/styles/theme";

const ThemedBot = withUnistyles(Bot);
const ThemedChevronDown = withUnistyles(ChevronDown);
const ThemedChevronRight = withUnistyles(ChevronRight);
const accentIconMapping = (theme: Theme) => ({ color: theme.colors.accent });
const mutedIconMapping = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

interface PeerMessageCardProps {
  body: string;
  metadata?: Record<string, unknown>;
  isExpanded: boolean;
  onToggle: () => void;
  disableOuterSpacing?: boolean;
}

/**
 * A message another agent sent this one. It stands apart from tool calls on purpose: an accent
 * rail and tint, the sender's `s_…` session ID as a link, and the first sentence of the body
 * while collapsed. The same card is used inline on every form factor; there is no sheet.
 */
export const PeerMessageCard = memo(function PeerMessageCard({
  body,
  metadata,
  isExpanded,
  onToggle,
  disableOuterSpacing = false,
}: PeerMessageCardProps) {
  const { t } = useTranslation();
  const sender = useMemo(() => readPeerMessageSender(metadata), [metadata]);
  const summary = useMemo(() => summarizePeerMessage(body), [body]);
  const fullBody = body.trim();
  const canExpand = fullBody.length > 0 && fullBody !== summary;

  const accessibilityState = useMemo(
    () => (canExpand ? { expanded: isExpanded } : undefined),
    [canExpand, isExpanded],
  );

  const pressableStyle = useCallback(
    ({ hovered = false }: PressableStateCallbackType & { hovered?: boolean }) => [
      styles.toggle,
      hovered && canExpand ? styles.toggleHovered : null,
    ],
    [canExpand],
  );

  return (
    <View
      testID="peer-message-card"
      style={[styles.container, disableOuterSpacing && styles.containerCompact]}
    >
      <View style={styles.header}>
        <ThemedBot size={14} uniProps={accentIconMapping} />
        <Text style={styles.headerLabel} numberOfLines={1}>
          {t("agentStream.agentMessage.header")}
        </Text>
        <Text style={styles.sessionId} testID="peer-message-sender" numberOfLines={1}>
          {sender.sessionId ? (
            <SessionLinkedText text={sender.sessionId} />
          ) : (
            t("agentStream.agentMessage.unknownSender")
          )}
        </Text>
        {sender.title ? (
          <Text style={styles.senderTitle} numberOfLines={1} testID="peer-message-sender-title">
            {sender.title}
          </Text>
        ) : null}
      </View>
      {fullBody ? (
        <Pressable
          onPress={canExpand ? onToggle : undefined}
          disabled={!canExpand}
          style={pressableStyle}
          accessibilityRole={canExpand ? "button" : undefined}
          accessibilityState={accessibilityState}
          accessibilityLabel={
            canExpand
              ? t(
                  isExpanded
                    ? "agentStream.agentMessage.collapse"
                    : "agentStream.agentMessage.expand",
                )
              : undefined
          }
          testID="peer-message-toggle"
        >
          {canExpand ? (
            <View style={styles.chevron}>
              {isExpanded ? (
                <ThemedChevronDown size={14} uniProps={mutedIconMapping} />
              ) : (
                <ThemedChevronRight size={14} uniProps={mutedIconMapping} />
              )}
            </View>
          ) : null}
          {isExpanded ? (
            <Text selectable style={styles.body} testID="peer-message-body">
              <SessionLinkedText text={fullBody} />
            </Text>
          ) : (
            <Text style={styles.summary} numberOfLines={2} testID="peer-message-summary">
              {summary}
            </Text>
          )}
        </Pressable>
      ) : null}
    </View>
  );
});

const styles = StyleSheet.create((theme) => ({
  container: {
    marginVertical: theme.spacing[2],
    paddingVertical: theme.spacing[2],
    paddingHorizontal: theme.spacing[3],
    gap: theme.spacing[1],
    borderRadius: theme.borderRadius.md,
    borderWidth: 1,
    borderLeftWidth: 3,
    borderColor: theme.colors.border,
    borderLeftColor: theme.colors.accent,
    backgroundColor: theme.colors.surface1,
  },
  containerCompact: {
    marginVertical: 0,
  },
  header: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
    minWidth: 0,
  },
  headerLabel: {
    flexShrink: 0,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
    color: theme.colors.accent,
  },
  sessionId: {
    flexShrink: 0,
    fontSize: theme.fontSize.sm,
    fontFamily: theme.fontFamily.mono,
    color: theme.colors.foreground,
  },
  senderTitle: {
    flexShrink: 1,
    minWidth: 0,
    fontSize: theme.fontSize.sm,
    color: theme.colors.foregroundMuted,
  },
  toggle: {
    flexDirection: "row",
    alignItems: "flex-start",
    gap: theme.spacing[1],
    borderRadius: theme.borderRadius.base,
  },
  toggleHovered: {
    backgroundColor: theme.colors.surface2,
  },
  chevron: {
    paddingTop: 3,
  },
  summary: {
    flex: 1,
    minWidth: 0,
    fontSize: theme.fontSize.base,
    lineHeight: 20,
    color: theme.colors.foreground,
  },
  body: {
    flex: 1,
    minWidth: 0,
    fontSize: theme.fontSize.base,
    lineHeight: 20,
    color: theme.colors.foreground,
  },
}));

import { memo, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { Text, View } from "react-native";
import { TriangleAlert } from "lucide-react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import type { AgentMessageFailure } from "@frogg/protocol/agent-types";
import type { Theme } from "@/styles/theme";

const ThemedTriangleAlert = withUnistyles(TriangleAlert);

const destructiveColorMapping = (theme: Theme) => ({ color: theme.colors.destructive });

// Older daemons prefix manager-reported failures; the structured failure field
// carries the same information, so the prefix is presentation noise here.
// COMPAT(messageFailure): remove with the server prefix after 2027-11-20.
const SYSTEM_ERROR_PREFIX = "[System Error]";

export function stripSystemErrorPrefix(text: string): string {
  const trimmed = text.trim();
  return trimmed.startsWith(SYSTEM_ERROR_PREFIX)
    ? trimmed.slice(SYSTEM_ERROR_PREFIX.length).trim()
    : trimmed;
}

interface FailedTurnMessageProps {
  text: string;
  failure: AgentMessageFailure;
}

/**
 * A turn-failure report in the transcript: the provider's error text for a prompt
 * that got no reply, rendered as an error rather than as an assistant message.
 */
export const FailedTurnMessage = memo(function FailedTurnMessage({
  text,
  failure,
}: FailedTurnMessageProps) {
  const { t } = useTranslation();
  const body = useMemo(() => stripSystemErrorPrefix(text), [text]);
  const title =
    failure.kind === "auth" ? t("message.failedTurn.authTitle") : t("message.failedTurn.turnTitle");

  return (
    <View style={styles.container} testID="failed-turn-message">
      <View style={styles.header}>
        <ThemedTriangleAlert size={14} uniProps={destructiveColorMapping} />
        <Text style={styles.title}>{title}</Text>
      </View>
      <Text selectable style={styles.body}>
        {body}
      </Text>
    </View>
  );
});

const styles = StyleSheet.create((theme) => ({
  container: {
    borderLeftWidth: 2,
    borderLeftColor: theme.colors.destructive,
    paddingLeft: theme.spacing[3],
    paddingVertical: theme.spacing[1],
    gap: theme.spacing[1],
  },
  header: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  title: {
    color: theme.colors.destructive,
    fontSize: theme.fontSize.sm,
    fontWeight: "600",
  },
  body: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    lineHeight: 20,
  },
}));

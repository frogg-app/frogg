import { memo } from "react";
import { useTranslation } from "react-i18next";
import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";

/**
 * COMPAT(agentShellEscape): added in v1.6.15. A `!cmd` message runs on the daemon, in the
 * agent's folder, and its output reaches the agent with the next message. The daemon only
 * takes it as text with nothing attached, so the note follows the same rule.
 */
export function isShellEscapeDraft(text: string, attachmentCount: number): boolean {
  return attachmentCount === 0 && /^\s*!\S/.test(text);
}

/** The note above the text while a `!cmd` is typed: where it runs and where the output goes. */
export const ShellEscapeNotice = memo(function ShellEscapeNotice({
  cwd,
}: {
  cwd: string;
}): React.ReactElement {
  const { t } = useTranslation();
  return (
    <View style={styles.notice} pointerEvents="none">
      <Text style={styles.text} numberOfLines={1} testID="composer-shell-escape-note">
        {t("composer.shellEscape.note", { cwd })}
      </Text>
    </View>
  );
});

const styles = StyleSheet.create((theme) => ({
  notice: {
    alignSelf: "stretch",
    flexDirection: "row",
    alignItems: "center",
  },
  text: {
    flexShrink: 1,
    color: theme.colors.foregroundMuted,
    fontFamily: theme.fontFamily.mono,
    fontSize: theme.fontSize.sm,
    lineHeight: theme.fontSize.sm * 1.4,
  },
}));

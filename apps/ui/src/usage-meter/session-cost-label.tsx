import { Text } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { useUsageMeterPreferences } from "@/provider-usage/use-meter-preferences";
import { formatSessionCost } from "./session-figures";

/**
 * The session's spend, written inside the composer's meter capsule. Opt-in (Settings ›
 * Appearance › Usage meters › Show session cost), like Frogg Next's meter.
 */
export function SessionCostLabel({ costUsd }: { costUsd: number | null }) {
  const { t } = useTranslation();
  const { showCost } = useUsageMeterPreferences();
  if (!showCost || costUsd === null) return null;
  const cost = formatSessionCost(costUsd);
  return (
    <Text
      style={styles.label}
      testID="composer-session-cost"
      accessibilityLabel={t("usageMeter.costAccessibility", { cost })}
    >
      {cost}
    </Text>
  );
}

const styles = StyleSheet.create((theme) => ({
  label: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
    fontVariant: ["tabular-nums"],
    paddingHorizontal: theme.spacing[1],
  },
}));

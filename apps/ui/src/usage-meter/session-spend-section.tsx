import { Text, View } from "react-native";
import { StyleSheet } from "react-native-unistyles";
import { useTranslation } from "react-i18next";
import { formatTokenCount } from "@/components/context-window-meter.utils";
import {
  formatSessionCost,
  hasSessionSpend,
  sessionTokens,
  type SessionFigures,
} from "./session-figures";

function Stat({ label, value }: { label: string; value: string | null }) {
  if (value === null) return null;
  return (
    <View style={styles.stat}>
      <Text style={styles.statLabel}>{label}</Text>
      <Text style={styles.statValue}>{value}</Text>
    </View>
  );
}

function tokens(value: number | null): string | null {
  return value === null ? null : formatTokenCount(value);
}

/**
 * The spend block of the composer's usage meter: what the session has used and cost so far,
 * or only the last turn's figures on a daemon without session totals.
 */
export function SessionSpendSection({ figures }: { figures: SessionFigures }) {
  const { t } = useTranslation();
  if (!hasSessionSpend(figures)) return null;
  let heading = t("usageMeter.lastTurn");
  if (figures.wholeSession) {
    heading =
      figures.turns === null
        ? t("usageMeter.thisSession")
        : t("usageMeter.thisSessionTurns", { count: figures.turns });
  }
  return (
    <View style={styles.section} testID="usage-meter-session-spend">
      <Text style={styles.heading}>{heading}</Text>
      <View style={styles.stats}>
        <Stat label={t("usageMeter.tokens")} value={tokens(sessionTokens(figures))} />
        <Stat label={t("usageMeter.input")} value={tokens(figures.inputTokens)} />
        <Stat label={t("usageMeter.cached")} value={tokens(figures.cachedInputTokens)} />
        <Stat label={t("usageMeter.output")} value={tokens(figures.outputTokens)} />
        <Stat
          label={t("usageMeter.cost")}
          value={figures.costUsd === null ? null : formatSessionCost(figures.costUsd)}
        />
      </View>
    </View>
  );
}

const styles = StyleSheet.create((theme) => ({
  section: {
    gap: theme.spacing[1],
  },
  heading: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
  },
  stats: {
    flexDirection: "row",
    flexWrap: "wrap",
    columnGap: theme.spacing[3],
    rowGap: theme.spacing[1],
  },
  stat: {
    gap: 2,
  },
  statLabel: {
    color: theme.colors.foregroundMuted,
    fontSize: theme.fontSize.sm,
  },
  statValue: {
    color: theme.colors.foreground,
    fontSize: theme.fontSize.sm,
    fontVariant: ["tabular-nums"],
  },
}));

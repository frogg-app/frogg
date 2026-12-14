/**
 * COMPAT(agentCleanCut): added in v1.6.2, remove after 2027-09-27.
 *
 * The divider a clean cut leaves in the timeline. Everything above it belongs
 * to a provider conversation that has ended: the user can still read it, the
 * agent cannot. Below the line sits the summary the new conversation started
 * from, collapsed by default, and the old conversation's id for when it needs
 * to be looked up. A cut the daemon made itself because the prompt cache had
 * expired says so; one without a reason (older daemons) reads as manual.
 * What the summary cost is shown beside the size of the context it replaced,
 * so a cut that cost as much as it saved stands out, with whether that context's
 * prompt cache had gone cold (continuing would have re-read it uncached). The
 * ended conversation's transcript path can be copied when the provider keeps one.
 *
 * COMPAT(cleanCutCost): added in v1.6.11. One line weighs the cut: what the
 * next message on the old model would have paid to re-read its context (warm
 * and cold), against the summary on its own model, plus the new model's first
 * read of it when the model changed. Models are named because they explain why
 * the figures differ.
 */
import { memo, useCallback, useMemo, useState, type ReactElement } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";
import { Pressable, Text, View } from "react-native";
import * as Clipboard from "expo-clipboard";
import { ChevronDown, ChevronRight, Copy, Scissors } from "lucide-react-native";
import { StyleSheet, withUnistyles } from "react-native-unistyles";
import { formatTokenCount } from "@/components/context-window-meter.utils";
import { MarkdownRenderer } from "@/components/markdown/renderer";
import { useToast } from "@/contexts/toast-context";
import type { CleanCutMarker as CleanCutMarkerData } from "@/types/stream";
import type { Theme } from "@/styles/theme";

const ThemedScissors = withUnistyles(Scissors);
const ThemedCopy = withUnistyles(Copy);
const ThemedChevronDown = withUnistyles(ChevronDown);
const ThemedChevronRight = withUnistyles(ChevronRight);
/** "claude-opus-5-5[1m]" becomes "Opus 5.5"; non-Claude ids are shown as they are. */
export function shortModelName(model: string): string {
  const id = model
    .replace(/\[[^\]]*\]$/, "")
    .replace(/^claude-/, "")
    .replace(/-\d{8}$/, "");
  const match = /^(opus|sonnet|haiku|fable|mythos)(?:-(\d+(?:-\d+)*))?$/.exec(id);
  if (!match) return model;
  const family = match[1].charAt(0).toUpperCase() + match[1].slice(1);
  return match[2] ? `${family} ${match[2].replace(/-/g, ".")}` : family;
}

/** Dollar figures with more decimals as they shrink, so small ones still differ. */
export function formatUsd(usd: number): string {
  if (usd > 0 && usd < 0.0001) return "<$0.0001";
  if (usd >= 0.1) return `$${usd.toFixed(2)}`;
  return `$${usd.toFixed(usd >= 0.01 ? 3 : 4)}`;
}

/** What the summary cost, naming its model when known. */
function describeCutCost(cleanCut: CleanCutMarkerData, t: TFunction): string | null {
  if (cleanCut.summaryCostUsd === undefined) return null;
  const usd = formatUsd(cleanCut.summaryCostUsd);
  if (!cleanCut.summaryModel) return t("agentStream.cleanCut.cutCostNoModel", { usd });
  return t("agentStream.cleanCut.cutCost", {
    usd,
    model: shortModelName(cleanCut.summaryModel),
  });
}

/**
 * "Continuing on Opus 5.5: ~$0.018 warm / ~$0.72 cold · Cut: $0.002 summary
 * (Haiku 5.5)", or null when the old model's price was unknown.
 */
function describeTradeOff(cleanCut: CleanCutMarkerData, t: TFunction): string | null {
  const continuationCost = cleanCut.previousContinuationCostUsd;
  if (!continuationCost || !cleanCut.previousModel) return null;
  const continuation = t("agentStream.cleanCut.continuationCost", {
    model: shortModelName(cleanCut.previousModel),
    warm: formatUsd(continuationCost.warm),
    cold: formatUsd(continuationCost.cold),
  });
  const cutCost = describeCutCost(cleanCut, t);
  if (!cutCost) return continuation;
  const preamble =
    cleanCut.nextPreambleCostUsd !== undefined && cleanCut.model
      ? t("agentStream.cleanCut.cutPreamble", {
          usd: formatUsd(cleanCut.nextPreambleCostUsd),
          model: shortModelName(cleanCut.model),
        })
      : null;
  return `${continuation} · ${preamble ? `${cutCost} ${preamble}` : cutCost}`;
}

/**
 * The one line under the divider: "90k context · continuing ~$0.72 vs cut
 * $0.002". Continuing is priced at the cache state the cut found (cold when
 * unknown); cutting is the summary plus the new model's first read of it.
 */
function describeCompactLine(cleanCut: CleanCutMarkerData, t: TFunction): string | null {
  const tokens = cleanCut.previousContextTokens;
  if (!tokens) return null;
  const formatted = formatTokenCount(tokens);
  const continuation = cleanCut.previousContinuationCostUsd;
  if (!continuation || cleanCut.summaryCostUsd === undefined) {
    return t("agentStream.cleanCut.compactNoCost", { tokens: formatted });
  }
  const continueUsd =
    cleanCut.previousCacheState === "warm" ? continuation.warm : continuation.cold;
  const cutUsd = cleanCut.summaryCostUsd + (cleanCut.nextPreambleCostUsd ?? 0);
  return t("agentStream.cleanCut.compact", {
    tokens: formatted,
    continue: formatUsd(continueUsd),
    cut: formatUsd(cutUsd),
  });
}

const accentColor = (theme: Theme) => ({
  color: theme.colors.palette.amber[500],
});
const FROM_CONTEXT_KEYS: Record<
  string,
  | "agentStream.cleanCut.fromContext"
  | "agentStream.cleanCut.fromContextCold"
  | "agentStream.cleanCut.fromContextWarm"
> = {
  "": "agentStream.cleanCut.fromContext",
  cold: "agentStream.cleanCut.fromContextCold",
  warm: "agentStream.cleanCut.fromContextWarm",
};
const mutedColor = (theme: Theme) => ({ color: theme.colors.foregroundMuted });

export const CleanCutMarker = memo(function CleanCutMarker({
  cleanCut,
}: {
  cleanCut: CleanCutMarkerData;
}): ReactElement {
  const { t } = useTranslation();
  const toast = useToast();
  const [expanded, setExpanded] = useState(false);
  const toggle = useCallback(() => setExpanded((value) => !value), []);
  const accessibilityState = useMemo(() => ({ expanded }), [expanded]);
  const previousSessionId = cleanCut.previousSessionId ?? null;
  const handleCopy = useCallback(() => {
    if (!previousSessionId) return;
    void Clipboard.setStringAsync(previousSessionId);
    toast.copied(t("agentStream.cleanCut.idCopied"));
  }, [previousSessionId, t, toast]);
  const transcriptPath = cleanCut.previousTranscriptPath ?? null;
  const handleCopyTranscript = useCallback(() => {
    if (!transcriptPath) return;
    void Clipboard.setStringAsync(transcriptPath);
    toast.copied(t("agentStream.cleanCut.transcriptCopied"));
  }, [transcriptPath, t, toast]);

  const switched =
    cleanCut.provider &&
    cleanCut.previousProvider &&
    cleanCut.provider !== cleanCut.previousProvider
      ? t("agentStream.cleanCut.switched", {
          from: cleanCut.previousProvider,
          to: cleanCut.provider,
        })
      : null;

  const usage = cleanCut.summaryUsage;
  const cost = usage
    ? t(
        usage.totalCostUsd !== undefined
          ? "agentStream.cleanCut.costWithUsd"
          : "agentStream.cleanCut.cost",
        {
          input: formatTokenCount(usage.inputTokens ?? 0),
          output: formatTokenCount(usage.outputTokens ?? 0),
          usd: formatUsd(usage.totalCostUsd ?? 0),
        },
      )
    : null;
  const fromContextKey =
    FROM_CONTEXT_KEYS[cleanCut.previousCacheState ?? ""] ?? FROM_CONTEXT_KEYS[""];
  const fromContext = cleanCut.previousContextTokens
    ? t(fromContextKey, {
        tokens: formatTokenCount(cleanCut.previousContextTokens),
      })
    : null;

  const tradeOff = describeTradeOff(cleanCut, t);
  const compactLine = describeCompactLine(cleanCut, t);

  return (
    <View style={styles.container} testID="clean-cut-marker">
      <View style={styles.divider}>
        <View style={styles.line} />
        <View style={styles.label}>
          <ThemedScissors size={13} uniProps={accentColor} />
          <Text style={styles.title} testID="clean-cut-title">
            {cleanCut.reason === "cold-cache"
              ? t("agentStream.cleanCut.automatic")
              : t("agentStream.cleanCut.title")}
          </Text>
        </View>
        <View style={styles.line} />
      </View>

      <View style={styles.meta}>
        {compactLine ? (
          <Text style={styles.metaText} testID="clean-cut-compact">
            {compactLine}
          </Text>
        ) : null}
        <Pressable
          accessibilityRole="button"
          accessibilityState={accessibilityState}
          accessibilityLabel={t("agentStream.cleanCut.details")}
          onPress={toggle}
          style={styles.metaButton}
          hitSlop={6}
          testID="clean-cut-toggle-summary"
        >
          {expanded ? (
            <ThemedChevronDown size={12} uniProps={mutedColor} />
          ) : (
            <ThemedChevronRight size={12} uniProps={mutedColor} />
          )}
          <Text style={styles.metaText}>{t("agentStream.cleanCut.details")}</Text>
        </Pressable>
      </View>

      {expanded ? (
        <View style={styles.details} testID="clean-cut-details">
          {switched ? <Text style={styles.metaText}>{switched}</Text> : null}
          {fromContext ? <Text style={styles.metaText}>{fromContext}</Text> : null}
          {tradeOff ? (
            <Text style={styles.metaText} testID="clean-cut-trade-off">
              {tradeOff}
            </Text>
          ) : null}
          {cost && !tradeOff ? (
            <Text style={styles.metaText} testID="clean-cut-cost">
              {cost}
            </Text>
          ) : null}
          {previousSessionId || transcriptPath ? (
            <View style={styles.detailButtons}>
              {previousSessionId ? (
                <Pressable
                  accessibilityRole="button"
                  accessibilityLabel={t("agentStream.cleanCut.copyId")}
                  onPress={handleCopy}
                  style={styles.metaButton}
                  hitSlop={6}
                  testID="clean-cut-copy-id"
                >
                  <ThemedCopy size={12} uniProps={mutedColor} />
                  <Text style={styles.metaText}>{t("agentStream.cleanCut.copyId")}</Text>
                </Pressable>
              ) : null}
              {transcriptPath ? (
                <Pressable
                  accessibilityRole="button"
                  accessibilityLabel={t("agentStream.cleanCut.copyTranscript")}
                  onPress={handleCopyTranscript}
                  style={styles.metaButton}
                  hitSlop={6}
                  testID="clean-cut-copy-transcript"
                >
                  <ThemedCopy size={12} uniProps={mutedColor} />
                  <Text style={styles.metaText}>{t("agentStream.cleanCut.copyTranscript")}</Text>
                </Pressable>
              ) : null}
            </View>
          ) : null}
          <Text style={styles.summaryHeading}>
            {cleanCut.summaryModel
              ? t("agentStream.cleanCut.summaryBy", {
                  model: cleanCut.summaryModel,
                })
              : t("agentStream.cleanCut.summary")}
          </Text>
          <View style={styles.summary} testID="clean-cut-summary">
            <MarkdownRenderer text={cleanCut.summary} compact />
          </View>
        </View>
      ) : null}
    </View>
  );
});

const styles = StyleSheet.create((theme) => ({
  container: {
    paddingVertical: theme.spacing[4],
    paddingHorizontal: theme.spacing[4],
    gap: theme.spacing[2],
  },
  divider: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[3],
  },
  line: {
    flex: 1,
    height: 2,
    borderRadius: 1,
    backgroundColor: theme.colors.palette.amber[500],
    opacity: 0.6,
  },
  label: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[2],
  },
  title: {
    fontFamily: theme.fontFamily.ui,
    fontSize: theme.fontSize.sm,
    fontWeight: theme.fontWeight.semibold,
    color: theme.colors.palette.amber[500],
  },
  meta: {
    flexDirection: "row",
    flexWrap: "wrap",
    alignItems: "center",
    justifyContent: "center",
    columnGap: theme.spacing[4],
    rowGap: theme.spacing[1],
  },
  metaButton: {
    flexDirection: "row",
    alignItems: "center",
    gap: theme.spacing[1],
  },
  metaText: {
    fontFamily: theme.fontFamily.ui,
    fontSize: 12,
    color: theme.colors.foregroundMuted,
  },
  details: {
    gap: theme.spacing[1],
    alignItems: "center",
  },
  detailButtons: {
    flexDirection: "row",
    flexWrap: "wrap",
    justifyContent: "center",
    columnGap: theme.spacing[4],
  },
  summaryHeading: {
    fontFamily: theme.fontFamily.ui,
    fontSize: 12,
    fontWeight: theme.fontWeight.semibold,
    color: theme.colors.foregroundMuted,
    marginTop: theme.spacing[2],
  },
  summary: {
    alignSelf: "stretch",
    marginTop: theme.spacing[1],
    padding: theme.spacing[3],
    borderRadius: theme.borderRadius.lg,
    borderWidth: theme.borderWidth[1],
    borderColor: theme.colors.border,
    backgroundColor: theme.colors.surface1,
  },
}));

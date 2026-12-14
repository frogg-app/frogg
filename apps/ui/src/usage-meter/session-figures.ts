import type { AgentUsage, AgentUsageTotals } from "@frogg/protocol/agent-types";

/**
 * The open session's spend, as the composer's usage meter shows it. Prefers the daemon's
 * whole-session totals (`usageTotals`); a daemon without them only has the last turn's
 * figures (`lastUsage`), and `wholeSession` says which the meter is reading.
 */
export interface SessionFigures {
  inputTokens: number | null;
  cachedInputTokens: number | null;
  outputTokens: number | null;
  costUsd: number | null;
  turns: number | null;
  wholeSession: boolean;
}

function finite(value: number | undefined | null): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
}

export function sessionFiguresOf(
  lastUsage: AgentUsage | null | undefined,
  totals: AgentUsageTotals | null | undefined,
): SessionFigures {
  if (totals) {
    return {
      inputTokens: finite(totals.inputTokens),
      cachedInputTokens: finite(totals.cachedInputTokens),
      outputTokens: finite(totals.outputTokens),
      // COMPAT(agentUsageTotalsCost): a daemon that totals tokens but not cost still has the
      // provider's running figure on the last turn.
      costUsd: finite(totals.totalCostUsd) ?? finite(lastUsage?.totalCostUsd),
      turns: finite(totals.turns),
      wholeSession: true,
    };
  }
  return {
    inputTokens: finite(lastUsage?.inputTokens),
    cachedInputTokens: finite(lastUsage?.cachedInputTokens),
    outputTokens: finite(lastUsage?.outputTokens),
    costUsd: finite(lastUsage?.totalCostUsd),
    turns: null,
    wholeSession: false,
  };
}

/** Input plus output, or null when neither was reported. */
export function sessionTokens(figures: SessionFigures): number | null {
  if (figures.inputTokens === null && figures.outputTokens === null) return null;
  return (figures.inputTokens ?? 0) + (figures.outputTokens ?? 0);
}

export function hasSessionSpend(figures: SessionFigures): boolean {
  return sessionTokens(figures) !== null || figures.costUsd !== null;
}

/** "$0.42", "$12.30", "<$0.01". */
export function formatSessionCost(usd: number): string {
  if (usd > 0 && usd < 0.01) return "<$0.01";
  return `$${usd.toFixed(2)}`;
}

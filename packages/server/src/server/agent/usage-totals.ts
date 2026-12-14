import type { AgentUsage, AgentUsageTotals } from "./agent-sdk-types.js";

function finiteUsd(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

/**
 * Adds one completed turn to the totals. Tokens arrive per turn and add up. Cost does not:
 * providers report a running `totalCostUsd` for their current run, so the total grows by the
 * increase since the last report, and a smaller figure means the run restarted and the whole
 * figure is new spend.
 */
function addCost(
  totals: AgentUsageTotals | undefined,
  usage: AgentUsage | undefined,
): Pick<AgentUsageTotals, "totalCostUsd" | "lastReportedCostUsd"> {
  const cost = finiteUsd(usage?.totalCostUsd);
  if (cost === undefined) {
    return {
      ...(totals?.totalCostUsd !== undefined ? { totalCostUsd: totals.totalCostUsd } : {}),
      ...(totals?.lastReportedCostUsd !== undefined
        ? { lastReportedCostUsd: totals.lastReportedCostUsd }
        : {}),
    };
  }
  const last = totals?.lastReportedCostUsd;
  const spent = last !== undefined && cost >= last ? cost - last : cost;
  return { totalCostUsd: (totals?.totalCostUsd ?? 0) + spent, lastReportedCostUsd: cost };
}

export function addTurnUsage(
  totals: AgentUsageTotals | undefined,
  usage: AgentUsage | undefined,
): AgentUsageTotals {
  return {
    turns: (totals?.turns ?? 0) + 1,
    inputTokens: (totals?.inputTokens ?? 0) + (usage?.inputTokens ?? 0),
    cachedInputTokens: (totals?.cachedInputTokens ?? 0) + (usage?.cachedInputTokens ?? 0),
    cacheCreationInputTokens:
      (totals?.cacheCreationInputTokens ?? 0) + (usage?.cacheCreationInputTokens ?? 0),
    outputTokens: (totals?.outputTokens ?? 0) + (usage?.outputTokens ?? 0),
    ...addCost(totals, usage),
  };
}

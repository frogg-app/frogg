import type { AgentUsage } from "./agent-sdk-types.js";

/**
 * COMPAT(agentSessionUsage): what a whole session has spent, summed over its completed turns.
 * `lastUsage` only describes the last turn, so a meter reading it shows one turn's tokens.
 *
 * Token counts arrive per turn and add up. Cost does not: every provider reports a running
 * `totalCostUsd` for its current run (Claude per process, OpenCode and Pi per session), so the
 * total grows by the increase since the last report, and a smaller figure than last time means
 * the run restarted and the whole figure is new spend.
 */
export interface SessionUsageState {
  inputTokens: number;
  cachedInputTokens: number;
  outputTokens: number;
  totalCostUsd?: number;
  turns: number;
  /** The provider's last running cost figure; internal, never on the wire. */
  lastReportedCostUsd?: number;
}

export type WireSessionUsage = Omit<SessionUsageState, "lastReportedCostUsd">;

function finite(value: unknown): number | undefined {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
}

/** Adds one completed turn's usage to the running totals. */
export function addTurnUsage(
  previous: SessionUsageState | undefined,
  usage: AgentUsage | undefined,
): SessionUsageState {
  const base: SessionUsageState = previous ?? {
    inputTokens: 0,
    cachedInputTokens: 0,
    outputTokens: 0,
    turns: 0,
  };
  const next: SessionUsageState = {
    ...base,
    inputTokens: base.inputTokens + (finite(usage?.inputTokens) ?? 0),
    cachedInputTokens: base.cachedInputTokens + (finite(usage?.cachedInputTokens) ?? 0),
    outputTokens: base.outputTokens + (finite(usage?.outputTokens) ?? 0),
    turns: base.turns + 1,
  };
  const cost = finite(usage?.totalCostUsd);
  if (cost !== undefined) {
    const last = base.lastReportedCostUsd;
    const spent = last !== undefined && cost >= last ? cost - last : cost;
    next.totalCostUsd = (base.totalCostUsd ?? 0) + spent;
    next.lastReportedCostUsd = cost;
  }
  return next;
}

/** The wire and disk shape: validated numbers only; undefined when nothing was recorded. */
export function sanitizeSessionUsage(value: unknown): SessionUsageState | undefined {
  if (!value || typeof value !== "object") return undefined;
  const v = value as Record<string, unknown>;
  const turns = finite(v.turns);
  if (turns === undefined) return undefined;
  const out: SessionUsageState = {
    inputTokens: finite(v.inputTokens) ?? 0,
    cachedInputTokens: finite(v.cachedInputTokens) ?? 0,
    outputTokens: finite(v.outputTokens) ?? 0,
    turns,
  };
  const cost = finite(v.totalCostUsd);
  if (cost !== undefined) out.totalCostUsd = cost;
  const last = finite(v.lastReportedCostUsd);
  if (last !== undefined) out.lastReportedCostUsd = last;
  return out;
}

export function toWireSessionUsage(value: unknown): WireSessionUsage | undefined {
  const usage = sanitizeSessionUsage(value);
  if (!usage) return undefined;
  const { lastReportedCostUsd: _internal, ...wire } = usage;
  return wire;
}

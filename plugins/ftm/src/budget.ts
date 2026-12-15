/**
 * FTM budget model. Pure: no I/O, so the scheduling rules are unit-testable.
 *
 * Usage is the Claude weekly window's utilization (0-100) and its reset time. A job is assumed
 * to drain `pctPerJobHour` of the weekly window per hour it runs; observed samples refine that.
 */

export const HARD_MAX_CONCURRENCY = 3;

export interface BudgetSettings {
  /** Only launch inside this many hours before the weekly reset. */
  windowHours: number;
  /** Kill every FTM job this many minutes before the reset. */
  killMarginMinutes: number;
  /** Requested concurrency; clamped to HARD_MAX_CONCURRENCY. */
  maxConcurrency: number;
  /** Weekly-window percent left untouched as a safety reserve. */
  reservePct: number;
  /** Prior estimate of weekly-window percent one job burns per hour. */
  pctPerJobHour: number;
}

export const DEFAULT_BUDGET: BudgetSettings = {
  windowHours: 6,
  killMarginMinutes: 15,
  maxConcurrency: 3,
  reservePct: 2,
  pctPerJobHour: 1.5,
};

export interface UsageSnapshot {
  utilizationPct: number;
  resetsAt: number; // epoch ms
}

export type BudgetPhase = "idle" | "launch" | "kill";

export interface BudgetDecision {
  phase: BudgetPhase;
  /** New jobs to start now (0 unless phase is "launch"). */
  launch: number;
  hoursToReset: number;
  remainingPct: number;
  /** Hours the remaining budget lasts at the current job count plus `launch`. */
  drainHours: number | null;
  reason: string;
}

export function clampConcurrency(n: number): number {
  if (!Number.isFinite(n)) return 1;
  return Math.max(0, Math.min(HARD_MAX_CONCURRENCY, Math.floor(n)));
}

export function decide(
  usage: UsageSnapshot,
  now: number,
  running: number,
  settings: BudgetSettings,
  pctPerJobHour: number = settings.pctPerJobHour,
): BudgetDecision {
  const hoursToReset = (usage.resetsAt - now) / 3_600_000;
  const remainingPct = Math.max(0, 100 - usage.utilizationPct - settings.reservePct);
  const usableHours = hoursToReset - settings.killMarginMinutes / 60;
  const base = { hoursToReset, remainingPct };
  const drain = (jobs: number) =>
    jobs > 0 && pctPerJobHour > 0 ? remainingPct / (jobs * pctPerJobHour) : null;

  if (usableHours <= 0) {
    return {
      ...base,
      phase: "kill",
      launch: 0,
      drainHours: null,
      reason: "inside kill margin before reset",
    };
  }
  if (hoursToReset > settings.windowHours) {
    return {
      ...base,
      phase: "idle",
      launch: 0,
      drainHours: drain(running),
      reason: "outside pre-reset window",
    };
  }
  const cap = clampConcurrency(settings.maxConcurrency);
  const free = Math.max(0, cap - running);
  if (remainingPct <= 0 || free === 0) {
    return {
      ...base,
      phase: "idle",
      launch: 0,
      drainHours: drain(running),
      reason: remainingPct <= 0 ? "no budget left above reserve" : "at concurrency cap",
    };
  }
  // Jobs the budget can sustain until the kill point, minus those already running.
  const affordable =
    pctPerJobHour > 0 ? Math.floor(remainingPct / (pctPerJobHour * usableHours)) : cap;
  // Always allow at least one job while budget remains; a short job still spends surplus.
  const target = Math.max(1, Math.min(cap, affordable));
  const launch = Math.max(0, Math.min(free, target - running));
  return {
    ...base,
    phase: launch > 0 ? "launch" : "idle",
    launch,
    drainHours: drain(running + launch),
    reason: launch > 0 ? `budget sustains ${target} job(s)` : "budget fully allocated",
  };
}

export interface UsageSample {
  at: number;
  utilizationPct: number;
  running: number;
}

/**
 * Observed weekly-percent per job-hour from consecutive samples taken while FTM jobs ran.
 * Returns null without enough signal; callers fall back to the prior.
 */
export function observedPctPerJobHour(samples: UsageSample[]): number | null {
  let pct = 0;
  let jobHours = 0;
  for (let i = 1; i < samples.length; i++) {
    const a = samples[i - 1]!;
    const b = samples[i]!;
    const dPct = b.utilizationPct - a.utilizationPct;
    const hours = (b.at - a.at) / 3_600_000;
    if (dPct < 0 || hours <= 0 || a.running === 0) continue; // reset or idle interval
    pct += dPct;
    jobHours += a.running * hours;
  }
  return jobHours >= 0.25 ? pct / jobHours : null;
}

/** Blend prior and observation; observation dominates as job-hours accumulate. */
export function estimateRate(prior: number, observed: number | null): number {
  return observed == null ? prior : 0.3 * prior + 0.7 * observed;
}

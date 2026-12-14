import type { ChecksProgress } from "@/git/checks-progress";
import { isCiActive, type CiRun } from "./model";

/**
 * One CI status for a whole project (or a workspace's CI tab), most urgent first:
 * a run in flight beats a recent failure, which beats a recent success.
 */
export type CiAggregateStatus = "running" | "failure" | "success" | "none";

export interface CiAggregate {
  status: CiAggregateStatus;
  /** Share of the in-flight runs finished, 0..1; only meaningful while running. */
  fraction: number;
}

/** A red ring stays up long enough to be noticed, but not for a dead branch forever. */
export const CI_FAILURE_WINDOW_MS = 30 * 60_000;
/** Green is a brief confirmation, not a standing state. */
export const CI_SUCCESS_WINDOW_MS = 2 * 60_000;

export const NO_CI_AGGREGATE: CiAggregate = { status: "none", fraction: 0 };

function runKey(run: CiRun): string {
  return `${run.provider}\u0000${run.pipeline}\u0000${run.branch ?? ""}`;
}

function runTime(run: CiRun): number {
  return run.startedAt ?? run.completedAt ?? 0;
}

/**
 * Only the latest run of each pipeline on each branch counts: a failure that a newer run has
 * since fixed is no longer the state of the project.
 */
export function aggregateCiRuns(runs: readonly CiRun[], now: number): CiAggregate {
  const latest = new Map<string, CiRun>();
  for (const run of runs) {
    const key = runKey(run);
    const current = latest.get(key);
    if (!current || runTime(run) > runTime(current)) latest.set(key, run);
  }

  const active: CiRun[] = [];
  let failed = false;
  let succeeded = false;
  for (const run of latest.values()) {
    if (isCiActive(run.status)) {
      active.push(run);
      continue;
    }
    const age = run.completedAt === null ? Number.POSITIVE_INFINITY : now - run.completedAt;
    if (run.status === "failure" && age <= CI_FAILURE_WINDOW_MS) failed = true;
    if (run.status === "success" && age <= CI_SUCCESS_WINDOW_MS) succeeded = true;
  }

  if (active.length > 0) {
    let sum = 0;
    let known = 0;
    for (const run of active) {
      if (run.progress === null) continue;
      sum += Math.min(Math.max(run.progress, 0), 1);
      known += 1;
    }
    return { status: "running", fraction: known === 0 ? 0 : sum / known };
  }
  if (failed) return { status: "failure", fraction: 1 };
  if (succeeded) return { status: "success", fraction: 1 };
  return NO_CI_AGGREGATE;
}

/**
 * Folds change-request checks (pushed on the workspace descriptors) into the CI-run aggregate.
 * Checks only contribute "running"; their results already show in the checks UI.
 */
export function combineCiWithChecks(ci: CiAggregate, checks: ChecksProgress): CiAggregate {
  if (ci.status === "running") return ci;
  if (checks.running) return { status: "running", fraction: checks.fraction };
  return ci;
}

/** ChecksProgressRing's input for a CiAggregate. */
export function ciAggregateToProgress(ci: CiAggregate): ChecksProgress {
  const running = ci.status === "running";
  return {
    total: 1,
    completed: running ? 0 : 1,
    fraction: ci.fraction,
    running,
  };
}

import { describe, expect, it } from "vitest";
import { EMPTY_CHECKS_PROGRESS } from "@/git/checks-progress";
import type { CiRun, CiStatus } from "./model";
import {
  aggregateCiRuns,
  ciAggregateToProgress,
  CI_FAILURE_WINDOW_MS,
  CI_SUCCESS_WINDOW_MS,
  combineCiWithChecks,
  NO_CI_AGGREGATE,
} from "./status-aggregate";

const NOW = 1_000_000_000;

function run(overrides: Partial<CiRun> & { status: CiStatus }): CiRun {
  return {
    id: `run-${Math.random()}`,
    provider: "local",
    pipeline: "build",
    branch: "main",
    number: null,
    trigger: null,
    progress: null,
    startedAt: NOW - 60_000,
    completedAt: overrides.status === "running" || overrides.status === "queued" ? null : NOW,
    url: null,
    jobs: [],
    ...overrides,
  };
}

describe("aggregateCiRuns", () => {
  it("is none with no runs", () => {
    expect(aggregateCiRuns([], NOW)).toEqual(NO_CI_AGGREGATE);
  });

  it("running beats failure and success", () => {
    const result = aggregateCiRuns(
      [
        run({ status: "failure", pipeline: "a" }),
        run({ status: "success", pipeline: "b" }),
        run({ status: "running", pipeline: "c", progress: 0.4 }),
      ],
      NOW,
    );
    expect(result).toEqual({ status: "running", fraction: 0.4 });
  });

  it("treats queued as running and averages known progress", () => {
    const result = aggregateCiRuns(
      [
        run({ status: "queued", pipeline: "a" }),
        run({ status: "running", pipeline: "b", progress: 0.2 }),
        run({ status: "running", pipeline: "c", progress: 0.6 }),
      ],
      NOW,
    );
    expect(result.status).toBe("running");
    expect(result.fraction).toBeCloseTo(0.4);
  });

  it("failure beats success", () => {
    const result = aggregateCiRuns(
      [run({ status: "success", pipeline: "a" }), run({ status: "failure", pipeline: "b" })],
      NOW,
    );
    expect(result.status).toBe("failure");
  });

  it("only the latest run of a pipeline on a branch counts", () => {
    const fixed = aggregateCiRuns(
      [
        run({
          status: "failure",
          startedAt: NOW - 120_000,
          completedAt: NOW - 90_000,
        }),
        run({
          status: "success",
          startedAt: NOW - 60_000,
          completedAt: NOW - 10_000,
        }),
      ],
      NOW,
    );
    expect(fixed.status).toBe("success");

    const otherBranch = aggregateCiRuns(
      [run({ status: "failure", branch: "feature" }), run({ status: "success", branch: "main" })],
      NOW,
    );
    expect(otherBranch.status).toBe("failure");
  });

  it("expires success quickly and failure later", () => {
    const oldSuccess = run({
      status: "success",
      completedAt: NOW - CI_SUCCESS_WINDOW_MS - 1,
    });
    expect(aggregateCiRuns([oldSuccess], NOW).status).toBe("none");

    const recentFailure = run({
      status: "failure",
      completedAt: NOW - CI_SUCCESS_WINDOW_MS - 1,
    });
    expect(aggregateCiRuns([recentFailure], NOW).status).toBe("failure");

    const oldFailure = run({
      status: "failure",
      completedAt: NOW - CI_FAILURE_WINDOW_MS - 1,
    });
    expect(aggregateCiRuns([oldFailure], NOW).status).toBe("none");
  });

  it("ignores cancelled and skipped runs", () => {
    expect(
      aggregateCiRuns(
        [run({ status: "cancelled", pipeline: "a" }), run({ status: "skipped", pipeline: "b" })],
        NOW,
      ).status,
    ).toBe("none");
  });
});

describe("combineCiWithChecks", () => {
  const runningChecks = {
    total: 4,
    completed: 1,
    fraction: 0.25,
    running: true,
  };

  it("running checks lift a non-running aggregate to running", () => {
    expect(combineCiWithChecks({ status: "failure", fraction: 1 }, runningChecks)).toEqual({
      status: "running",
      fraction: 0.25,
    });
    expect(combineCiWithChecks(NO_CI_AGGREGATE, runningChecks).status).toBe("running");
  });

  it("keeps the CI aggregate when checks are idle or CI is already running", () => {
    const ci = { status: "running" as const, fraction: 0.5 };
    expect(combineCiWithChecks(ci, runningChecks)).toBe(ci);
    expect(combineCiWithChecks(NO_CI_AGGREGATE, EMPTY_CHECKS_PROGRESS)).toBe(NO_CI_AGGREGATE);
  });
});

describe("ciAggregateToProgress", () => {
  it("maps running and finished aggregates for the ring", () => {
    expect(ciAggregateToProgress({ status: "running", fraction: 0.3 })).toMatchObject({
      running: true,
      fraction: 0.3,
    });
    expect(ciAggregateToProgress({ status: "failure", fraction: 1 }).running).toBe(false);
  });
});

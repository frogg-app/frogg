import { describe, expect, it } from "vitest";
import {
  filterCiRunsByBranch,
  isLocalCiJob,
  normalizeCiRun,
  normalizeProvider,
  type CiRun,
} from "./model";

function run(id: string, branch: string | null): CiRun {
  return {
    id,
    provider: "githubActions",
    pipeline: "CI",
    branch,
    number: 1,
    trigger: "push",
    status: "success",
    progress: 1,
    startedAt: null,
    completedAt: null,
    url: null,
    jobs: [],
  };
}

describe("filterCiRunsByBranch", () => {
  it("keeps every branch's runs when no branch is given, which is the pane's default", () => {
    const runs = [run("a", "main"), run("b", "feature/x")];
    expect(filterCiRunsByBranch(runs, null)).toEqual(runs);
  });

  it("narrows to one branch when the filter is on", () => {
    const runs = [run("a", "main"), run("b", "feature/x")];
    expect(filterCiRunsByBranch(runs, "main").map((entry) => entry.id)).toEqual(["a"]);
  });

  it("keeps runs whose branch the daemon did not report rather than hiding them", () => {
    const runs = [run("a", null), run("b", "feature/x")];
    expect(filterCiRunsByBranch(runs, "main").map((entry) => entry.id)).toEqual(["a"]);
  });
});

describe("local provider", () => {
  it("keeps local as its own provider and unknown ones as other", () => {
    expect(normalizeProvider("local")).toBe("local");
    expect(normalizeProvider("buildkite")).toBe("other");
  });

  it("normalizes a local run with no url and no progress", () => {
    const normalized = normalizeCiRun({
      id: "local:run:1",
      provider: "local",
      pipeline: "build",
      branch: "main",
      number: null,
      trigger: "cli",
      status: "running",
      progress: null,
      startedAt: "2026-10-02T10:00:00.000Z",
      completedAt: null,
      url: null,
      jobs: [
        {
          id: "local:job:1",
          name: "npm run build",
          status: "running",
          progress: null,
          startedAt: "2026-10-02T10:00:00.000Z",
          completedAt: null,
          url: null,
          runner: null,
          steps: [],
        },
      ],
    });
    expect(normalized.provider).toBe("local");
    expect(normalized.progress).toBeNull();
    expect(normalized.url).toBeNull();
    expect(isLocalCiJob(normalized.jobs[0]!)).toBe(true);
  });
});

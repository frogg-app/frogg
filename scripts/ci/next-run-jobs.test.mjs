import assert from "node:assert/strict";
import test from "node:test";
import {
  CUT_JOB,
  CUT_STEP,
  coreJobsState,
  cutPassed,
  hasStartedCut,
  supersededRuns,
} from "./next-run-jobs.mjs";

const job = (name, status, conclusion = null) => ({ name, status, conclusion });

test("the cut waits for every core job and stops at the first failure", () => {
  const names = ["rust client / check", "daemon / daemon bundle linux-x64"];
  assert.equal(coreJobsState([], names).state, "pending");
  assert.equal(
    coreJobsState([job(names[0], "completed", "success"), job(names[1], "in_progress")], names)
      .state,
    "pending",
  );
  assert.equal(
    coreJobsState(
      [job(names[0], "completed", "success"), job(names[1], "completed", "success")],
      names,
    ).state,
    "ready",
  );
  const failed = coreJobsState(
    [job(names[0], "completed", "cancelled"), job(names[1], "queued")],
    names,
  );
  assert.equal(failed.state, "failed");
  assert.deepEqual(failed.failed, ["rust client / check (cancelled)"]);
  assert.equal(
    coreJobsState([job(names[0], "completed", "skipped"), job(names[1], "queued")], names).state,
    "failed",
  );
});

test("a run counts as cutting once its cut step runs", () => {
  const cut = (status, conclusion) => [
    { name: CUT_JOB, steps: [{ name: CUT_STEP, status, conclusion }] },
  ];
  assert.equal(hasStartedCut([]), false);
  assert.equal(hasStartedCut([{ name: CUT_JOB, steps: [] }]), false);
  assert.equal(hasStartedCut(cut("queued", null)), false);
  assert.equal(hasStartedCut(cut("in_progress", null)), true);
  assert.equal(hasStartedCut(cut("completed", "success")), true);
  assert.equal(hasStartedCut(cut("completed", "skipped")), false);
});

test("a run that cut vouches for its commit even when a slower platform failed", () => {
  const run = (overrides = {}) => ({
    path: ".github/workflows/frogg-next.yml",
    event: "workflow_dispatch",
    head_branch: "frogg-next",
    head_sha: "abc",
    ...overrides,
  });
  const jobs = (conclusion, status = "completed") => [
    job("rust client / desktop macos-arm64", "completed", "cancelled"),
    { ...job(CUT_JOB, "in_progress"), steps: [{ name: CUT_STEP, status, conclusion }] },
  ];
  assert.equal(cutPassed(run(), jobs("success"), ["tag", "abc"]), true);
  assert.equal(cutPassed(run({ event: "push" }), jobs("success"), ["abc"]), true);
  assert.equal(cutPassed(run(), jobs("success"), ["other"]), false);
  assert.equal(cutPassed(run({ event: "pull_request" }), jobs("success"), ["abc"]), false);
  assert.equal(cutPassed(run({ head_branch: "feature" }), jobs("success"), ["abc"]), false);
  const other = run({ path: ".github/workflows/ci.yml" });
  assert.equal(cutPassed(other, jobs("success"), ["abc"]), false);
  for (const conclusion of ["failure", "cancelled", "skipped"]) {
    assert.equal(cutPassed(run(), jobs(conclusion), ["abc"]), false);
  }
  assert.equal(cutPassed(run(), jobs(null, "in_progress"), ["abc"]), false);
  assert.equal(cutPassed(run(), [], ["abc"]), false);
});

test("a push cancels older push runs that have not started their cut", () => {
  const run = (id, overrides = {}) => ({
    id,
    run_number: id,
    event: "push",
    status: "in_progress",
    head_branch: "frogg-next",
    ...overrides,
  });
  const cutting = [
    { name: CUT_JOB, steps: [{ name: CUT_STEP, status: "in_progress", conclusion: null }] },
  ];
  const runs = [
    run(1),
    run(2, { status: "completed" }),
    run(3),
    run(4, { event: "workflow_dispatch" }),
    run(5, { head_branch: "feature" }),
    run(6),
    run(7),
  ];
  assert.deepEqual(supersededRuns({ self: run(6), runs, jobsByRun: new Map([[3, cutting]]) }), [1]);
});

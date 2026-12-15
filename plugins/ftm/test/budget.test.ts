import { test } from "node:test";
import assert from "node:assert/strict";
import {
  DEFAULT_BUDGET,
  decide,
  estimateRate,
  observedPctPerJobHour,
  clampConcurrency,
} from "../src/budget.ts";
import { pickJobs, jobPrompt } from "../src/queue.ts";
import { parseUsage } from "../src/usage.ts";

const H = 3_600_000;
const now = 1_000 * H;
const at = (hoursToReset: number, util: number) => ({
  utilizationPct: util,
  resetsAt: now + hoursToReset * H,
});

test("idle outside the pre-reset window", () => {
  const d = decide(at(10, 20), now, 0, DEFAULT_BUDGET);
  assert.equal(d.phase, "idle");
  assert.equal(d.launch, 0);
});

test("launches up to the cap with lots of budget", () => {
  const d = decide(at(5, 20), now, 0, DEFAULT_BUDGET);
  assert.equal(d.phase, "launch");
  assert.equal(d.launch, 3);
});

test("hard cap of 3 even if configured higher", () => {
  assert.equal(decide(at(5, 0), now, 0, { ...DEFAULT_BUDGET, maxConcurrency: 10 }).launch, 3);
  assert.equal(clampConcurrency(10), 3);
});

test("only fills free slots", () => {
  assert.equal(decide(at(5, 20), now, 2, DEFAULT_BUDGET).launch, 1);
  assert.equal(decide(at(5, 20), now, 3, DEFAULT_BUDGET).reason, "at concurrency cap");
});

test("budget limits job count", () => {
  // 100-94-2 = 4% left, ~5.75 usable hours at 1.5%/h -> 0 affordable, floor to 1 job
  assert.equal(decide(at(6, 94), now, 0, DEFAULT_BUDGET).launch, 1);
  // 20% left over ~5.75h at 1.5%/h -> 2 jobs
  assert.equal(decide(at(6, 78), now, 0, DEFAULT_BUDGET).launch, 2);
});

test("no launch when reserve is exhausted", () => {
  const d = decide(at(3, 99), now, 0, DEFAULT_BUDGET);
  assert.equal(d.launch, 0);
  assert.equal(d.reason, "no budget left above reserve");
});

test("kill phase inside the kill margin", () => {
  assert.equal(decide(at(0.2, 50), now, 2, DEFAULT_BUDGET).phase, "kill");
  assert.equal(decide(at(-1, 50), now, 2, DEFAULT_BUDGET).phase, "kill");
});

test("drain estimate", () => {
  const d = decide(at(5, 70), now, 0, DEFAULT_BUDGET, 2);
  assert.ok(d.drainHours != null);
  assert.equal(d.drainHours, 28 / (d.launch * 2));
});

test("observed rate from samples, ignoring idle intervals and resets", () => {
  const s = [
    { at: 0, utilizationPct: 50, running: 2 },
    { at: H, utilizationPct: 54, running: 0 }, // 4% over 2 job-hours; next interval idle
    { at: 2 * H, utilizationPct: 60, running: 0 },
    { at: 3 * H, utilizationPct: 5, running: 0 }, // reset
  ];
  assert.equal(observedPctPerJobHour(s), 2);
  assert.equal(observedPctPerJobHour(s.slice(0, 1)), null);
  assert.equal(estimateRate(1, null), 1);
  assert.ok(Math.abs(estimateRate(1, 2) - 1.7) < 1e-9);
});

test("pickJobs filters category, status, live claims and active jobs; sorts by priority", () => {
  const base = {
    projectId: "p",
    status: "ready",
    category: "ftm",
    claimedBy: [] as { stale: boolean }[],
  };
  const todos = [
    { ...base, id: "a", title: "A", priority: "low" },
    { ...base, id: "b", title: "B", priority: "high" },
    { ...base, id: "c", title: "C", priority: "high", category: "other" },
    { ...base, id: "d", title: "D", priority: "high", status: "done" },
    { ...base, id: "e", title: "E", priority: "high", claimedBy: [{ stale: false }] },
    { ...base, id: "f", title: "F", priority: "urgent", claimedBy: [{ stale: true }] },
    { ...base, id: "g", title: "G", priority: "urgent" },
  ];
  const jobs = pickJobs(todos, ["packages/server"], "ftm", new Set(["todo:g"]), 10);
  assert.deepEqual(
    jobs.map((j) => j.key),
    ["todo:f", "todo:b", "todo:a", "review:packages/server"],
  );
  assert.equal(pickJobs(todos, [], "ftm", new Set(), 1).length, 1);
});

test("job prompt isolates work in its own worktree and forbids merges", () => {
  const p = jobPrompt(
    { kind: "todo", key: "todo:x1", projectId: "p", todoId: "x1", title: "X" },
    "ftm/",
  );
  assert.match(p, /git worktree add \.\.\/ftm-todo-x1 -b ftm\/todo-x1/);
  assert.match(p, /Never merge/);
});

test("parseUsage reads the weekly window", () => {
  assert.deepEqual(
    parseUsage({ seven_day: { utilization: 42, resets_at: "2026-12-12T00:00:00Z" } }),
    {
      utilizationPct: 42,
      resetsAt: Date.parse("2026-12-12T00:00:00Z"),
    },
  );
  assert.equal(parseUsage({}), null);
});

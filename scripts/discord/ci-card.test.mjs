import assert from "node:assert/strict";
import { test } from "node:test";
import {
  bar,
  cutWindow,
  findRun,
  jobFraction,
  mins,
  runSection,
  tracker,
  view,
} from "./ci-card.mjs";

const T0 = Date.parse("2026-01-01T00:00:00Z");
const at = (m) => new Date(T0 + m * 60_000).toISOString();
const run = (o = {}) => ({
  id: 1,
  name: "Frogg Next",
  path: ".github/workflows/frogg-next.yml",
  head_branch: "frogg-next",
  html_url: "https://x/1",
  status: "in_progress",
  conclusion: null,
  created_at: at(0),
  run_started_at: at(0),
  updated_at: at(20),
  workflow_id: 7,
  ...o,
});
const job = (name, status, conclusion = null, from = 0, to = null) => ({
  name,
  status,
  conclusion,
  html_url: `https://x/${name}`,
  started_at: at(from),
  completed_at: to === null ? null : at(to),
  steps: [{ status: "completed" }, { status: "in_progress" }],
});

test("bars and times", () => {
  assert.equal(bar(0), "░░░░░░░░░░");
  assert.equal(bar(0.55), "█████░░░░░");
  assert.equal(bar(1), "██████████");
  assert.equal(mins(20_000), "<1m");
  assert.equal(mins(75 * 60_000), "1h 15m");
});

test("a job runs against its usual time, else its steps, and never shows full early", () => {
  const j = job("a", "in_progress");
  assert.equal(jobFraction(j, 10 * 60_000, T0 + 5 * 60_000), 0.5);
  assert.equal(jobFraction(j, 10 * 60_000, T0 + 50 * 60_000), 0.95);
  assert.equal(jobFraction(j, undefined, T0 + 5 * 60_000), 0.5);
  assert.equal(jobFraction(job("b", "queued"), 1000, T0 + 60_000), 0);
});

test("a run lists running jobs, counts the rest and leaves out skipped ones", () => {
  const jobs = [
    job("lint", "completed", "success", 0, 2),
    job("bench", "completed", "skipped", 0, 0),
    job("android", "in_progress", null, 2),
    job("smoke", "queued"),
  ];
  const usual = { total: 20 * 60_000, jobs: { android: 10 * 60_000 } };
  const out = runSection({ run: run(), jobs, usual }, T0 + 10 * 60_000);
  assert.match(out, /10m, about 10m left/);
  assert.match(out, /█████░░░░░  50%` \*\*overall/);
  assert.match(out, /████████░░  80%` android · 8m/);
  assert.match(out, /1 passed · 1 waiting/);
  assert.doesNotMatch(out, /bench/);
});

test("a failed run names the failed job", () => {
  const s = {
    run: run({ status: "completed", conclusion: "failure" }),
    jobs: [job("lint", "completed", "failure", 0, 1)],
    usual: null,
  };
  const v = view({ sections: [s] }, T0);
  assert.equal(v.kind, "error");
  assert.equal(v.over, true);
  assert.match(v.body, /❌ \[lint\]/);
});

test("the cut job is found by name, never a skipped one", () => {
  assert.equal(cutWindow([job("ci / cut beta", "completed", "skipped", 0, 0)]), null);
  assert.equal(cutWindow([job("cut frogg next", "completed", "success", 1, 5)]).from, T0 + 60_000);
});

test("a cut is followed to its published release", async () => {
  const ok = { status: "completed", conclusion: "success" };
  const release = run({
    id: 2,
    name: "Release",
    path: ".github/workflows/release.yml",
    created_at: at(6),
    ...ok,
  });
  const gh = async (path) => {
    if (path.includes("/jobs"))
      return { jobs: [job("cut frogg next", "completed", "success", 5, 6)] };
    if (path === "actions/runs/1") return run(ok);
    if (path === "actions/runs/2") return release;
    if (path.startsWith("actions/workflows/release.yml"))
      return { workflow_runs: [run({ id: 3, created_at: at(90) }), release, run({ id: 4 })] };
    if (path.startsWith("releases"))
      return [
        ...Array.from({ length: 20 }, () => ({ draft: true, tag_name: "v9" })),
        { draft: false, published_at: at(9), tag_name: "v1.8.0-next.1" },
        { draft: false, published_at: at(-9), tag_name: "v1.8.0-next.0" },
      ].slice(0, Number(/per_page=(\d+)/.exec(path)[1]));
    return { workflow_runs: [] };
  };
  const v = await tracker(gh, "1")();
  assert.equal(v.over, true);
  assert.equal(v.kind, "done");
  assert.equal(v.head, "1.8.0-next.1 is ready");
});

test("findRun takes an id as is and refuses an old run", async () => {
  assert.equal(await findRun(null, "123"), "123");
  await assert.rejects(
    findRun(async () => ({ workflow_runs: [run()] }), "ci.yml", 1),
    /no run/,
  );
});

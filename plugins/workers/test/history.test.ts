import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { History, POINTS } from "../src/history.ts";
import { panelItems, type Computer } from "../src/view.ts";

const pc = (over: Partial<Computer>): Computer => ({
  code: "a",
  name: "DESK",
  os: "linux",
  version: "0.8.6",
  state: "approved",
  connected: true,
  slots: 2,
  jobs: 0,
  why: "",
  ...over,
});
const HALF_HOUR = 30 * 60_000;

test("counts each job once, keeps it over a restart and forgets it after a day", async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "workers-history-"));
  try {
    let now = 1000 * HALF_HOUR;
    const h = await History.open(dir, () => now);
    h.note([pc({})]);
    h.note([pc({ jobs: 2 })]);
    h.note([pc({ jobs: 2, why: "x" })]);
    h.note([pc({ jobs: 1, building: true })]);
    assert.equal(h.of("a").length, POINTS);
    assert.equal(h.of("a").at(-1), 3);
    now += HALF_HOUR;
    h.note([pc({ jobs: 1, ciJob: true })]);
    assert.deepEqual(h.of("a").slice(-2), [3, 1]);
    await h.stop();

    const again = await History.open(dir, () => now);
    assert.deepEqual(again.of("a").slice(-2), [3, 1]);
    assert.deepEqual(again.of("b"), Array(POINTS).fill(0));
    now += (POINTS - 1) * HALF_HOUR;
    assert.equal(again.of("a")[0], 1);
    now += HALF_HOUR;
    assert.deepEqual(again.of("a"), Array(POINTS).fill(0));

    await writeFile(path.join(dir, "history.json"), "damaged");
    assert.deepEqual((await History.open(dir)).of("a"), Array(POINTS).fill(0));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("an approved worker has a line of its jobs, also while it is away", () => {
  const sent = () => [0, 2, 1];
  const line = (over: Partial<Computer>) =>
    panelItems([pc(over)], undefined, sent)[0].meters?.at(-1);
  assert.deepEqual(line({}), {
    label: "Jobs",
    values: [0, 2, 1],
    text: "3 in the last 24 hours",
    detail: "Jobs sent to this worker, per half hour",
    tone: "info",
  });
  assert.ok(line({ connected: false }));
  assert.equal(line({ state: "waiting" }), undefined);
});

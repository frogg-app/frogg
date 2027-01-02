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
    assert.equal(h.of("a").values.length, POINTS);
    assert.equal(h.of("a").values.at(-1), 3);
    assert.equal(h.of("a").start + (POINTS - 1) * h.of("a").step, now);
    now += HALF_HOUR;
    h.note([pc({ jobs: 1, ciJob: true })]);
    assert.deepEqual(h.of("a").values.slice(-2), [3, 1]);
    await h.stop();

    const again = await History.open(dir, () => now);
    assert.deepEqual(again.of("a").values.slice(-2), [3, 1]);
    assert.deepEqual(again.of("b").values, Array(POINTS).fill(0));
    now += (POINTS - 1) * HALF_HOUR;
    assert.equal(again.of("a").values[0], 1);
    now += HALF_HOUR;
    assert.deepEqual(again.of("a").values, Array(POINTS).fill(0));

    await writeFile(path.join(dir, "history.json"), "damaged");
    assert.deepEqual((await History.open(dir)).of("a").values, Array(POINTS).fill(0));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("an approved worker opens with its details and what this host gives it", () => {
  const settings = { name: "Den", paused: true, browsers: true, builds: true, ci: true };
  const offers = { slots: 2, builds: true, ci: false };
  const [item] = panelItems([pc({ name: "Den", pcName: "DESK", slots: 0, settings, offers })]);
  assert.equal(item.badge, "Paused here");
  assert.match(item.dialog!.markdown, /Name on the PC:\*\* DESK/);
  assert.match(item.dialog!.markdown, /allows now:\*\* 2 browsers at once, builds\n/);
  assert.deepEqual(item.dialog!.values, settings);
  const about = Object.fromEntries(item.dialog!.fields.map((f) => [f.key, f.description]));
  assert.match(about.ci!, /owner/);
  assert.equal(about.builds, undefined);
  assert.equal(panelItems([pc({ state: "waiting", settings })])[0].dialog, undefined);
});

test("the sandbox can be turned off only where the PC's owner allows it, and always on", () => {
  const settings = { name: "", paused: false, browsers: true, builds: true, ci: true };
  const methods = (over: Partial<Computer>) =>
    panelItems([pc({ settings, ...over })])[0].dialog!.actions.map((a) => a.method);
  const sandbox = { known: true, mayTurnOff: false };
  assert.deepEqual(methods({}), []);
  assert.deepEqual(methods({ sandbox }), []);
  assert.deepEqual(methods({ sandbox, unsandboxed: true }), ["workers.sandbox-on"]);
  assert.deepEqual(methods({ sandbox: { known: true, mayTurnOff: true } }), [
    "workers.sandbox-off",
  ]);
});

test("an approved worker has a line of its jobs, also while it is away", () => {
  const sent = () => ({ values: [0, 2, 1], start: 1000, step: HALF_HOUR });
  const line = (over: Partial<Computer>) =>
    panelItems([pc(over)], undefined, sent)[0].meters?.at(-1);
  assert.deepEqual(line({}), {
    label: "Jobs",
    values: [0, 2, 1],
    start: 1000,
    step: HALF_HOUR,
    text: "3 in the last 24 hours",
    detail: "Jobs sent to this worker, per half hour",
    tone: "info",
  });
  assert.ok(line({ connected: false }));
  assert.equal(line({ state: "waiting" }), undefined);
});

import assert from "node:assert/strict";
import { mkdtemp, rm, stat } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { JobLog } from "../src/jobs.ts";
import { jobRows } from "../src/view.ts";

test("puts a job together from its parts, and keeps it over a restart", async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "workers-jobs-"));
  try {
    const log = await JobLog.open(dir, () => 9000);
    log.note(1, { worker: "a", kind: "browser", started: 1000 });
    log.note(1, { title: "shot.mjs", source: "frogg", agent: true });
    log.note(2, {
      worker: "a",
      kind: "ci",
      title: "o/r: test",
      run: "ab",
      started: 2000,
    });
    log.note(3, { worker: "b", kind: "build", started: 3000 });
    log.note(1, { ended: 4000, ok: false, result: "PC is in use" });
    // Its program closing comes after, and must not change that.
    log.note(1, { ended: 5000, ok: null, result: "" });
    log.note(7, { title: "never started" });
    const rows = jobRows(log.of("a"));
    assert.deepEqual(
      rows.map((r) => [r.title, r.badge, r.start, r.end]),
      [
        ["o/r: test", "Running", 2000, undefined],
        ["shot.mjs", "Failed", 1000, 4000],
      ],
    );
    assert.equal(rows[1].subtitle, "Browser · frogg · by an agent · PC is in use");
    assert.deepEqual(rows[0].actions?.[0].params, { code: "ab" });

    await log.stop();
    assert.equal((await stat(path.join(dir, "jobs.json"))).mode & 0o777, 0o600);
    const again = await JobLog.open(dir);
    assert.deepEqual(
      again.of("a").map((j) => [j.title, j.ended]),
      [
        ["o/r: test", 9000],
        ["shot.mjs", 4000],
      ],
    );
    // A new hub counts from 1 again.
    again.note(1, { worker: "a", kind: "build", started: Date.now() });
    assert.equal(again.of("a").length, 3);
    assert.equal(again.of("a")[0].title, undefined);
    // Those older than a week go.
    await again.stop();
    assert.equal(again.of("a").length, 1);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

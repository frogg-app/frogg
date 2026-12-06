import { EventEmitter } from "node:events";
import { describe, expect, test } from "vitest";

import {
  DEFAULT_CHILD_OOM_SCORE_ADJ,
  installChildOomScore,
  resolveChildOomScoreAdj,
} from "./child-oom-score.js";

type FakeModule = Record<"spawn" | "exec" | "execFile" | "fork", () => { pid: number }>;

function fakeModule(): FakeModule {
  let nextPid = 100;
  const make = () => Object.assign(new EventEmitter(), { pid: nextPid++ });
  return { spawn: make, exec: make, execFile: make, fork: make };
}

describe("child OOM score", () => {
  test("resolves default, override and opt-out", () => {
    expect(resolveChildOomScoreAdj({})).toBe(DEFAULT_CHILD_OOM_SCORE_ADJ);
    expect(resolveChildOomScoreAdj({ FROGG_CHILD_OOM_SCORE_ADJ: "800" })).toBe(800);
    expect(resolveChildOomScoreAdj({ FROGG_CHILD_OOM_SCORE_ADJ: "off" })).toBeNull();
    expect(resolveChildOomScoreAdj({ FROGG_CHILD_OOM_SCORE_ADJ: "-5" })).toBe(
      DEFAULT_CHILD_OOM_SCORE_ADJ,
    );
  });

  test("raises the score of every spawned child once installed", () => {
    const mod = fakeModule();
    const writes: Array<[number, number]> = [];
    const installed = installChildOomScore({
      platform: "linux",
      env: {},
      module: mod as never,
      write: (pid, score) => writes.push([pid, score]),
    });
    expect(installed).toBe(true);
    mod.spawn();
    mod.execFile();
    expect(writes).toEqual([
      [100, 500],
      [101, 500],
    ]);
    installChildOomScore({ platform: "linux", env: {}, module: mod as never, write: () => {} });
    mod.fork();
    expect(writes).toHaveLength(3);
  });

  test("swallows write failures and skips non-linux", () => {
    const mod = fakeModule();
    installChildOomScore({
      platform: "linux",
      env: {},
      module: mod as never,
      write: () => {
        throw new Error("ESRCH");
      },
    });
    expect(mod.spawn().pid).toBe(100);
    expect(
      installChildOomScore({ platform: "darwin", env: {}, module: fakeModule() as never }),
    ).toBe(false);
  });
});

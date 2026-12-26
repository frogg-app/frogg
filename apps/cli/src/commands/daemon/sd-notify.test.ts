import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, test } from "vitest";

import {
  reclaimMainPid,
  startSystemdNotify,
  stripNotifyEnv,
  watchdogIntervalMs,
  type SdNotifyDeps,
} from "./sd-notify.js";

function harness(env: NodeJS.ProcessEnv, alive: () => boolean) {
  const sent: string[] = [];
  const timers = new Map<number, { fn: () => void; ms: number }>();
  let next = 0;
  const deps: SdNotifyDeps = {
    env,
    probe: async () => alive(),
    send: (state) => sent.push(state),
    setInterval: (fn, ms) => {
      timers.set(++next, { fn, ms });
      return next as unknown as { unref?(): void };
    },
    clearInterval: (handle) => timers.delete(handle as number),
  };
  const fire = async () => {
    for (const timer of timers.values()) timer.fn();
    await new Promise((resolve) => setTimeout(resolve, 0));
  };
  return { deps, sent, timers, fire };
}

const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

describe("Node-fallback sd_notify", () => {
  test("does nothing without NOTIFY_SOCKET", async () => {
    const h = harness({}, () => true);
    startSystemdNotify(h.deps);
    await flush();
    expect(h.sent).toEqual([]);
    expect(h.timers.size).toBe(0);
  });

  test("READY once the daemon answers, then WATCHDOG only while it keeps answering", async () => {
    let alive = false;
    const h = harness({ NOTIFY_SOCKET: "/run/notify", WATCHDOG_USEC: "30000000" }, () => alive);
    const stop = startSystemdNotify(h.deps);
    await flush();
    expect(h.sent).toEqual([]);
    alive = true;
    await h.fire();
    expect(h.sent).toEqual(["READY=1"]);
    expect([...h.timers.values()].map((t) => t.ms)).toEqual([15_000]);
    await h.fire();
    expect(h.sent).toEqual(["READY=1", "WATCHDOG=1"]);
    alive = false;
    await h.fire();
    expect(h.sent).toEqual(["READY=1", "WATCHDOG=1"]);
    stop();
    expect(h.timers.size).toBe(0);
  });

  test("strips notify variables from the child environment", () => {
    expect(
      stripNotifyEnv({ NOTIFY_SOCKET: "/x", WATCHDOG_USEC: "1", WATCHDOG_PID: "2", PATH: "/b" }),
    ).toEqual({ PATH: "/b" });
    expect(watchdogIntervalMs({})).toBeNull();
    expect(watchdogIntervalMs({ WATCHDOG_USEC: "30000000" })).toBe(15_000);
  });
});

test.skipIf(process.platform === "win32")(
  "takes the main process role back, and does without systemd-notify",
  async () => {
    const dir = mkdtempSync(path.join(tmpdir(), "sd-notify-"));
    const log = path.join(dir, "log");
    const tool = path.join(dir, "systemd-notify");
    writeFileSync(tool, `#!/bin/sh\necho "$@" >> "${log}"\n`);
    chmodSync(tool, 0o755);
    try {
      await reclaimMainPid({ PATH: `${dir}:/usr/bin:/bin` });
      await reclaimMainPid({ PATH: `${dir}:/usr/bin:/bin`, NOTIFY_SOCKET: "/run/x" });
      expect(readFileSync(log, "utf8")).toBe(`MAINPID=${process.pid}\n`);
      await reclaimMainPid({ PATH: "/nowhere", NOTIFY_SOCKET: "/run/x" });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  },
);

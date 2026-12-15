import { describe, expect, test, vi } from "vitest";

import { createTestLogger } from "../../test-utils/test-logger.js";
import type { ManagedAgent } from "./agent-manager.js";
import { IdleRuntimeReaper } from "./idle-runtime-reaper.js";

const MINUTE = 60_000;
const NOW = 1_000 * MINUTE;

function agent(id: string, idleMinutes: number | null, overrides: object = {}) {
  const release = vi.fn(async () => true);
  return {
    release,
    agent: {
      id,
      provider: "claude",
      lifecycle: "idle",
      pendingReplacement: false,
      pendingPermissions: new Map(),
      session: {
        getIdleRuntimeSince: () => (idleMinutes === null ? null : NOW - idleMinutes * MINUTE),
        releaseIdleRuntime: release,
      },
      ...overrides,
    } as unknown as ManagedAgent,
  };
}

async function sweep(agents: ReturnType<typeof agent>[], inFlight: string[] = []) {
  await new IdleRuntimeReaper({
    listAgents: () => agents.map((entry) => entry.agent),
    hasInFlightRun: (id) => inFlight.includes(id),
    logger: createTestLogger(),
    now: () => NOW,
  }).sweep();
  return agents.filter((entry) => entry.release.mock.calls.length > 0).map((e) => e.agent.id);
}

describe("IdleRuntimeReaper", () => {
  test("stops processes idle for 30 minutes and leaves newer ones", async () => {
    expect(await sweep([agent("old", 30), agent("recent", 29)])).toEqual(["old"]);
  });

  test("skips agents that are busy or whose session says no", async () => {
    const busy = [
      agent("running", 99, { lifecycle: "running" }),
      agent("in-flight", 99),
      agent("permission", 99, { pendingPermissions: new Map([["p", {}]]) }),
      agent("replacing", 99, { pendingReplacement: true }),
      agent("background-work", null),
      agent("other-provider", 99, { session: {} }),
      agent("closed", 99, { lifecycle: "closed", session: null }),
    ];
    expect(await sweep(busy, ["in-flight"])).toEqual([]);
  });

  test("keeps five idle processes, stopping the longest idle beyond that", async () => {
    const agents = [12, 6, 20, 7, 8, 9, 10].map((minutes) => agent(`idle-${minutes}`, minutes));
    expect((await sweep(agents)).sort()).toEqual(["idle-12", "idle-20"]);
  });

  test("never stops a process idle for under five minutes early", async () => {
    expect(await sweep([1, 1, 2, 2, 3, 3, 4, 4].map((m, i) => agent(`${i}`, m)))).toEqual([]);
  });

  test("a failed stop does not prevent the others", async () => {
    const broken = agent("broken", 40);
    broken.release.mockRejectedValue(new Error("no"));
    expect(await sweep([broken, agent("fine", 40)])).toEqual(["broken", "fine"]);
  });
});

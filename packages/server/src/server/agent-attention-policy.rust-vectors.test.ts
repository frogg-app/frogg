// Shared vectors for the Rust port of the attention policy (apps/daemon-rs/src/push/policy.rs).
// Regenerate with FROGG_UPDATE_RUST_VECTORS=1 when the policy changes on purpose.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { computeNotificationPlan, type ClientPresenceState } from "./agent-attention-policy.js";

const FIXTURE = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../apps/daemon-rs/tests/fixtures/push/attention-plan.json",
);

const NOW = 1_000_000;
const state = (over: Partial<ClientPresenceState>): ClientPresenceState => ({
  appVisible: true,
  lastActivityAtMs: NOW - 1_000,
  focusedAgentId: null,
  focusedTerminalId: null,
  ...over,
});

const INPUTS = [
  { name: "nobody connected", allStates: [], focusTarget: null, pushEligible: true },
  { name: "nobody connected, not eligible", allStates: [], focusTarget: null, pushEligible: false },
  {
    name: "idle clients only",
    allStates: [state({ lastActivityAtMs: NOW - 180_001 }), state({ lastActivityAtMs: null })],
    focusTarget: { kind: "agent" as const, id: "a" },
    pushEligible: true,
  },
  {
    name: "present at the threshold",
    allStates: [state({ lastActivityAtMs: NOW - 180_000 })],
    focusTarget: { kind: "agent" as const, id: "a" },
    pushEligible: true,
  },
  {
    name: "focused visible client suppresses",
    allStates: [state({}), state({ focusedAgentId: "a" })],
    focusTarget: { kind: "agent" as const, id: "a" },
    pushEligible: true,
  },
  {
    name: "focused but hidden picks most recent",
    allStates: [
      state({ appVisible: false, focusedAgentId: "a", lastActivityAtMs: NOW - 10 }),
      state({ lastActivityAtMs: NOW - 500 }),
    ],
    focusTarget: { kind: "agent" as const, id: "a" },
    pushEligible: true,
  },
  {
    name: "terminal focus",
    allStates: [state({ focusedTerminalId: "t" })],
    focusTarget: { kind: "terminal" as const, id: "t" },
    pushEligible: true,
  },
  {
    name: "future activity clamps to now; ties keep the first",
    allStates: [state({ lastActivityAtMs: NOW + 5_000 }), state({ lastActivityAtMs: NOW })],
    focusTarget: null,
    pushEligible: true,
  },
];

describe("attention policy Rust vectors", () => {
  it("matches the shared fixture", () => {
    const built = INPUTS.map(({ name, ...input }) => {
      const full = { ...input, nowMs: NOW };
      return { name, input: full, plan: computeNotificationPlan(full) };
    });
    if (process.env.FROGG_UPDATE_RUST_VECTORS === "1" || !existsSync(FIXTURE)) {
      writeFileSync(FIXTURE, `${JSON.stringify(built, null, 2)}\n`);
    }
    expect(JSON.parse(readFileSync(FIXTURE, "utf8"))).toEqual(built);
  });
});

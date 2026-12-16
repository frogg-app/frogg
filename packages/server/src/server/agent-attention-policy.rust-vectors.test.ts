// Shared vectors for the Rust port of the attention policy (apps/daemon-rs/src/push/policy.rs).
// Regenerate with FROGG_UPDATE_RUST_VECTORS=1 when the policy changes on purpose.
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { buildAgentAttentionNotificationPayload } from "@frogg/protocol/agent-attention-notification";

import { computeNotificationPlan, type ClientPresenceState } from "./agent-attention-policy.js";

const FIXTURE = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../apps/daemon-rs/tests/fixtures/push/attention-plan.json",
);

const NOTIFICATION_FIXTURE = path.resolve(path.dirname(FIXTURE), "attention-notification.json");

const NOW = 1_000_000;
const state = (over: Partial<ClientPresenceState>): ClientPresenceState => ({
  appVisible: true,
  lastActivityAtMs: NOW - 1_000,
  focusedAgentId: null,
  focusedTerminalId: null,
  ...over,
});

const INPUTS = [
  {
    name: "nobody connected",
    allStates: [],
    focusTarget: null,
    pushEligible: true,
  },
  {
    name: "nobody connected, not eligible",
    allStates: [],
    focusTarget: null,
    pushEligible: false,
  },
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
      state({
        appVisible: false,
        focusedAgentId: "a",
        lastActivityAtMs: NOW - 10,
      }),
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

const NOTIFICATION_INPUTS = [
  {
    name: "finished, no message",
    reason: "finished" as const,
    assistantMessage: null,
  },
  {
    name: "finished, markdown stripped",
    reason: "finished" as const,
    assistantMessage:
      "# Done\n\n- **Fixed** the `bug` in [parser](http://x/y)\n> quoted _note_ ~~old~~ <http://a.b>\n```ts\ncode()\n```",
  },
  {
    name: "finished, long",
    reason: "finished" as const,
    assistantMessage: "word ".repeat(80),
  },
  { name: "error", reason: "error" as const, assistantMessage: "ignored" },
  {
    name: "permission, none",
    reason: "permission" as const,
    permissionRequest: null,
  },
  {
    name: "permission, title and description",
    reason: "permission" as const,
    permissionRequest: {
      id: "p",
      provider: "claude",
      name: "Bash",
      kind: "tool" as const,
      title: "Run ls",
      description: "List files",
    },
  },
  {
    name: "permission, input only",
    reason: "permission" as const,
    permissionRequest: {
      id: "p",
      provider: "claude",
      name: "Bash",
      kind: "tool" as const,
      input: { command: "ls -la" },
    },
  },
  {
    name: "permission, name only",
    reason: "permission" as const,
    permissionRequest: {
      id: "p",
      provider: "claude",
      name: " Edit ",
      kind: "tool" as const,
    },
  },
];

describe("attention notification Rust vectors", () => {
  it("matches the shared fixture", () => {
    const built = NOTIFICATION_INPUTS.map(({ name, ...rest }) => {
      const input = {
        serverId: "srv_1",
        workspaceId: "ws",
        agentId: "a",
        ...rest,
      };
      return {
        name,
        input,
        payload: buildAgentAttentionNotificationPayload(input),
      };
    });
    if (process.env.FROGG_UPDATE_RUST_VECTORS === "1" || !existsSync(NOTIFICATION_FIXTURE)) {
      writeFileSync(NOTIFICATION_FIXTURE, `${JSON.stringify(built, null, 2)}\n`);
    }
    expect(JSON.parse(readFileSync(NOTIFICATION_FIXTURE, "utf8"))).toEqual(built);
  });
});

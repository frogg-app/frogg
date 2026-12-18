import { describe, test, expect, beforeEach, afterEach, vi } from "vitest";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

function tmpCwd(): string {
  return mkdtempSync(path.join(tmpdir(), "daemon-e2e-"));
}

interface TimelineSpec {
  count?: number;
  item: Record<string, unknown>;
}

/**
 * Commits scripted timeline rows through one fake-provider turn ("emit timeline items:", served
 * by both the TS fake and the Rust mock), so the suite runs over the wire against either daemon.
 * The turn's prompt is itself a user_message row; returns its seq, so the first scripted row is
 * `promptSeq + 1`. Node coalesces streamed text and tool updates that arrive within one window
 * (AgentStreamCoalescer) and Rust commits each, so assertions on assistant or tool rows derive
 * seqs from the timeline rather than counting scripted items; user_message rows are exact.
 */
async function seedTimeline(
  ctx: DaemonTestContext,
  agentId: string,
  specs: TimelineSpec[],
): Promise<number> {
  const before = await ctx.client.fetchAgentTimeline(agentId, {
    direction: "tail",
    limit: 1,
    projection: "canonical",
  });
  await ctx.client.sendMessage(agentId, `emit timeline items: ${JSON.stringify(specs)}`);
  expect((await ctx.client.waitForFinish(agentId, 20_000)).status).toBe("idle");
  return (before.endCursor?.seq ?? 0) + 1;
}

/** The agent's last committed seq. */
async function lastSeq(ctx: DaemonTestContext, agentId: string): Promise<number> {
  const tail = await ctx.client.fetchAgentTimeline(agentId, {
    direction: "tail",
    limit: 1,
    projection: "canonical",
  });
  return tail.endCursor?.seq ?? 0;
}

const userRows = (count: number): TimelineSpec => ({
  count,
  item: { type: "user_message", text: "row {i}" },
});

/**
 * A tool call that starts at `promptSeq + 1`, then streamed text, then the call's completion as
 * the last row. Returns the prompt's seq.
 */
async function appendToolLifecycleAcrossCursor(
  ctx: DaemonTestContext,
  agentId: string,
): Promise<number> {
  const tool = (status: string, output: unknown) => ({
    type: "tool_call",
    callId: "call_1",
    name: "shell",
    status,
    error: null,
    detail: { type: "unknown", input: { cmd: "sleep 10" }, output },
  });
  return seedTimeline(ctx, agentId, [
    { item: tool("running", null) },
    { count: 248, item: { type: "assistant_message", text: "background {i}" } },
    { item: tool("completed", { stdout: "done" }) },
  ]);
}

describe("daemon E2E - timeline window", () => {
  let ctx: DaemonTestContext;

  beforeEach(async () => {
    ctx = await createDaemonTestContext();
  });

  afterEach(async () => {
    vi.restoreAllMocks();
    await ctx.cleanup();
  }, 60_000);

  test("canonical tail limit returns one finalized committed assistant row at the window boundary", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Window Boundary Test",
        modeId: "full-access",
      });

      const expected = "READY";
      await ctx.client.sendMessage(agent.id, `Respond with exactly: ${expected}`);
      const finalState = await ctx.client.waitForFinish(agent.id, 5_000);
      expect(finalState.status).toBe("idle");

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 1,
        projection: "canonical",
      });

      const assistantTexts = timeline.entries
        .filter((entry) => entry.item.type === "assistant_message")
        .map((entry) => entry.item.text);

      expect(assistantTexts).toEqual([expected]);
      expect(timeline.startCursor?.seq).toBe(timeline.endCursor?.seq);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  }, 30_000);

  test("canonical tail limit does not widen to full history once boundary is resolved", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Window Scope Test",
        modeId: "full-access",
      });

      await ctx.client.sendMessage(agent.id, "Respond with exactly: FIRST");
      expect((await ctx.client.waitForFinish(agent.id, 5_000)).status).toBe("idle");

      const expected = "SECOND";
      await ctx.client.sendMessage(agent.id, `Respond with exactly: ${expected}`);
      expect((await ctx.client.waitForFinish(agent.id, 5_000)).status).toBe("idle");

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 1,
        projection: "canonical",
      });

      const assistantTexts = timeline.entries
        .filter((entry) => entry.item.type === "assistant_message")
        .map((entry) => entry.item.text);

      expect(assistantTexts.join("")).toBe(expected);
      expect(timeline.hasOlder).toBe(true);
      expect(timeline.startCursor?.seq).toBeGreaterThan(1);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  }, 30_000);

  test("timeline fetch returns one projected in-progress tool call instead of lifecycle deltas", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Tool Projection Test",
        modeId: "full-access",
      });

      // The seeding prompt is the user_message row (seq 1); the 120 lifecycle rows follow it.
      const promptSeq = await seedTimeline(ctx, agent.id, [
        {
          count: 120,
          item: {
            type: "tool_call",
            callId: "call_1",
            name: "shell",
            status: "running",
            error: null,
            detail: {
              type: "unknown",
              input: { cmd: "sleep 10" },
              output: { progress: "{i}" },
            },
          },
        },
      ]);
      expect(promptSeq).toBe(1);

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 100,
        projection: "projected",
      });

      const toolEntries = timeline.entries.filter((entry) => entry.item.type === "tool_call");
      expect(timeline.projection).toBe("projected");
      expect(timeline.entries.map((entry) => entry.item.type)).toEqual([
        "user_message",
        "tool_call",
      ]);
      expect(toolEntries).toHaveLength(1);
      expect(toolEntries[0]?.collapsed).toContain("tool_lifecycle");
      const end = await lastSeq(ctx, agent.id);
      expect(end).toBeGreaterThan(2);
      expect(toolEntries[0]?.sourceSeqRanges).toEqual([{ startSeq: 2, endSeq: end }]);
      expect(timeline.endCursor?.seq).toBe(end);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("canonical after fetch returns only committed rows after the cursor", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Canonical Catch-up Test",
        modeId: "full-access",
      });

      await appendToolLifecycleAcrossCursor(ctx, agent.id);
      const last = await lastSeq(ctx, agent.id);

      const baseline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 0,
      });
      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "after",
        cursor: { epoch: baseline.epoch, seq: last - 1 },
        limit: 100,
        projection: "canonical",
      });

      expect(timeline.projection).toBe("canonical");
      expect(timeline.entries).toHaveLength(1);
      expect(timeline.startCursor?.seq).toBe(last);
      expect(timeline.endCursor?.seq).toBe(last);
      expect(timeline.entries[0]?.seqStart).toBe(last);
      expect(timeline.entries[0]?.seqEnd).toBe(last);
      expect(timeline.entries[0]?.sourceSeqRanges).toEqual([{ startSeq: last, endSeq: last }]);
      expect(timeline.entries[0]?.item.type).toBe("tool_call");
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("projected after fetch returns the full projected tool item for a new lifecycle update", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Tool Catch-up Test",
        modeId: "full-access",
      });

      const base = await appendToolLifecycleAcrossCursor(ctx, agent.id);
      const last = await lastSeq(ctx, agent.id);

      const baseline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 0,
      });
      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "after",
        cursor: { epoch: baseline.epoch, seq: last - 1 },
        limit: 100,
        projection: "projected",
      });

      expect(timeline.projection).toBe("projected");
      expect(timeline.entries).toHaveLength(1);
      expect(timeline.startCursor?.seq).toBe(last);
      expect(timeline.endCursor?.seq).toBe(last);
      expect(timeline.entries[0]?.seqStart).toBe(base + 1);
      expect(timeline.entries[0]?.seqEnd).toBe(last);
      expect(timeline.entries[0]?.sourceSeqRanges).toEqual([
        { startSeq: base + 1, endSeq: base + 1 },
        { startSeq: last, endSeq: last },
      ]);
      expect(timeline.entries[0]?.item.type).toBe("tool_call");
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("reset timeline fetch reports older history when the reset slice starts after window min", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Reset HasOlder Test",
        modeId: "full-access",
      });

      const base = await seedTimeline(ctx, agent.id, [userRows(600)]);

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        cursor: { epoch: "stale-epoch", seq: base + 600 },
        limit: 200,
      });

      expect(timeline.reset).toBe(true);
      expect(timeline.staleCursor).toBe(true);
      expect(timeline.startCursor?.seq).toBeGreaterThan(timeline.window.minSeq);
      expect(timeline.hasOlder).toBe(true);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("tail fetch does not re-fetch full plain chat history", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Tail Bounded Fetch Test",
        modeId: "full-access",
      });
      const base = await seedTimeline(ctx, agent.id, [userRows(600)]);

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 100,
      });

      expect(timeline.entries).toHaveLength(100);
      expect(timeline.startCursor?.seq).toBe(base + 501);
      expect(timeline.endCursor?.seq).toBe(base + 600);
      expect(timeline.hasOlder).toBe(true);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("after fetch does not re-fetch full plain chat history", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline After Bounded Fetch Test",
        modeId: "full-access",
      });
      const base = await seedTimeline(ctx, agent.id, [userRows(600)]);
      const { epoch } = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 1,
      });

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "after",
        cursor: { epoch, seq: base + 300 },
        limit: 100,
      });

      expect(timeline.entries).toHaveLength(100);
      expect(timeline.startCursor?.seq).toBe(base + 301);
      expect(timeline.endCursor?.seq).toBe(base + 400);
      expect(timeline.hasNewer).toBe(true);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("projected after limit returns 100 projected entries with their canonical coverage", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Projected Page Limit Test",
        modeId: "full-access",
      });
      const base = await seedTimeline(ctx, agent.id, [
        { count: 200, item: { type: "assistant_message", text: "x" } },
        { count: 150, item: { type: "user_message", text: "message {i}" } },
      ]);
      // The 200 chunks are one row each on Rust and fewer, coalesced rows on Node.
      const xEnd = (await lastSeq(ctx, agent.id)) - 150;
      const { epoch } = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 1,
      });

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "after",
        cursor: { epoch, seq: base },
        limit: 100,
        projection: "projected",
      });

      expect({
        entryCount: timeline.entries.length,
        firstEntry: timeline.entries[0],
        lastEntry: timeline.entries.at(-1),
        startCursor: timeline.startCursor,
        endCursor: timeline.endCursor,
        hasNewer: timeline.hasNewer,
      }).toEqual({
        entryCount: 100,
        firstEntry: {
          provider: "codex",
          item: { type: "assistant_message", text: "x".repeat(200) },
          timestamp: expect.any(String),
          seqStart: base + 1,
          seqEnd: xEnd,
          sourceSeqRanges: [{ startSeq: base + 1, endSeq: xEnd }],
          collapsed: ["assistant_merge"],
          turnId: expect.any(String),
        },
        lastEntry: {
          provider: "codex",
          item: { type: "user_message", text: "message 99" },
          timestamp: expect.any(String),
          seqStart: xEnd + 99,
          seqEnd: xEnd + 99,
          sourceSeqRanges: [{ startSeq: xEnd + 99, endSeq: xEnd + 99 }],
          collapsed: [],
          turnId: expect.any(String),
        },
        startCursor: { epoch, seq: base + 1 },
        endCursor: { epoch, seq: xEnd + 99 },
        hasNewer: true,
      });
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("projected empty after fetch preserves older history availability", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Empty After HasOlder Test",
        modeId: "full-access",
      });
      const base = await seedTimeline(ctx, agent.id, [userRows(160)]);

      const tail = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 100,
        projection: "projected",
      });
      expect(tail.hasOlder).toBe(true);
      expect(tail.startCursor?.seq).toBe(base + 61);
      expect(tail.endCursor?.seq).toBe(base + 160);

      const after = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "after",
        cursor: { epoch: tail.epoch, seq: tail.endCursor?.seq ?? base + 160 },
        limit: 100,
        projection: "projected",
      });

      expect(after.entries).toHaveLength(0);
      expect(after.hasOlder).toBe(true);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });

  test("before fetch does not re-fetch full plain chat history", async () => {
    const cwd = tmpCwd();
    try {
      const agent = await ctx.client.createAgent({
        provider: "codex",
        cwd,
        title: "Timeline Before Bounded Fetch Test",
        modeId: "full-access",
      });
      const base = await seedTimeline(ctx, agent.id, [userRows(600)]);
      const { epoch } = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "tail",
        limit: 1,
      });

      const timeline = await ctx.client.fetchAgentTimeline(agent.id, {
        direction: "before",
        cursor: { epoch, seq: base + 501 },
        limit: 100,
      });

      expect(timeline.entries).toHaveLength(100);
      expect(timeline.startCursor?.seq).toBe(base + 401);
      expect(timeline.endCursor?.seq).toBe(base + 500);
      expect(timeline.hasOlder).toBe(true);
    } finally {
      rmSync(cwd, { recursive: true, force: true });
    }
  });
});

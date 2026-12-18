import { afterEach, beforeEach, expect, test } from "vitest";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

import {
  createDaemonTestContext,
  type DaemonTestContext,
  DaemonClient,
} from "../test-utils/index.js";
import { createMessageCollector } from "../test-utils/message-collector.js";
import type { SessionOutboundMessage } from "../messages.js";

function tmpCwd(): string {
  return mkdtempSync(path.join(tmpdir(), "daemon-e2e-"));
}

async function waitFor(
  predicate: () => boolean,
  timeoutMs = 5_000,
  intervalMs = 10,
): Promise<void> {
  const startedAt = Date.now();
  while (!predicate()) {
    if (Date.now() - startedAt > timeoutMs) {
      throw new Error(`Timed out after ${timeoutMs}ms waiting for condition`);
    }
    await new Promise((resolve) => setTimeout(resolve, intervalMs));
  }
}

function isAssistantTimeline(
  message: SessionOutboundMessage,
  agentId: string,
  epoch?: string,
  text?: string,
): boolean {
  return (
    message.type === "agent_stream" &&
    message.payload.agentId === agentId &&
    message.payload.event.type === "timeline" &&
    message.payload.event.item.type === "assistant_message" &&
    typeof message.payload.epoch === "string" &&
    (epoch === undefined || message.payload.epoch === epoch) &&
    (text === undefined || message.payload.event.item.text === text)
  );
}

/**
 * Commits scripted rows through one fake-provider turn ("emit timeline items:", served by both
 * the TS fake and the Rust mock). The prompt is itself a user_message row, so a turn commits
 * `items.length + 1` rows.
 */
function emitPrompt(items: Array<{ count?: number; item: Record<string, unknown> }>): string {
  return `emit timeline items: ${JSON.stringify(items)}`;
}

async function commitTurn(
  client: DaemonClient,
  agentId: string,
  items: Array<{ count?: number; item: Record<string, unknown> }>,
): Promise<void> {
  await client.sendMessage(agentId, emitPrompt(items));
  expect((await client.waitForFinish(agentId, 20_000)).status).toBe("idle");
}

function connectClient(): DaemonClient {
  return new DaemonClient({ url: `ws://127.0.0.1:${ctx.daemon.port}/ws` });
}

let ctx: DaemonTestContext;

beforeEach(async () => {
  ctx = await createDaemonTestContext();
});

afterEach(async () => {
  await ctx.cleanup();
}, 60_000);

// Everything here goes over the wire, so the contract holds for either daemon: a client that
// reconnects is not replayed live stream frames from before it left, and catches up committed
// rows from its cursor alone.

test("reconnect catches up committed rows without replaying earlier live frames", async () => {
  const cwd = tmpCwd();
  const primaryCollector = createMessageCollector(ctx.client);

  try {
    const agent = await ctx.client.createAgent({
      provider: "codex",
      cwd,
      title: "Reconnect Contract Test",
      modeId: "full-access",
    });

    await commitTurn(ctx.client, agent.id, [
      { count: 119, item: { type: "user_message", text: "committed row {i}" } },
    ]);
    const baseline = await ctx.client.fetchAgentTimeline(agent.id, {
      direction: "tail",
      limit: 0,
      projection: "canonical",
    });
    const epoch = baseline.epoch;
    expect(epoch).not.toBe("");
    expect(baseline.endCursor).toEqual({ epoch, seq: 120 });

    primaryCollector.clear();
    await commitTurn(ctx.client, agent.id, [
      { item: { type: "assistant_message", text: "live before disconnect" } },
    ]);
    await waitFor(() =>
      primaryCollector.messages.some((message) =>
        isAssistantTimeline(message, agent.id, epoch, "live before disconnect"),
      ),
    );
    const cursorSeq = 122;

    await ctx.client.close();

    // Another client commits a turn while the first one is away.
    const writer = connectClient();
    await writer.connect();
    try {
      await commitTurn(writer, agent.id, [
        {
          item: {
            type: "assistant_message",
            text: "finalized while disconnected",
          },
        },
      ]);
    } finally {
      await writer.close();
    }

    const reconnectClient = connectClient();
    await reconnectClient.connect();
    const reconnectCollector = createMessageCollector(reconnectClient);

    try {
      await reconnectClient.fetchAgents({
        subscribe: { subscriptionId: "timeline-reconnect-a" },
      });

      expect(
        reconnectCollector.messages.some((message) =>
          isAssistantTimeline(message, agent.id, epoch),
        ),
      ).toBe(false);

      const catchUp = await reconnectClient.fetchAgentTimeline(agent.id, {
        direction: "after",
        cursor: { epoch, seq: cursorSeq },
        limit: 0,
        projection: "canonical",
      });

      expect(catchUp.epoch).toBe(epoch);
      expect(catchUp.reset).toBe(false);
      expect(catchUp.staleCursor).toBe(false);
      expect(catchUp.gap).toBe(false);
      expect(catchUp.entries.map((entry) => entry.item.type)).toEqual([
        "user_message",
        "assistant_message",
      ]);
      expect(catchUp.startCursor).toEqual({ epoch, seq: cursorSeq + 1 });
      expect(catchUp.endCursor).toEqual({ epoch, seq: cursorSeq + 2 });
      expect(catchUp.entries[1]?.seqStart).toBe(cursorSeq + 2);
      expect(catchUp.entries[1]?.seqEnd).toBe(cursorSeq + 2);
      expect(catchUp.entries[1]?.item).toEqual({
        type: "assistant_message",
        text: "finalized while disconnected",
      });
    } finally {
      reconnectCollector.unsubscribe();
      await reconnectClient.close();
    }
  } finally {
    primaryCollector.unsubscribe();
    rmSync(cwd, { recursive: true, force: true });
  }
}, 30_000);

test("reconnect with no new committed rows resumes from future live updates only", async () => {
  const cwd = tmpCwd();
  const primaryCollector = createMessageCollector(ctx.client);

  try {
    const agent = await ctx.client.createAgent({
      provider: "codex",
      cwd,
      title: "Reconnect No Seed Test",
      modeId: "full-access",
    });

    await commitTurn(ctx.client, agent.id, [
      { count: 119, item: { type: "user_message", text: "committed row {i}" } },
    ]);
    primaryCollector.clear();
    await commitTurn(ctx.client, agent.id, [
      { item: { type: "assistant_message", text: "live before disconnect" } },
    ]);
    const baseline = await ctx.client.fetchAgentTimeline(agent.id, {
      direction: "tail",
      limit: 0,
      projection: "canonical",
    });
    const epoch = baseline.epoch;
    expect(epoch).not.toBe("");
    expect(baseline.endCursor).toEqual({ epoch, seq: 122 });
    await waitFor(() =>
      primaryCollector.messages.some((message) =>
        isAssistantTimeline(message, agent.id, epoch, "live before disconnect"),
      ),
    );

    await ctx.client.close();

    const reconnectClient = connectClient();
    await reconnectClient.connect();
    const reconnectCollector = createMessageCollector(reconnectClient);

    try {
      await reconnectClient.fetchAgents({
        subscribe: { subscriptionId: "timeline-reconnect-b" },
      });

      expect(
        reconnectCollector.messages.some((message) =>
          isAssistantTimeline(message, agent.id, epoch),
        ),
      ).toBe(false);

      const catchUp = await reconnectClient.fetchAgentTimeline(agent.id, {
        direction: "after",
        cursor: { epoch, seq: 122 },
        limit: 0,
        projection: "canonical",
      });

      expect(catchUp.epoch).toBe(epoch);
      expect(catchUp.reset).toBe(false);
      expect(catchUp.staleCursor).toBe(false);
      expect(catchUp.gap).toBe(false);
      expect(catchUp.entries).toHaveLength(0);
      expect(catchUp.startCursor).toBeNull();
      expect(catchUp.endCursor).toBeNull();

      reconnectCollector.clear();
      await commitTurn(reconnectClient, agent.id, [
        {
          item: {
            type: "assistant_message",
            text: "fresh live after reconnect",
          },
        },
      ]);
      await waitFor(() =>
        reconnectCollector.messages.some((message) =>
          isAssistantTimeline(message, agent.id, epoch, "fresh live after reconnect"),
        ),
      );
    } finally {
      reconnectCollector.unsubscribe();
      await reconnectClient.close();
    }
  } finally {
    primaryCollector.unsubscribe();
    rmSync(cwd, { recursive: true, force: true });
  }
}, 30_000);

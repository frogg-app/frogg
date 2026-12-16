// Expo push delivery over the wire, against a local stand-in for Expo (FROGG_EXPO_PUSH_URL).
// The same contract holds whether Node sends the push or the Rust front does
// (`FROGG_RS_NATIVE_PUSH=1`, parity mode `rust:push`).
import { existsSync, readFileSync } from "node:fs";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import path from "node:path";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { PRESENCE_THRESHOLD_MS } from "../agent-attention-policy.js";
import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

interface ExpoRequest {
  headers: Record<string, string | string[] | undefined>;
  body: Array<Record<string, unknown>>;
}

/** Records the batch and answers like Expo: one ticket per message, one token rejected. */
function answerLikeExpo(req: IncomingMessage, res: ServerResponse, requests: ExpoRequest[]): void {
  let raw = "";
  req.on("data", (chunk) => (raw += chunk));
  req.on("end", () => {
    const body = JSON.parse(raw) as Array<Record<string, unknown>>;
    requests.push({ headers: req.headers, body });
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify({ data: body.map(ticketFor) }));
  });
}

function ticketFor(message: Record<string, unknown>): Record<string, unknown> {
  return message.to === "ExponentPushToken[gone]"
    ? {
        status: "error",
        message: "gone",
        details: { error: "DeviceNotRegistered" },
      }
    : { status: "ok", id: "ticket" };
}

function storedTokens(file: string): string[] {
  if (!existsSync(file)) return [];
  const stored = JSON.parse(readFileSync(file, "utf8")) as {
    subscriptions: Array<{ token: string }>;
  };
  return stored.subscriptions.map((entry) => entry.token);
}

describe("push delivery", () => {
  let expo: Server;
  const requests: ExpoRequest[] = [];
  let daemon: TestFroggDaemon;
  let previousUrl: string | undefined;

  beforeAll(async () => {
    expo = createServer((req, res) => answerLikeExpo(req, res, requests));
    await new Promise<void>((resolve) => expo.listen(0, "127.0.0.1", () => resolve()));
    previousUrl = process.env.FROGG_EXPO_PUSH_URL;
    process.env.FROGG_EXPO_PUSH_URL = `http://127.0.0.1:${
      (expo.address() as AddressInfo).port
    }/push`;
    daemon = await createTestFroggDaemon({
      agentClients: createTestAgentClients(),
    });
  }, 60_000);

  afterAll(async () => {
    await daemon?.close();
    if (previousUrl === undefined) delete process.env.FROGG_EXPO_PUSH_URL;
    else process.env.FROGG_EXPO_PUSH_URL = previousUrl;
    await new Promise<void>((resolve) => expo.close(() => resolve()));
  });

  async function waitFor<T>(read: () => T | undefined, timeoutMs = 30_000): Promise<T> {
    const deadline = Date.now() + timeoutMs;
    for (;;) {
      const value = read();
      if (value !== undefined) return value;
      if (Date.now() > deadline) throw new Error("timed out");
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  test("an unattended finished agent is pushed to every token; rejected tokens are dropped", async () => {
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${daemon.port}/ws`,
      messageQueueLimit: null,
    });
    await client.connect();
    try {
      client.registerPushToken("ExponentPushToken[ok]");
      client.registerPushToken("ExponentPushToken[gone]");
      const agent = await client.createAgent({
        provider: "claude",
        model: "claude-test-model",
        cwd: "/tmp",
        title: "Push delivery",
        labels: { surface: "push-test" },
      });
      // Not present: the last activity is past the presence threshold.
      client.sendHeartbeat({
        deviceType: "web",
        focusedAgentId: agent.id,
        lastActivityAt: new Date(Date.now() - PRESENCE_THRESHOLD_MS - 5_000).toISOString(),
        appVisible: true,
      });
      await new Promise((r) => setTimeout(r, 100));
      await client.sendMessage(agent.id, "Say 'hello' and nothing else");

      const first = await waitFor(() => requests[0]);
      expect(first.headers["content-type"]).toBe("application/json");
      expect(first.body.map((m) => m.to).sort()).toEqual([
        "ExponentPushToken[gone]",
        "ExponentPushToken[ok]",
      ]);
      for (const message of first.body) {
        expect(message.sound).toBe("default");
        expect(typeof message.title).toBe("string");
        expect(typeof message.body).toBe("string");
        expect(message.data).toMatchObject({ agentId: agent.id });
      }

      // The token Expo rejected leaves the store; the other stays.
      const tokensFile = path.join(daemon.froggHome, "push-tokens.json");
      const remaining = await waitFor(() => {
        const tokens = storedTokens(tokensFile);
        return tokens.includes("ExponentPushToken[gone]") ? undefined : tokens;
      });
      expect(remaining).toEqual(["ExponentPushToken[ok]"]);
    } finally {
      await client.close().catch(() => undefined);
    }
  }, 120_000);

  test("a present client gets the in-app notice instead of a push; unregistering drops the token", async () => {
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${daemon.port}/ws`,
      messageQueueLimit: null,
    });
    await client.connect();
    try {
      client.registerPushToken("ExponentPushToken[present]");
      const tokensFile = path.join(daemon.froggHome, "push-tokens.json");
      await waitFor(() =>
        storedTokens(tokensFile).includes("ExponentPushToken[present]") ? true : undefined,
      );
      await client.fetchAgents({
        subscribe: { subscriptionId: "push-presence" },
      });
      const agent = await client.createAgent({
        provider: "claude",
        model: "claude-test-model",
        cwd: "/tmp",
        title: "Push presence",
        labels: { surface: "push-test" },
      });
      // Present, but looking at another agent.
      client.sendHeartbeat({
        deviceType: "web",
        focusedAgentId: "someone-else",
        lastActivityAt: new Date().toISOString(),
        appVisible: true,
      });
      await new Promise((r) => setTimeout(r, 100));
      const notices: Array<{ agentId: string; shouldNotify: boolean }> = [];
      const off = client.onAgentAttentionRequired((n) => notices.push(n));
      const sent = requests.length;
      await client.sendMessage(agent.id, "Say 'hello' and nothing else");
      const isThisAgent = (n: { agentId: string }): boolean => n.agentId === agent.id;
      const notice = await waitFor(() => notices.find(isThisAgent));
      off();
      expect(notice.shouldNotify).toBe(true);
      await new Promise((r) => setTimeout(r, 300));
      const pushedTo = requests
        .slice(sent)
        .flatMap((r) => r.body)
        .map((m) => m.to);
      expect(pushedTo).not.toContain("ExponentPushToken[present]");

      await client.unregisterPushToken("ExponentPushToken[present]");
      expect(storedTokens(tokensFile)).not.toContain("ExponentPushToken[present]");
    } finally {
      await client.close().catch(() => undefined);
    }
  }, 120_000);
});

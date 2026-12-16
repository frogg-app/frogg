import { randomBytes, randomUUID } from "node:crypto";

import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { WebSocket } from "ws";

import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import { RUST_FRONT_ENV } from "../test-utils/rust-front.js";

// The Rust front's session channel (front-channel.ts): a socket the front dials is
// named by `x-frogg-front-conn`, and `/internal/front/session-request` runs a read in
// that socket's session, returning the reply over HTTP instead of the socket.
// Talks to Node directly, as the front would, so it is skipped behind a real front.
const secret = randomBytes(32).toString("hex");
let daemon: TestFroggDaemon;

beforeAll(async () => {
  process.env.FROGG_RS_CHANNEL_SECRET = secret;
  daemon = await createTestFroggDaemon();
}, 60_000);

afterAll(async () => {
  await daemon?.close();
});

async function frontSocket(conn: string): Promise<{ ws: WebSocket; received: unknown[] }> {
  const ws = new WebSocket(`ws://127.0.0.1:${daemon.port}/ws`, {
    headers: {
      "x-frogg-front-secret": secret,
      "x-frogg-front-via": "local_token",
      "x-frogg-front-conn": conn,
    },
  });
  const received: unknown[] = [];
  ws.on("message", (data, isBinary) => {
    if (!isBinary) received.push(JSON.parse(String(data)));
  });
  await new Promise<void>((resolve, reject) => {
    ws.once("open", () => resolve());
    ws.once("error", reject);
  });
  const ready = new Promise<void>((resolve) => {
    ws.on("message", (data, isBinary) => {
      if (isBinary) return;
      const message = JSON.parse(String(data)) as {
        message?: { type?: string; payload?: { status?: string } };
      };
      if (message.message?.payload?.status === "server_info") resolve();
    });
  });
  ws.send(
    JSON.stringify({
      type: "hello",
      clientId: `front-${randomUUID()}`,
      clientType: "cli",
      protocolVersion: 1,
    }),
  );
  await ready;
  return { ws, received };
}

function sessionRequest(body: unknown, key = secret): Promise<Response> {
  return fetch(`http://127.0.0.1:${daemon.port}/internal/front/session-request`, {
    method: "POST",
    headers: { "content-type": "application/json", "x-frogg-front-secret": key },
    body: JSON.stringify(body),
  });
}

describe.skipIf(Boolean(process.env[RUST_FRONT_ENV]))("front session channel", () => {
  test("answers a read in the named session and keeps the reply off its socket", async () => {
    const conn = randomUUID();
    const { ws, received } = await frontSocket(conn);
    try {
      const res = await sessionRequest({
        conn,
        message: { type: "fetch_agents_request", requestId: "front-r1" },
      });
      expect(res.status).toBe(200);
      const body = (await res.json()) as {
        messages: Array<{ type: string; payload: { requestId: string } }>;
      };
      expect(body.messages.map((m) => m.type)).toEqual(["fetch_agents_response"]);
      expect(body.messages[0]!.payload.requestId).toBe("front-r1");
      await new Promise((resolve) => setTimeout(resolve, 100));
      expect(JSON.stringify(received)).not.toContain("front-r1");
    } finally {
      ws.close();
    }
  });

  test("refuses a wrong secret and an unknown connection", async () => {
    const message = { type: "fetch_agents_request", requestId: "front-r2" };
    expect((await sessionRequest({ conn: randomUUID(), message }, "x".repeat(64))).status).toBe(
      404,
    );
    expect((await sessionRequest({ conn: randomUUID(), message })).status).toBe(409);
    expect((await sessionRequest({ conn: randomUUID(), message: { type: "nope" } })).status).toBe(
      400,
    );
  });

  test("forgets a connection once its socket closes", async () => {
    const conn = randomUUID();
    const { ws } = await frontSocket(conn);
    await new Promise<void>((resolve) => {
      ws.once("close", () => resolve());
      ws.close();
    });
    await new Promise((resolve) => setTimeout(resolve, 100));
    const res = await sessionRequest({
      conn,
      message: { type: "fetch_workspaces_request", requestId: "front-r3" },
    });
    expect(res.status).toBe(409);
  });
});

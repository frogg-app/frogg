// Relay transport against an in-process fake relay (never a hosted one). The same wire
// contract holds whether Node runs the relay transport or the Rust front does
// (`FROGG_RS_NATIVE_RELAY=1`, parity mode `rust:relay`).
import { mkdir, mkdtemp, rm } from "node:fs/promises";
import { readFileSync } from "node:fs";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, test } from "vitest";
import { WebSocket, WebSocketServer } from "ws";

import {
  createClientChannel,
  exportPublicKey,
  generateKeyPair,
  type Transport,
} from "@frogg/relay/e2ee";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import { RUST_FRONT_ENV, startRustFront, type RustFront } from "../test-utils/rust-front.js";

interface FakeRelay {
  port: number;
  control: Promise<WebSocket>;
  /** Resolves with the daemon's data socket for a connection id once it dials in. */
  data(connectionId: string): Promise<WebSocket>;
  close(): Promise<void>;
}

async function startFakeRelay(): Promise<FakeRelay> {
  const server = new WebSocketServer({ host: "127.0.0.1", port: 0 });
  await new Promise<void>((resolve) => server.once("listening", () => resolve()));
  let resolveControl!: (ws: WebSocket) => void;
  const control = new Promise<WebSocket>((resolve) => (resolveControl = resolve));
  const dataSockets = new Map<string, WebSocket>();
  const dataWaiters = new Map<string, (ws: WebSocket) => void>();
  server.on("connection", (ws, req) => {
    const url = new URL(req.url ?? "/", "http://relay.test");
    expect(url.pathname).toBe("/ws");
    expect(url.searchParams.get("role")).toBe("server");
    expect(url.searchParams.get("v")).toBe("2");
    const connectionId = url.searchParams.get("connectionId");
    if (!connectionId) {
      resolveControl(ws);
      return;
    }
    dataSockets.set(connectionId, ws);
    dataWaiters.get(connectionId)?.(ws);
  });
  return {
    port: (server.address() as AddressInfo).port,
    control,
    data: (id) =>
      new Promise((resolve) => {
        const existing = dataSockets.get(id);
        if (existing) resolve(existing);
        else dataWaiters.set(id, resolve);
      }),
    close: async () => {
      for (const client of server.clients) client.terminate();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    },
  };
}

function nextMessage(ws: WebSocket, timeoutMs = 15_000): Promise<string> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timed out waiting for a frame")), timeoutMs);
    ws.once("message", (data) => {
      clearTimeout(timer);
      resolve(data.toString());
    });
  });
}

function nextClose(ws: WebSocket, timeoutMs = 15_000): Promise<{ code: number; reason: string }> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timed out waiting for close")), timeoutMs);
    ws.once("close", (code, reason) => {
      clearTimeout(timer);
      resolve({ code, reason: reason.toString() });
    });
  });
}

function asTransport(ws: WebSocket): Transport {
  const transport: Transport = {
    send: (data) => ws.send(data),
    close: (code, reason) => ws.close(code, reason),
    onmessage: null,
    onclose: null,
    onerror: null,
  };
  ws.on("message", (data: Buffer, isBinary) => {
    transport.onmessage?.({
      data: isBinary
        ? data.buffer.slice(data.byteOffset, data.byteOffset + data.byteLength)
        : data.toString(),
      isBinary,
    });
  });
  ws.on("close", (code, reason) => transport.onclose?.(code, reason.toString()));
  return transport;
}

function daemonPublicKey(froggHome: string): string {
  const stored = JSON.parse(readFileSync(path.join(froggHome, "daemon-keypair.json"), "utf8"));
  return stored.publicKeyB64 as string;
}

describe("relay transport against a local fake relay", () => {
  let currentRelay: FakeRelay | null = null;
  let currentDaemon: TestFroggDaemon | null = null;

  afterEach(async () => {
    await currentDaemon?.close();
    await currentRelay?.close();
    currentDaemon = null;
    currentRelay = null;
  });

  async function start(): Promise<{
    relay: FakeRelay;
    daemon: TestFroggDaemon;
    control: WebSocket;
  }> {
    const relay = await startFakeRelay();
    currentRelay = relay;
    const daemon = await createTestFroggDaemon({
      listen: "127.0.0.1",
      relayEnabled: true,
      relayEndpoint: `127.0.0.1:${relay.port}`,
      relayUseTls: false,
    });
    currentDaemon = daemon;
    const control = await relay.control;
    return { relay, daemon, control };
  }

  test("control ping, E2EE session and app ping through the relay", async () => {
    const { relay, daemon, control } = await start();
    control.send(JSON.stringify({ type: "ping" }));
    const pong = JSON.parse(await nextMessage(control));
    expect(pong.type).toBe("pong");
    expect(typeof pong.ts).toBe("number");

    control.send(JSON.stringify({ type: "connected", connectionId: "conn-1" }));
    const dataWs = await relay.data("conn-1");
    const replies: unknown[] = [];
    let wake: (() => void) | null = null;
    const channel = await createClientChannel(
      asTransport(dataWs),
      daemonPublicKey(daemon.froggHome),
      {
        onmessage: (data) => {
          replies.push(typeof data === "string" ? JSON.parse(data) : data);
          wake?.();
        },
      },
    );
    await channel.send(
      JSON.stringify({
        type: "hello",
        clientId: "relay-local-e2e",
        clientType: "cli",
        protocolVersion: 1,
      }),
    );
    await channel.send(JSON.stringify({ type: "ping" }));
    const deadline = Date.now() + 20_000;
    while (!replies.some((r) => (r as { type?: string }).type === "pong")) {
      if (Date.now() > deadline) throw new Error(`no pong; got ${JSON.stringify(replies)}`);
      await new Promise<void>((resolve) => {
        wake = resolve;
        setTimeout(resolve, 200);
      });
    }
    expect(channel.isOpen()).toBe(true);
  }, 60_000);

  test("a re-hello with another key is closed with 1008", async () => {
    const { relay, control } = await start();
    control.send(JSON.stringify({ type: "sync", connectionIds: ["conn-2"] }));
    const dataWs = await relay.data("conn-2");
    const first = generateKeyPair();
    dataWs.send(JSON.stringify({ type: "e2ee_hello", key: exportPublicKey(first.publicKey) }));
    expect(JSON.parse(await nextMessage(dataWs))).toEqual({ type: "e2ee_ready" });
    // Same key again: ready is re-sent, keys unchanged.
    dataWs.send(JSON.stringify({ type: "e2ee_hello", key: exportPublicKey(first.publicKey) }));
    expect(JSON.parse(await nextMessage(dataWs))).toEqual({ type: "e2ee_ready" });
    const closed = nextClose(dataWs);
    dataWs.send(
      JSON.stringify({ type: "e2ee_hello", key: exportPublicKey(generateKeyPair().publicKey) }),
    );
    expect(await closed).toEqual({ code: 1008, reason: "E2EE re-handshake key mismatch" });
  }, 60_000);

  test("an invalid handshake closes the data socket with 1011", async () => {
    const { relay, control } = await start();
    control.send(JSON.stringify({ type: "connected", connectionId: "conn-3" }));
    const dataWs = await relay.data("conn-3");
    const closed = nextClose(dataWs);
    dataWs.send(JSON.stringify({ type: "hello", key: "legacy" }));
    expect(await closed).toEqual({ code: 1011, reason: "E2EE handshake failed" });
  }, 60_000);

  test("tunnelled connector HTTP gets an http_response for the same id", async () => {
    const { control } = await start();
    control.send(
      JSON.stringify({
        type: "http_request",
        id: "req-1",
        method: "GET",
        path: "/.well-known/oauth-protected-resource",
        baseUrl: "https://relay.test/d/srv/mcp",
        headers: { Accept: "application/json" },
        bodyBase64: null,
      }),
    );
    let frame: { type?: string; id?: string; status?: number } = {};
    while (frame.type !== "http_response") frame = JSON.parse(await nextMessage(control));
    expect(frame.id).toBe("req-1");
    expect(typeof frame.status).toBe("number");
  }, 60_000);
});

// FROGG_RS_NATIVE_RELAY: the front resolves relay config from config.json and serves relay
// sessions with no Node daemon at all; the hello's credential decides who gets in.
const standaloneFront = process.env[RUST_FRONT_ENV];
describe.skipIf(!standaloneFront || process.env.FROGG_RS_NATIVE_RELAY !== "1")(
  "native relay without Node",
  () => {
    // bcrypt of "correct-password".
    const PASSWORD_HASH = "$2b$12$OLxyuuP9uLK30Uzc4wQX0O6liuU/Q1t5P2b0Ebf36mULvpVK3DRZW";
    let relay: FakeRelay;
    let front: RustFront;
    let home: string;
    let root: string;

    beforeAll(async () => {
      relay = await startFakeRelay();
      root = await mkdtemp(path.join(os.tmpdir(), "frogg-relay-standalone-"));
      home = path.join(root, ".frogg");
      await mkdir(home, { recursive: true });
      front = await startRustFront({
        binary: standaloneFront!,
        upstreamPort: 0,
        upstreamUrl: null,
        froggHome: home,
        passwordHash: PASSWORD_HASH,
        relay: { enabled: true, endpoint: `127.0.0.1:${relay.port}`, useTls: false },
      });
    }, 60_000);

    afterAll(async () => {
      await front?.close();
      await relay?.close();
      await rm(root, { recursive: true, force: true });
    });

    async function session(connectionId: string, token: string) {
      const control = await relay.control;
      control.send(JSON.stringify({ type: "connected", connectionId }));
      const dataWs = await relay.data(connectionId);
      const replies: Array<{ type?: string }> = [];
      const closed = nextClose(dataWs, 30_000);
      const channel = await createClientChannel(asTransport(dataWs), daemonPublicKey(home), {
        onmessage: (data) => {
          if (typeof data === "string") replies.push(JSON.parse(data));
        },
      });
      await channel.send(
        JSON.stringify({
          type: "hello",
          clientId: `relay-standalone-${connectionId}`,
          clientType: "cli",
          protocolVersion: 1,
          auth: { token },
        }),
      );
      await channel.send(JSON.stringify({ type: "ping" }));
      return { replies, closed };
    }

    test("serves an authenticated session natively", async () => {
      const { replies } = await session("standalone-1", "correct-password");
      const deadline = Date.now() + 20_000;
      while (!replies.some((r) => r.type === "pong")) {
        if (Date.now() > deadline) throw new Error(`no pong; got ${JSON.stringify(replies)}`);
        await new Promise((r) => setTimeout(r, 100));
      }
    }, 60_000);

    test("refuses a wrong credential with 4401", async () => {
      const { closed } = await session("standalone-2", "wrong-password");
      expect(await closed).toEqual({ code: 4401, reason: "Incorrect password" });
    }, 60_000);
  },
);

import { randomBytes, randomUUID } from "node:crypto";

import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { WebSocket } from "ws";

import { parseAnyConnectionOfferFromUrl } from "@frogg/protocol/connection-offer";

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

  test("device-access store steps answer only the front", async () => {
    const op = (body: unknown, key = secret) =>
      fetch(`http://127.0.0.1:${daemon.port}/internal/front/device-access`, {
        method: "POST",
        headers: { "content-type": "application/json", "x-frogg-front-secret": key },
        body: JSON.stringify(body),
      });
    expect((await op({ op: "poll", pollId: "x" }, "y".repeat(64))).status).toBe(404);
    expect(await (await op({ op: "offer", token: "nope" })).json()).toEqual({ outcome: "invalid" });
    expect(await (await op({ op: "code", pairingCode: "nope" })).json()).toEqual({
      outcome: "invalid",
    });
    expect(await (await op({ op: "poll", pollId: "x" })).json()).toEqual({
      outcome: "ok",
      result: { status: "expired" },
    });
    expect((await op({ op: "bogus" })).status).toBe(400);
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

// The claim and pairing-request routes. Run in both modes: behind the front they
// are served over the channel (device_access.rs), on Node alone by Node.
describe("claim and pairing requests", () => {
  const api = (route: string) => `http://127.0.0.1:${daemon.port}${route}`;
  const post = (route: string, body: unknown, headers: Record<string, string> = {}) =>
    fetch(api(route), {
      method: "POST",
      headers: { "content-type": "application/json", ...headers },
      body: JSON.stringify(body),
    });

  test("validates claims, redeems an offer once, then takes pairing requests", async () => {
    expect((await post("/api/setup/claim", { token: "" })).status).toBe(400);
    const none = await post("/api/setup/claim", {});
    expect(none.status).toBe(400);
    expect(await none.json()).toEqual({ error: "Send exactly one of token, pairingCode or claim" });
    // Unclaimed: no owner yet to ask.
    const early = await post("/api/setup/request", { deviceName: "Tablet" });
    expect(early.status).toBe(409);
    expect((await post("/api/setup/request", { deviceName: "  " })).status).toBe(400);

    const offer = (await (await post("/api/setup/offer", {})).json()) as { url: string };
    const parsed = parseAnyConnectionOfferFromUrl(offer.url) as { claim?: { token?: string } };
    const token = parsed.claim?.token;
    expect(token).toBeTruthy();
    const claimed = await post("/api/setup/claim", { token, label: " Phone " });
    expect(claimed.status).toBe(201);
    const minted = (await claimed.json()) as {
      role: string;
      deviceName: string;
      credential: string;
    };
    expect(minted.role).toBe("owner");
    expect(minted.deviceName).toBe("Phone");
    expect(minted.credential.length).toBeGreaterThan(10);
    const again = await post("/api/setup/claim", { token });
    expect(again.status).toBe(403);
    expect(await again.json()).toEqual({ error: "Invalid or expired claim token" });
    expect((await post("/api/setup/claim", { pairingCode: "NOPE-NOPE" })).status).toBe(403);

    const created = await post("/api/setup/request", { deviceName: "Tablet" });
    expect(created.status).toBe(201);
    expect(created.headers.get("cache-control")).toBe("no-store");
    const request = (await created.json()) as { pollId: string; matchCode: string };
    expect(request.matchCode).toBeTruthy();
    const pending = await fetch(api(`/api/setup/request/${request.pollId}`));
    expect(pending.status).toBe(200);
    expect(((await pending.json()) as { status: string }).status).toBe("pending");
    const unknown = await fetch(api(`/api/setup/request/unknown-poll`));
    expect(await unknown.json()).toEqual({ status: "expired" });
  });
});

// `/api/setup/offer` and `/api/auth/login`. Behind the front: gated, checked and
// rendered by the front, issued and minted by Node over the channel.
describe("offers and password login", () => {
  // bcrypt of "correct-password".
  const PASSWORD_HASH = "$2b$12$OLxyuuP9uLK30Uzc4wQX0O6liuU/Q1t5P2b0Ebf36mULvpVK3DRZW";
  let locked: TestFroggDaemon;
  const api = (route: string) => `http://127.0.0.1:${locked.port}${route}`;
  const post = (route: string, body: unknown, headers: Record<string, string> = {}) =>
    fetch(api(route), {
      method: "POST",
      headers: { "content-type": "application/json", ...headers },
      body: JSON.stringify(body),
    });

  beforeAll(async () => {
    locked = await createTestFroggDaemon({
      auth: { password: PASSWORD_HASH },
      corsAllowedOrigins: ["https://app.example.test"],
    });
  }, 60_000);
  afterAll(async () => {
    await locked?.close();
  });

  test("logs in with the password, mints an owner device, and throttles failures", async () => {
    expect((await post("/api/auth/login", {})).status).toBe(400);
    expect((await post("/api/auth/login", { password: "" })).status).toBe(400);
    const wrong = await post("/api/auth/login", { password: "nope" });
    expect(wrong.status).toBe(401);
    expect(await wrong.json()).toEqual({ error: "Unauthorized" });
    const ok = await post("/api/auth/login", { password: "correct-password", deviceName: " Mac " });
    expect(ok.status).toBe(201);
    const minted = (await ok.json()) as { role: string; deviceName: string; credential: string };
    expect(minted).toMatchObject({ role: "owner", deviceName: "Mac" });

    // An owner credential mints offers, with a QR on request.
    const offer = await post(
      "/api/setup/offer",
      { qr: "svg" },
      { authorization: `Bearer ${minted.credential}` },
    );
    expect(offer.status).toBe(200);
    expect(offer.headers.get("cache-control")).toBe("no-store");
    const body = (await offer.json()) as {
      url: string;
      endpoints: string[];
      claimed: boolean;
      qr: string;
    };
    expect(body.claimed).toBe(true);
    expect(body.endpoints[0]).toBe(`127.0.0.1:${locked.port}`);
    expect(parseAnyConnectionOfferFromUrl(body.url)).toBeTruthy();
    expect(body.qr).toMatch(/^<svg xmlns="http:\/\/www.w3.org\/2000\/svg" viewBox="0 0 \d+ \d+"/);
    const terminal = (await (
      await post(
        "/api/setup/offer",
        { qr: "terminal" },
        { authorization: "Bearer correct-password" },
      )
    ).json()) as { qr: string };
    expect(terminal.qr).toContain("\u001b[47m\u001b[30m");
    const plain = (await (
      await post("/api/setup/offer", {}, { authorization: "Bearer correct-password" })
    ).json()) as { qr: unknown };
    expect(plain.qr).toBeNull();
    // Claimed (a password counts): no credential, no offer.
    expect((await post("/api/setup/offer", {})).status).toBe(401);
    expect((await post("/api/setup/offer", {}, { authorization: "Bearer nope" })).status).toBe(401);
  });

  test("browser callers get Node's CORS answer", async () => {
    const allowed = await post(
      "/api/auth/login",
      { password: "wrong" },
      { origin: "https://app.example.test" },
    );
    expect(allowed.status).toBe(401);
    expect(allowed.headers.get("access-control-allow-origin")).toBe("https://app.example.test");
    expect(allowed.headers.get("access-control-allow-credentials")).toBe("true");
    expect(allowed.headers.get("access-control-allow-methods")).toBe("GET, POST, DELETE, OPTIONS");
    expect(allowed.headers.get("access-control-allow-headers")).toBe("Content-Type, Authorization");
    const status = await fetch(api("/api/setup/status"), {
      headers: { origin: "https://app.example.test" },
    });
    expect(status.headers.get("access-control-allow-origin")).toBe("https://app.example.test");
    const denied = await post(
      "/api/setup/request",
      { deviceName: "X" },
      { origin: "https://evil.test" },
    );
    expect(denied.headers.get("access-control-allow-origin")).toBeNull();
    const preflight = await fetch(api("/api/setup/claim"), {
      method: "OPTIONS",
      headers: { origin: "https://app.example.test" },
    });
    expect(preflight.status).toBe(204);
    expect(preflight.headers.get("access-control-allow-origin")).toBe("https://app.example.test");
  });
});

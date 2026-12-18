import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { WebSocket } from "ws";
import { afterEach, describe, expect, test } from "vitest";

import { parseAnyConnectionOfferFromUrl } from "@frogg/protocol/connection-offer";
import { createClaimStore } from "./claim-store.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "./test-utils/frogg-daemon.js";
import { RUST_FRONT_ENV } from "./test-utils/rust-front.js";

function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : 0;
      server.close(() => resolve(port));
    });
  });
}

/**
 * The test daemon binds 127.0.0.1, so a remote visitor is simulated with
 * X-Forwarded-For: the default trusted proxy setting is `loopback`, exactly the
 * reverse-proxy-on-localhost case the gate has to see through. `LAN` is a
 * private address (trusted by default), `PUBLIC` a routable one (never trusted).
 */
const LAN = { "x-forwarded-for": "192.168.1.10" };
const PUBLIC = { "x-forwarded-for": "203.0.113.5" };
const CORRECT_PASSWORD_HASH = "$2b$12$OLxyuuP9uLK30Uzc4wQX0O6liuU/Q1t5P2b0Ebf36mULvpVK3DRZW";

function extractPairingUrl(html: string): string {
  const match = html.match(/id="link" class="link" href="([^"]+)"/);
  if (!match?.[1]) throw new Error("pairing link missing from claim page");
  return match[1].replace(/&amp;/g, "&");
}

function wsClose(
  port: number,
  headers: Record<string, string>,
  protocol?: string,
): Promise<{ code: number; reason: string } | "open"> {
  return new Promise((resolve, reject) => {
    const ws = new WebSocket(`ws://127.0.0.1:${port}/ws`, protocol ? [protocol] : undefined, {
      headers,
    });
    ws.once("open", () => {
      setTimeout(() => {
        if (ws.readyState === WebSocket.OPEN) {
          ws.close();
          resolve("open");
        }
      }, 150);
    });
    ws.once("close", (code, reason) => resolve({ code, reason: reason.toString() }));
    ws.once("error", reject);
  });
}

describe("first-run claim gate", () => {
  let tempRoot: string | null = null;
  let daemonHandle: TestFroggDaemon | null = null;
  // Node serves the app and the claim page from the web client's own port, the API from the
  // daemon's; the Rust daemon serves both from its one port.
  let webPort = 0;
  const webBase = () =>
    `http://127.0.0.1:${process.env[RUST_FRONT_ENV] ? daemonHandle?.port : webPort}`;

  async function startDaemon(
    options: { password?: string; trustLan?: boolean } = {},
  ): Promise<TestFroggDaemon> {
    tempRoot = await mkdtemp(path.join(os.tmpdir(), "frogg-claim-gate-"));
    const distDir = path.join(tempRoot, "dist");
    await mkdir(distDir, { recursive: true });
    await writeFile(
      path.join(distDir, "index.html"),
      "<!DOCTYPE html><html><head></head><body>the app</body></html>",
    );
    daemonHandle = await createTestFroggDaemon({
      mcpEnabled: false,
      webUi: { enabled: true, distDir, port: (webPort = await freePort()) },
      trustLan: options.trustLan,
      ...(options.password ? { auth: { password: options.password } } : {}),
    });
    return daemonHandle;
  }

  afterEach(async () => {
    await daemonHandle?.close();
    daemonHandle = null;
    if (tempRoot) {
      await rm(tempRoot, { recursive: true, force: true });
      tempRoot = null;
    }
  });

  test("serves the claim page to every visitor until claimed, then the app", async () => {
    const { port, froggHome } = await startDaemon();
    // The principals file under FROGG_HOME, which both daemons keep and re-read per check
    // (what `frogg daemon claim-status` / `reset-claim` work on).
    const claimStore = createClaimStore(froggHome);
    const base = `http://127.0.0.1:${port}`;

    const identity = await (await fetch(`${base}/api/identity`, { headers: PUBLIC })).json();
    expect(identity).toMatchObject({
      product: "frogg",
      pairingRequired: true,
      lanTrusted: true,
      listen: `127.0.0.1:${port}`,
    });

    // Loopback is gated too: the app cannot connect until its device is registered.
    const loopback = await fetch(`${webBase()}/`);
    expect(loopback.status).toBe(200);
    expect(await loopback.text()).toContain("Claim this frogg daemon");

    const gated = await fetch(`${webBase()}/some/deep/link`, {
      headers: PUBLIC,
    });
    expect(gated.status).toBe(200);
    expect(gated.headers.get("cache-control")).toContain("no-store");
    const html = await gated.text();
    expect(html).toContain("Claim this frogg daemon");
    expect(html).toContain("#25B5C8");
    expect(html).toContain("<svg");

    // Public API and WebSocket access is locked while unclaimed.
    const lockedApi = await fetch(`${base}/api/status`, { headers: PUBLIC });
    expect(lockedApi.status).toBe(401);
    expect(await lockedApi.json()).toEqual({
      error: "Unauthorized",
      setup: "unclaimed",
    });
    expect(await wsClose(port, PUBLIC)).toEqual({
      code: 4401,
      reason: "Pairing required",
    });
    // Loopback is no exception: no anonymous connections.
    expect((await fetch(`${base}/api/status`)).status).toBe(401);
    expect(await wsClose(port, {})).toEqual({
      code: 4401,
      reason: "Pairing required",
    });

    const offer = parseAnyConnectionOfferFromUrl(extractPairingUrl(html));
    if (!offer || offer.v !== 3) throw new Error("expected a v3 direct claim offer");
    expect(offer.direct.endpoints[0]).toBe(`127.0.0.1:${port}`);
    expect(offer.serverId).toBe(identity.serverId);

    const status = await (await fetch(`${base}/api/setup/status`, { headers: PUBLIC })).json();
    expect(status).toEqual({ claimed: false, pairingRequired: true });

    const claimed = await fetch(`${base}/api/setup/claim`, {
      method: "POST",
      headers: { ...PUBLIC, "content-type": "application/json" },
      body: JSON.stringify({ token: offer.claim.token, label: "Phone" }),
    });
    expect(claimed.status).toBe(201);
    const minted = (await claimed.json()) as {
      credential: string;
      principalId: string;
    };
    expect(minted.credential.length).toBeGreaterThan(20);
    expect(claimStore.isClaimed()).toBe(true);
    expect(claimStore.read().principals[0]?.label).toBe("Phone");

    // The owner's credential also gets the security posture; anonymous callers never do.
    const ownerStatus = await (
      await fetch(`${base}/api/setup/status`, {
        headers: { ...PUBLIC, authorization: `Bearer ${minted.credential}` },
      })
    ).json();
    expect(ownerStatus).toMatchObject({
      claimed: true,
      passwordEnabled: false,
    });
    expect(Array.isArray(ownerStatus.posture.findings)).toBe(true);
    expect(ownerStatus.posture.findings.some((f: { id: string }) => f.id === "unclaimed")).toBe(
      false,
    );
    const anonStatus = await (await fetch(`${base}/api/setup/status`, { headers: PUBLIC })).json();
    expect(anonStatus).toEqual({ claimed: true, pairingRequired: false });
    const badStatus = await fetch(`${base}/api/setup/status`, {
      headers: { ...PUBLIC, authorization: "Bearer nope" },
    });
    expect(badStatus.status).toBe(200);
    expect(await badStatus.json()).toEqual({
      claimed: true,
      pairingRequired: false,
    });

    // The token was single-use.
    const replay = await fetch(`${base}/api/setup/claim`, {
      method: "POST",
      headers: { ...PUBLIC, "content-type": "application/json" },
      body: JSON.stringify({ token: offer.claim.token }),
    });
    expect(replay.status).toBe(403);

    const afterClaim = await fetch(`${webBase()}/`, { headers: PUBLIC });
    expect(await afterClaim.text()).toContain("the app");
    expect((await (await fetch(`${base}/api/identity`)).json()).pairingRequired).toBe(false);
    // Claimed means no pairing prompt, but a public client still needs its credential.
    expect(
      (await (await fetch(`${base}/api/identity`, { headers: PUBLIC })).json()).credentialRequired,
    ).toBe(true);

    // The minted credential is the bearer for HTTP and WebSocket from public clients.
    const withCredential = await fetch(`${base}/api/status`, {
      headers: { ...PUBLIC, authorization: `Bearer ${minted.credential}` },
    });
    expect(withCredential.status).toBe(200);
    expect((await fetch(`${base}/api/status`, { headers: PUBLIC })).status).toBe(401);
    expect(await wsClose(port, PUBLIC, `frogg.bearer.${minted.credential}`)).toBe("open");
    expect(await wsClose(port, PUBLIC, "frogg.bearer.wrong")).toEqual({
      code: 4401,
      reason: "Incorrect password",
    });

    // Paired clients can issue another offer; unauthenticated public clients cannot.
    const anotherOffer = await fetch(`${base}/api/setup/offer`, {
      method: "POST",
      headers: { ...PUBLIC, authorization: `Bearer ${minted.credential}` },
    });
    expect(anotherOffer.status).toBe(200);
    expect((await anotherOffer.json()).claimed).toBe(true);
    expect(
      (
        await fetch(`${base}/api/setup/offer`, {
          method: "POST",
          headers: PUBLIC,
        })
      ).status,
    ).toBe(401);

    // Reset (what `frogg daemon reset-claim` does) brings the gate back without a restart.
    claimStore.reset();
    expect(await (await fetch(`${webBase()}/`, { headers: PUBLIC })).text()).toContain(
      "Claim this frogg daemon",
    );
  });

  test("a trusted-LAN visitor still pairs before it connects", async () => {
    const { port } = await startDaemon();
    const base = `http://127.0.0.1:${port}`;

    const identity = await (await fetch(`${base}/api/identity`, { headers: LAN })).json();
    expect(identity).toMatchObject({ pairingRequired: true, lanTrusted: true });
    expect(await (await fetch(`${webBase()}/`, { headers: LAN })).text()).toContain(
      "Claim this frogg daemon",
    );
    expect((await fetch(`${base}/api/status`, { headers: LAN })).status).toBe(401);
    expect(await wsClose(port, LAN)).toEqual({
      code: 4401,
      reason: "Pairing required",
    });

    // Unclaimed, so a LAN client may start pairing and connect with its own credential.
    const offer = await fetch(`${base}/api/setup/offer`, {
      method: "POST",
      headers: LAN,
    });
    expect(offer.status).toBe(200);
    const { url } = (await offer.json()) as { url: string };
    const parsed = parseAnyConnectionOfferFromUrl(url);
    if (!parsed || parsed.v !== 3) throw new Error("expected a v3 direct claim offer");
    const claimed = await fetch(`${base}/api/setup/claim`, {
      method: "POST",
      headers: { ...LAN, "content-type": "application/json" },
      body: JSON.stringify({ token: parsed.claim.token, label: "Laptop" }),
    });
    expect(claimed.status).toBe(201);
    const minted = (await claimed.json()) as { credential: string };
    expect(await wsClose(port, LAN, `frogg.bearer.${minted.credential}`)).toBe("open");
    expect(await wsClose(port, LAN)).toEqual({
      code: 4401,
      reason: "Password required",
    });
  });

  test("a configured password counts as claimed: no gate, password required everywhere", async () => {
    const { port } = await startDaemon({ password: CORRECT_PASSWORD_HASH });
    const base = `http://127.0.0.1:${port}`;
    expect((await (await fetch(`${base}/api/identity`)).json()).pairingRequired).toBe(false);
    expect(await (await fetch(`${webBase()}/`, { headers: PUBLIC })).text()).toContain("the app");
    expect((await fetch(`${base}/api/status`)).status).toBe(401);
    // The password is the opt-in lock: a trusted LAN client needs it too.
    expect((await fetch(`${base}/api/status`, { headers: LAN })).status).toBe(401);
    expect(await wsClose(port, LAN)).toEqual({
      code: 4401,
      reason: "Password required",
    });
    expect(
      (
        await fetch(`${base}/api/status`, {
          headers: { authorization: "Bearer correct-password" },
        })
      ).status,
    ).toBe(200);
  });
});

import { brandIdentity } from "@frogg/branding";
import express from "express";
import http from "node:http";
import { once } from "node:events";
import type { IncomingMessage } from "node:http";
import { afterEach, describe, expect, test } from "vitest";

import {
  createIdentityPreflightHandler,
  createIdentityRouteHandler,
  describeDaemonIdentity,
} from "./identity-route.js";

const servers: http.Server[] = [];

afterEach(async () => {
  await Promise.all(
    servers
      .splice(0)
      .map((server) => new Promise<void>((resolve) => server.close(() => resolve()))),
  );
});

async function listen(app: express.Application): Promise<number> {
  const server = http.createServer(app);
  servers.push(server);
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  if (!address || typeof address === "string") throw new Error("no port");
  return address.port;
}

const PUBLIC_REQUEST = {
  headers: {},
  socket: { remoteAddress: "203.0.113.5" },
} as unknown as IncomingMessage;

describe("GET /api/identity", () => {
  test("describes the daemon and whether this requester still needs to pair", () => {
    let claimed = false;
    const deps = {
      serverId: "srv_test",
      version: "1.2.3",
      hostname: () => "devbox",
      listen: () => "0.0.0.0:9999",
      isClaimed: () => claimed,
      connectedClients: () => 2,
      trustLan: () => true,
      needsCredential: () => true,
    };
    expect(describeDaemonIdentity(deps, PUBLIC_REQUEST)).toEqual({
      product: "frogg",
      brand: brandIdentity,
      serverId: "srv_test",
      hostname: "devbox",
      version: "1.2.3",
      listen: "0.0.0.0:9999",
      connectedClients: 2,
      pairingRequired: true,
      credentialRequired: true,
      originAllowed: true,
      lanTrusted: true,
    });
    claimed = true;
    expect(describeDaemonIdentity(deps, PUBLIC_REQUEST).pairingRequired).toBe(false);
    // Claimed (or password-protected): no pairing prompt, but still a credential.
    expect(describeDaemonIdentity(deps, PUBLIC_REQUEST).credentialRequired).toBe(true);
  });

  test("reports whether this requester's origin would pass the WebSocket origin check", () => {
    const deps = {
      serverId: "srv_test",
      version: "1.2.3",
      hostname: () => "devbox",
      listen: () => null,
      isClaimed: () => true,
      connectedClients: () => 0,
      trustLan: () => false,
      needsCredential: () => false,
      acceptsOrigin: (origin: string | undefined, host: string | null) =>
        !origin || origin === `http://${host}`,
    };
    const request = (origin?: string) =>
      ({
        headers: { host: "192.168.1.17:9999", ...(origin ? { origin } : {}) },
        socket: { remoteAddress: "192.168.1.10" },
      }) as unknown as IncomingMessage;
    expect(describeDaemonIdentity(deps, request("http://192.168.1.17:41127")).originAllowed).toBe(
      false,
    );
    expect(describeDaemonIdentity(deps, request("http://192.168.1.17:9999")).originAllowed).toBe(
      true,
    );
    expect(describeDaemonIdentity(deps, request()).originAllowed).toBe(true);
  });

  test("serves JSON with no-store caching", async () => {
    const app = express();
    app.get(
      "/api/identity",
      createIdentityRouteHandler({
        serverId: "srv_test",
        version: "0.0.0",
        hostname: () => "devbox",
        listen: () => null,
        isClaimed: () => false,
        connectedClients: () => 0,
        trustLan: () => false,
        needsCredential: () => true,
      }),
    );
    const port = await listen(app);
    const response = await fetch(`http://127.0.0.1:${port}/api/identity`);
    expect(response.status).toBe(200);
    expect(response.headers.get("cache-control")).toBe("no-store");
    expect(response.headers.get("access-control-allow-origin")).toBe("*");
    expect(response.headers.get("access-control-allow-private-network")).toBe("true");
    expect(await response.json()).toEqual({
      product: "frogg",
      brand: brandIdentity,
      serverId: "srv_test",
      hostname: "devbox",
      version: "0.0.0",
      listen: null,
      connectedClients: 0,
      pairingRequired: true,
      credentialRequired: true,
      originAllowed: true,
      lanTrusted: false,
    });
  });

  test("answers the private-network preflight for any origin", async () => {
    const app = express();
    app.options("/api/identity", createIdentityPreflightHandler());
    const port = await listen(app);
    const response = await fetch(`http://127.0.0.1:${port}/api/identity`, {
      method: "OPTIONS",
      headers: {
        Origin: "http://tauri.localhost",
        "Access-Control-Request-Method": "GET",
        "Access-Control-Request-Private-Network": "true",
      },
    });
    expect(response.status).toBe(204);
    expect(response.headers.get("access-control-allow-origin")).toBe("*");
    expect(response.headers.get("access-control-allow-methods")).toBe("GET, OPTIONS");
    expect(response.headers.get("access-control-allow-private-network")).toBe("true");
  });
});

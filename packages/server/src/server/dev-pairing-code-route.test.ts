import express from "express";
import type { AddressInfo } from "node:net";
import type { Server } from "node:http";
import { afterEach, describe, expect, test, vi } from "vitest";

import {
  DEV_PAIRING_CODE_PATH,
  DEV_PAIRING_CODE_TTL_SECONDS,
  createDevPairingCodeHandler,
  mountDevPairingCodeRoute,
} from "./dev-pairing-code-route.js";

const PAIRING = {
  code: "ABCD-2345",
  fingerprint: "fp",
  serverId: "srv_dev",
  role: "owner" as const,
};

let server: Server | null = null;
afterEach(() => {
  server?.close();
  server = null;
});

async function start(
  controlFile: string | undefined,
  control: string | null = '{"token":"secret","pid":1}',
) {
  const issue = vi.fn(() => PAIRING);
  const app = express();
  const mounted = mountDevPairingCodeRoute(app, {
    controlFile,
    issue,
    readFile: () => {
      if (control === null) throw new Error("ENOENT");
      return control;
    },
  });
  app.use((_req, res) => res.status(404).json({ error: "not found" }));
  server = app.listen(0, "127.0.0.1");
  await new Promise<void>((resolve) => server!.once("listening", () => resolve()));
  const { port } = server.address() as AddressInfo;
  return {
    issue,
    mounted,
    url: `http://127.0.0.1:${port}${DEV_PAIRING_CODE_PATH}`,
  };
}

function post(url: string, headers: Record<string, string> = {}) {
  return fetch(url, { method: "POST", headers });
}

describe("dev pairing code route", () => {
  test("issues an owner code for the launcher token", async () => {
    const { url, issue } = await start("/dev/control.json");
    const response = await post(url, { authorization: "Bearer secret" });
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual(PAIRING);
    expect(issue).toHaveBeenCalledWith(DEV_PAIRING_CODE_TTL_SECONDS);
  });

  test("refuses a missing or wrong token without issuing", async () => {
    const { url, issue } = await start("/dev/control.json");
    expect((await post(url)).status).toBe(401);
    expect((await post(url, { authorization: "Bearer wrong" })).status).toBe(401);
    expect((await post(url, { authorization: "Bearer secretx" })).status).toBe(401);
    expect(issue).not.toHaveBeenCalled();
  });

  test("refuses when the control file is gone", async () => {
    const { url, issue } = await start("/dev/control.json", null);
    expect((await post(url, { authorization: "Bearer secret" })).status).toBe(401);
    expect(issue).not.toHaveBeenCalled();
  });

  test("refuses forwarded requests", async () => {
    const { url, issue } = await start("/dev/control.json");
    const response = await post(url, {
      authorization: "Bearer secret",
      "x-forwarded-for": "10.0.0.2",
    });
    expect(response.status).toBe(403);
    expect(issue).not.toHaveBeenCalled();
  });

  test("refuses a non-loopback remote", () => {
    const issue = vi.fn(() => PAIRING);
    const handler = createDevPairingCodeHandler({
      controlFile: "/dev/control.json",
      issue,
      readFile: () => '{"token":"secret"}',
    });
    const res = {
      setHeader: vi.fn(),
      status: vi.fn(() => res),
      json: vi.fn(() => res),
    };
    handler(
      {
        headers: {},
        socket: { remoteAddress: "192.168.1.20" },
        header: () => "Bearer secret",
      } as never,
      res as never,
      () => undefined,
    );
    expect(res.status).toHaveBeenCalledWith(403);
    expect(issue).not.toHaveBeenCalled();
  });

  test("is not registered on a daemon that is not the development daemon", async () => {
    const { url, mounted } = await start(undefined);
    expect(mounted).toBe(false);
    expect((await post(url, { authorization: "Bearer secret" })).status).toBe(404);
  });
});

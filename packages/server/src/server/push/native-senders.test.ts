import { generateKeyPairSync } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import type pino from "pino";
import { afterEach, describe, expect, test } from "vitest";

import { createApnsSender, createFcmSender, toStringData } from "./native-senders.js";

function createLogger(): pino.Logger {
  const logger = {
    child: () => logger,
    debug: () => undefined,
    info: () => undefined,
    warn: () => undefined,
    error: () => undefined,
  };
  return logger as unknown as pino.Logger;
}

describe("native push senders", () => {
  const dirs: string[] = [];
  afterEach(() => {
    for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
  });

  test("are disabled without credentials", async () => {
    const opts = { logger: createLogger(), env: {}, revokeToken: () => undefined };
    expect(createFcmSender(opts).configured).toBe(false);
    expect(createApnsSender(opts).configured).toBe(false);
    await createFcmSender(opts).send(["t"], { title: "a", body: "b" });
  });

  test("FCM authenticates, sends string data and revokes unregistered tokens", async () => {
    const dir = mkdtempSync(path.join(tmpdir(), "frogg-fcm-"));
    dirs.push(dir);
    const { privateKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
    const accountPath = path.join(dir, "sa.json");
    writeFileSync(
      accountPath,
      JSON.stringify({
        project_id: "proj",
        client_email: "svc@proj.iam.gserviceaccount.com",
        private_key: privateKey.export({ type: "pkcs8", format: "pem" }),
      }),
    );
    const calls: Array<{ url: string; body: string }> = [];
    const revoked: string[] = [];
    const fetchImpl = (async (url: string, init: RequestInit) => {
      calls.push({ url, body: String(init.body) });
      if (url.includes("oauth2")) {
        return new Response(JSON.stringify({ access_token: "at", expires_in: 3600 }));
      }
      const token = JSON.parse(String(init.body)).message.token;
      return token === "dead"
        ? new Response('{"error":{"status":"NOT_FOUND","details":["UNREGISTERED"]}}', {
            status: 404,
          })
        : new Response("{}");
    }) as typeof fetch;
    const sender = createFcmSender({
      logger: createLogger(),
      env: { FROGG_PUSH_FCM_SERVICE_ACCOUNT: accountPath },
      revokeToken: (t) => revoked.push(t),
      fetchImpl,
    });
    expect(sender.configured).toBe(true);
    await sender.send(["live", "dead"], {
      title: "Agent finished",
      body: "Done",
      data: { agentId: "a1", n: 2 },
    });
    expect(calls.filter((c) => c.url.includes("oauth2"))).toHaveLength(1);
    const sends = calls.filter((c) => c.url.endsWith("/projects/proj/messages:send"));
    expect(sends).toHaveLength(2);
    expect(JSON.parse(sends[0].body).message.data).toEqual({ agentId: "a1", n: "2" });
    expect(revoked).toEqual(["dead"]);
  });

  test("toStringData drops nullish values", () => {
    expect(toStringData({ a: "x", b: null, c: { d: 1 } })).toEqual({ a: "x", c: '{"d":1}' });
  });
});

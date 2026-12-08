import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import type pino from "pino";
import { afterEach, describe, expect, test } from "vitest";

import { createPushNotifications } from "./index.js";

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

describe("push notifications", () => {
  const homes: string[] = [];

  afterEach(() => {
    for (const home of homes.splice(0)) {
      rmSync(home, { recursive: true, force: true });
    }
  });

  test("an offline device stops receiving notifications after 48 hours", async () => {
    const home = mkdtempSync(path.join(tmpdir(), "frogg-push-notifications-"));
    homes.push(home);
    const filePath = path.join(home, "push-tokens.json");
    let now = Date.parse("2026-08-10T00:00:00.000Z");
    const deliveries: string[][] = [];
    const pushNotifications = createPushNotifications({
      logger: createLogger(),
      filePath,
      now: () => now,
      deliver: async (tokens) => deliveries.push(tokens),
    });

    pushNotifications.renew("ExponentPushToken[offline-device]");
    now += 48 * 60 * 60 * 1000;
    await pushNotifications.send({ title: "Agent finished", body: "Done" });

    expect(deliveries).toEqual([]);
    expect(JSON.parse(readFileSync(filePath, "utf8"))).toEqual({ subscriptions: [] });
  });

  test("online revocation stops notifications immediately", async () => {
    const home = mkdtempSync(path.join(tmpdir(), "frogg-push-notifications-"));
    homes.push(home);
    const deliveries: string[][] = [];
    const pushNotifications = createPushNotifications({
      logger: createLogger(),
      filePath: path.join(home, "push-tokens.json"),
      now: () => Date.parse("2026-08-10T00:00:00.000Z"),
      deliver: async (tokens) => deliveries.push(tokens),
    });

    pushNotifications.renew("ExponentPushToken[online-device]");
    pushNotifications.revoke("ExponentPushToken[online-device]");
    await pushNotifications.send({ title: "Agent finished", body: "Done" });

    expect(deliveries).toEqual([]);
  });

  test("routes by provider and honours per-device event and agent preferences", async () => {
    const home = mkdtempSync(path.join(tmpdir(), "frogg-push-notifications-"));
    homes.push(home);
    const filePath = path.join(home, "push-tokens.json");
    const deliveries: Array<[string, string[]]> = [];
    const create = () =>
      createPushNotifications({
        logger: createLogger(),
        filePath,
        now: () => Date.parse("2026-08-10T00:00:00.000Z"),
        deliver: async (tokens, _payload, provider) => {
          deliveries.push([provider, tokens]);
        },
      });
    const push = create();
    push.renew("ExponentPushToken[legacy]");
    push.renew("fcm-a", { provider: "fcm", preferences: { error: true, mutedAgentIds: ["a1"] } });
    push.renew("apns-b", { provider: "apns", preferences: { finished: false } });

    await push.send({ title: "t", body: "b" }, { event: "error", agentId: "a2" });
    expect(deliveries).toEqual([["fcm", ["fcm-a"]]]);

    deliveries.length = 0;
    await push.send({ title: "t", body: "b" }, { event: "finished", agentId: "a1" });
    expect(deliveries).toEqual([["expo", ["ExponentPushToken[legacy]"]]]);

    // Preferences survive a restart; a context-free send reaches everyone.
    deliveries.length = 0;
    await create().send({ title: "t", body: "b" });
    expect(deliveries.map(([p]) => p).sort()).toEqual(["apns", "expo", "fcm"]);
  });

  test("re-registering without preferences keeps the stored ones", async () => {
    const home = mkdtempSync(path.join(tmpdir(), "frogg-push-notifications-"));
    homes.push(home);
    const deliveries: string[][] = [];
    const push = createPushNotifications({
      logger: createLogger(),
      filePath: path.join(home, "push-tokens.json"),
      now: () => Date.parse("2026-08-10T00:00:00.000Z"),
      deliver: async (tokens) => {
        deliveries.push(tokens);
      },
    });
    push.renew("fcm-a", { provider: "fcm", preferences: { permission: false } });
    push.renew("fcm-a");
    await push.send({ title: "t", body: "b" }, { event: "permission" });
    expect(deliveries).toEqual([]);
  });
});

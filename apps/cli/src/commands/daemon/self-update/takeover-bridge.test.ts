import { brand } from "@frogg/branding";
import { describe, expect, test } from "vitest";
import {
  OLD_TAKEOVER_MARKER,
  resolveTakeoverListen,
  rewriteServiceListen,
  type TakeoverBridgeDeps,
} from "./takeover-bridge.js";

const NOW = Date.parse("2026-12-18T23:51:36.000Z");
const MARKER = `2026-12-18T23:51:34.916Z service unit is inactive while a daemon is running outside it; stopping that daemon ${OLD_TAKEOVER_MARKER}`;
const APPLY = [
  "/i/versions/1.8.0/node",
  "/i/versions/1.8.0/cli.js",
  "daemon",
  "self-update",
  "--apply",
  "1.9.0",
  "--previous",
  "1.8.0",
  "--install-dir",
  "/i",
  "--http-base",
  "http://127.0.0.1:9969",
];

function deps(overrides: Partial<TakeoverBridgeDeps> = {}): TakeoverBridgeDeps {
  return {
    underServiceManager: true,
    installDir: "/i",
    readSelfUpdateLog: () => `earlier line\n${MARKER}\n`,
    listProcessArgs: () => [APPLY],
    configuredListen: "127.0.0.1:41649",
    baselineListen: "0.0.0.0:9969",
    now: () => NOW,
    ...overrides,
  };
}

describe("old updater unit takeover bridge (#241)", () => {
  test.each<[string, Partial<TakeoverBridgeDeps>, string | null]>([
    ["the #241 host: wildcard default kept", {}, "0.0.0.0:9969"],
    [
      "custom loopback port not in config stays loopback",
      {
        baselineListen: "0.0.0.0:9969",
        listProcessArgs: () => [[...APPLY.slice(0, -1), "http://127.0.0.1:7000"]],
      },
      "127.0.0.1:7000",
    ],
    [
      "a specific LAN host is kept",
      {
        listProcessArgs: () => [[...APPLY.slice(0, -1), "http://192.168.1.5:7000"]],
      },
      "192.168.1.5:7000",
    ],
    [
      "config listen with the same port wins over loopback",
      {
        baselineListen: "0.0.0.0:7000",
        listProcessArgs: () => [[...APPLY.slice(0, -1), "http://127.0.0.1:7000"]],
      },
      "0.0.0.0:7000",
    ],
    ["not under the service manager", { underServiceManager: false }, null],
    [
      "no takeover marker (a normal unit restart)",
      { readSelfUpdateLog: () => "applying 1.9.0\n" },
      null,
    ],
    ["no self-update log", { readSelfUpdateLog: () => null }, null],
    ["stale marker", { now: () => NOW + 10 * 60_000 }, null],
    ["updater process gone", { listProcessArgs: () => [] }, null],
    [
      "updater for another install",
      { listProcessArgs: () => [APPLY.map((a) => (a === "/i" ? "/other" : a))] },
      null,
    ],
    ["unix socket daemon (no --http-base)", { listProcessArgs: () => [APPLY.slice(0, -2)] }, null],
    ["unit already on the same address", { configuredListen: "0.0.0.0:9969" }, null],
    ["unit without a listen, default matches", { configuredListen: null }, null],
    [
      "--http-base=value form",
      { listProcessArgs: () => [[...APPLY.slice(0, -2), "--http-base=http://127.0.0.1:9969"]] },
      "0.0.0.0:9969",
    ],
  ])("%s", (_name, overrides, expected) => {
    expect(resolveTakeoverListen(deps(overrides))).toBe(expected);
  });

  test("rewrites a systemd unit's listen line", () => {
    const key = `${brand.envPrefix}_LISTEN`;
    const unit = `[Service]\nEnvironment=${key}=127.0.0.1:41649\nEnvironment="${key}_X=1"\n`;
    const out = rewriteServiceListen(unit, "0.0.0.0:9969");
    expect(out.changed).toBe(true);
    expect(out.contents).toContain(`Environment=${key}=0.0.0.0:9969\n`);
    expect(out.contents).toContain(`${key}_X=1`);
    const quoted = rewriteServiceListen(`Environment="${key}=127.0.0.1:1"\n`, "0.0.0.0:9969");
    expect(quoted.contents).toBe(`Environment="${key}=0.0.0.0:9969"\n`);
  });

  test("rewrites a launchd plist's listen value and leaves others alone", () => {
    const key = `${brand.envPrefix}_LISTEN`;
    const plist = `<dict><key>${key}</key><string>127.0.0.1:41649</string></dict>`;
    expect(rewriteServiceListen(plist, "0.0.0.0:9969").contents).toBe(
      `<dict><key>${key}</key><string>0.0.0.0:9969</string></dict>`,
    );
    expect(rewriteServiceListen("[Service]\n", "x:1").changed).toBe(false);
  });
});

import { mkdtempSync, rmSync } from "node:fs";
import os, { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, test } from "vitest";
import { installLoginService, uninstallLoginService } from "./install.js";
import { defaultServiceStateDeps } from "./state.js";
import {
  assertServiceCommandAllowed,
  assertServiceFileAllowed,
  isLoopbackEphemeral,
  unsafeServiceListenReason,
} from "./unit-guard.js";

const ok = () => null;

describe("service listen guard (#241)", () => {
  test.each([
    ["127.0.0.1:41649", true],
    ["localhost:50000", true],
    ["[::1]:40000", true],
    ["127.0.0.1:9969", false],
    ["0.0.0.0:41649", false],
    ["192.168.1.5:41649", false],
    ["/run/frogg.sock", false],
  ])("%s loopback ephemeral: %s", (listen, expected) => {
    expect(isLoopbackEphemeral(listen)).toBe(expected);
  });

  test("a worker's LISTEN behind a PUBLIC_LISTEN is unsafe", () => {
    const env = { FROGG_LISTEN: "127.0.0.1:9100", FROGG_PUBLIC_LISTEN: "0.0.0.0:9969" };
    expect(unsafeServiceListenReason("127.0.0.1:9100", env)).toMatch(/worker/);
    expect(unsafeServiceListenReason("0.0.0.0:9969", env)).toBeNull();
  });

  test("install from the worker under the Rust front writes the public address", () => {
    const homeDir = mkdtempSync(path.join(tmpdir(), "frogg-guard-"));
    try {
      const installed = installLoginService({
        platform: "darwin",
        homeDir,
        env: {
          PATH: "/usr/bin",
          FROGG_LISTEN: "127.0.0.1:41649",
          FROGG_PUBLIC_LISTEN: "0.0.0.0:9969",
        },
        run: ok,
      });
      expect(installed.listen).toBe("0.0.0.0:9969");
    } finally {
      rmSync(homeDir, { recursive: true, force: true });
    }
  });

  test("an ephemeral env LISTEN with no public address falls back to the config", () => {
    const homeDir = mkdtempSync(path.join(tmpdir(), "frogg-guard-"));
    try {
      const installed = installLoginService({
        platform: "darwin",
        homeDir,
        env: { PATH: "/usr/bin", FROGG_LISTEN: "127.0.0.1:41649" },
        run: ok,
      });
      expect(installed.listen).not.toBe("127.0.0.1:41649");
    } finally {
      rmSync(homeDir, { recursive: true, force: true });
    }
  });

  test("an explicit ephemeral loopback listen is refused", () => {
    const homeDir = mkdtempSync(path.join(tmpdir(), "frogg-guard-"));
    try {
      expect(() =>
        installLoginService({
          platform: "darwin",
          homeDir,
          env: { PATH: "/usr/bin" },
          listen: "127.0.0.1:41649",
          run: ok,
        }),
      ).toThrow(/Refusing/);
    } finally {
      rmSync(homeDir, { recursive: true, force: true });
    }
  });
});

describe("tests cannot touch the real unit dirs", () => {
  const realHome = process.env.FROGG_TEST_REAL_HOME ?? os.homedir();
  const realUnit = path.join(realHome, ".config", "systemd", "user", "frogg-daemon.service");
  const realPlist = path.join(realHome, "Library", "LaunchAgents", "app.frogg.plist");

  test("test setup isolated HOME, unit dirs and the daemon home", () => {
    expect(process.env.FROGG_TEST).toBe("1");
    expect(os.homedir()).not.toBe(realHome);
    expect(os.homedir().startsWith(tmpdir())).toBe(true);
    expect(process.env.XDG_CONFIG_HOME?.startsWith(tmpdir())).toBe(true);
    expect(process.env.FROGG_HOME?.startsWith(tmpdir())).toBe(true);
  });

  test("service managers are refused under test, through the default runners too", () => {
    expect(() => assertServiceCommandAllowed("systemctl", ["--user", "restart", "x"])).toThrow(
      /Refusing to run systemctl --user restart x under test/,
    );
    expect(() => assertServiceCommandAllowed("/bin/launchctl", ["print"])).toThrow(/Refusing/);
    expect(() => assertServiceCommandAllowed("systemd-run", [])).toThrow(/Refusing/);
    expect(() => assertServiceCommandAllowed("git", ["status"])).not.toThrow();
    expect(() => assertServiceCommandAllowed("systemctl", [], {})).not.toThrow();
    expect(() => defaultServiceStateDeps().run("systemctl", ["--user", "is-active", "x"])).toThrow(
      /Refusing/,
    );
  });

  test("a service file outside a temp dir is refused under test", () => {
    expect(() => assertServiceFileAllowed("/etc/systemd/user/x.service")).toThrow(/Refusing/);
  });

  test("the guard trips for the real systemd and LaunchAgents dirs under test", () => {
    expect(() => assertServiceFileAllowed(realUnit)).toThrow(/Refusing to touch/);
    expect(() => assertServiceFileAllowed(realPlist)).toThrow(/Refusing to touch/);
    expect(() => assertServiceFileAllowed(path.join(tmpdir(), "x.service"))).not.toThrow();
  });

  test("outside a test run the guard does nothing", () => {
    expect(() => assertServiceFileAllowed(realUnit, {})).not.toThrow();
  });

  test("install and uninstall refuse a unit dir the guard treats as real", () => {
    // A stand-in for the real config dir (never the account's own), registered through
    // XDG_CONFIG_HOME exactly as a real one would be.
    const fakeReal = mkdtempSync(path.join(tmpdir(), "frogg-guard-real-"));
    const saved = process.env.XDG_CONFIG_HOME;
    process.env.XDG_CONFIG_HOME = fakeReal;
    try {
      const options = {
        platform: "linux" as const,
        homeDir: fakeReal,
        env: { PATH: "/usr/bin", XDG_CONFIG_HOME: fakeReal },
        run: ok,
      };
      expect(() => installLoginService(options)).toThrow(/Refusing to touch/);
      expect(() => uninstallLoginService(options)).toThrow(/Refusing to touch/);
    } finally {
      if (saved === undefined) delete process.env.XDG_CONFIG_HOME;
      else process.env.XDG_CONFIG_HOME = saved;
      rmSync(fakeReal, { recursive: true, force: true });
    }
  });
});

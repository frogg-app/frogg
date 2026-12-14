import {
  chmodSync,
  mkdirSync,
  writeFileSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  existsSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, test } from "vitest";

import { installLoginService, resolveCliCommand, uninstallLoginService } from "./install.js";
import { LAUNCHD_LABEL } from "./plan.js";

/**
 * Uses the launchd plan with a scratch home: `launchctl` does not exist here,
 * so the commands fail harmlessly and the file writing is what is under test.
 */
function scratchHome(): string {
  return mkdtempSync(path.join(tmpdir(), "frogg-service-home-"));
}

/** A scratch `<installDir>/current/bin/frogg`, present or absent as asked. */
function scratchInstall(withLauncher: boolean): { installDir: string; cleanup: () => void } {
  const installDir = mkdtempSync(path.join(tmpdir(), "frogg-service-install-"));
  if (withLauncher) {
    const bin = path.join(installDir, "current", "bin");
    mkdirSync(bin, { recursive: true });
    const launcher = path.join(bin, "frogg");
    writeFileSync(launcher, "#!/bin/sh\nexit 0\n");
    chmodSync(launcher, 0o755);
  } else {
    mkdirSync(path.join(installDir, "current"), { recursive: true });
  }
  return { installDir, cleanup: () => rmSync(installDir, { recursive: true, force: true }) };
}

describe("login service files", () => {
  test("a new service uses wildcard defaults without pinning the listener", () => {
    const homeDir = scratchHome();
    try {
      const installed = installLoginService({
        platform: "darwin",
        homeDir,
        env: { PATH: "/usr/bin" },
      });
      expect(installed.listen).toBe("0.0.0.0:9999");
      const configPath = path.join(homeDir, ".frogg", "config.json");
      // Nothing pinned the listener, so config.json keeps no address at all and
      // the brand's bind default stays in charge.
      expect(JSON.parse(readFileSync(configPath, "utf8")).daemon).not.toHaveProperty("listen");
      expect(readFileSync(installed.file!, "utf8")).not.toContain("<key>FROGG_LISTEN</key>");
    } finally {
      rmSync(homeDir, { recursive: true, force: true });
    }
  });

  test.each([
    [undefined, undefined, "127.0.0.1:8123", false],
    [undefined, "   ", "127.0.0.1:8123", false],
    [undefined, "[::1]:8124", "[::1]:8124", true],
    ["127.0.0.1:8125", "[::1]:8124", "127.0.0.1:8125", true],
  ])(
    "respects config, environment and flag precedence (%s, %s)",
    (listen, envListen, expected, pinned) => {
      const homeDir = scratchHome();
      const home = path.join(homeDir, ".frogg");
      mkdirSync(home);
      writeFileSync(
        path.join(home, "config.json"),
        JSON.stringify({ daemon: { listen: "127.0.0.1:8123" } }),
      );
      try {
        const installed = installLoginService({
          platform: "darwin",
          homeDir,
          env: { PATH: "/usr/bin", FROGG_HOME: home, FROGG_LISTEN: envListen },
          listen,
        });
        expect(installed.listen).toBe(expected);
        expect(installed.home).toBe(home);
        const plist = readFileSync(installed.file!, "utf8");
        expect(plist.includes("<key>FROGG_LISTEN</key>")).toBe(pinned);
        expect(plist.includes(`<string>${expected}</string>`)).toBe(pinned);
      } finally {
        rmSync(homeDir, { recursive: true, force: true });
      }
    },
  );

  test("install writes the agent, uninstall removes it", () => {
    const homeDir = scratchHome();
    try {
      const installed = installLoginService({
        platform: "darwin",
        homeDir,
        env: { PATH: "/usr/bin" },
        listen: "127.0.0.1:9991",
        home: path.join(homeDir, ".frogg"),
      });

      const plistPath = path.join(homeDir, "Library", "LaunchAgents", `${LAUNCHD_LABEL}.plist`);
      expect(installed.action).toBe("installed");
      expect(installed.file).toBe(plistPath);
      expect(installed.listen).toBe("127.0.0.1:9991");
      expect(readFileSync(plistPath, "utf8")).toContain("<key>RunAtLoad</key><true/>");

      const removed = uninstallLoginService({
        platform: "darwin",
        homeDir,
        env: { PATH: "/usr/bin" },
      });
      expect(removed.action).toBe("uninstalled");
      expect(existsSync(plistPath)).toBe(false);

      expect(
        uninstallLoginService({ platform: "darwin", homeDir, env: { PATH: "/usr/bin" } }).action,
      ).toBe("not_installed");
    } finally {
      rmSync(homeDir, { recursive: true, force: true });
    }
  });
});

describe("resolveCliCommand", () => {
  test("uses the rolling launcher when this install has one — regardless of how this process was started", () => {
    const { installDir, cleanup } = scratchInstall(true);
    try {
      const command = resolveCliCommand({ FROGG_INSTALL_DIR: installDir });
      expect(command).toEqual({
        program: path.join(installDir, "current", "bin", "frogg"),
        args: [],
      });
    } finally {
      cleanup();
    }
  });

  test("refuses to guess when the install exists but its launcher does not", () => {
    const { installDir, cleanup } = scratchInstall(false);
    try {
      expect(() => resolveCliCommand({ FROGG_INSTALL_DIR: installDir })).toThrow(
        /has no launcher at current\/bin\/frogg/,
      );
    } finally {
      cleanup();
    }
  });

  test("an explicit FROGG_CLI override is used as-is when it exists", () => {
    const { installDir, cleanup } = scratchInstall(true);
    try {
      const pinned = path.join(installDir, "current", "bin", "frogg");
      expect(resolveCliCommand({ FROGG_CLI: pinned, FROGG_INSTALL_DIR: installDir })).toEqual({
        program: pinned,
        args: [],
      });
    } finally {
      cleanup();
    }
  });

  test("an explicit FROGG_CLI override that does not exist is a hard error, not a silent fallback", () => {
    const { installDir, cleanup } = scratchInstall(true);
    try {
      expect(() =>
        resolveCliCommand({
          FROGG_CLI: path.join(installDir, "nope"),
          FROGG_INSTALL_DIR: installDir,
        }),
      ).toThrow(/FROGG_CLI is set to/);
    } finally {
      cleanup();
    }
  });

  test("falls back to re-invoking the running script when there is no versioned install at all", () => {
    // A from-source checkout or a test harness: `homeDir` names no
    // `.local/share/frogg`, so there is nothing to find a launcher under.
    const homeDir = scratchHome();
    try {
      const command = resolveCliCommand({}, homeDir);
      expect(command.program).toBe(process.execPath);
    } finally {
      rmSync(homeDir, { recursive: true, force: true });
    }
  });
});

describe("uninstall on a broken install", () => {
  test("still removes the unit when the install has no launcher", () => {
    const homeDir = scratchHome();
    const { installDir, cleanup } = scratchInstall(false);
    try {
      const plistPath = path.join(homeDir, "Library", "LaunchAgents", `${LAUNCHD_LABEL}.plist`);
      mkdirSync(path.dirname(plistPath), { recursive: true });
      writeFileSync(plistPath, "<plist/>");
      const result = uninstallLoginService({
        platform: "darwin",
        homeDir,
        env: { PATH: "/usr/bin", FROGG_INSTALL_DIR: installDir },
      });
      expect(result.action).toBe("uninstalled");
      expect(existsSync(plistPath)).toBe(false);
    } finally {
      cleanup();
      rmSync(homeDir, { recursive: true, force: true });
    }
  });
});

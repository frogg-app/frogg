import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, test } from "vitest";
import { brand } from "@frogg/branding";
import {
  createLaunchdServiceManager,
  createSystemdServiceManager,
  readServiceHome,
  readServiceListen,
  type ServiceManager,
  detectServiceManager,
  reconcileDaemonOwnership,
  retireLegacyServices,
  type LegacyServiceDeps,
  serviceFileTargetsInstall,
  SUPERVISOR_ENV_KEYS,
  type OwnershipDeps,
} from "./service.js";

const dirs: string[] = [];
function makeDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-self-update-service-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("service detection", () => {
  test("only claims a unit that launches this install dir", () => {
    const dir = makeDir();
    const unit = path.join(dir, "frogg-daemon.service");
    writeFileSync(
      unit,
      "[Service]\nExecStart=/home/me/.local/share/frogg/current/bin/frogg daemon start --foreground\n",
    );
    expect(serviceFileTargetsInstall(unit, "/home/me/.local/share/frogg")).toBe(true);
    expect(serviceFileTargetsInstall(unit, "/tmp/scratch/install")).toBe(false);
    expect(
      serviceFileTargetsInstall(path.join(dir, "missing"), "/home/me/.local/share/frogg"),
    ).toBe(false);
    writeFileSync(unit, "[Service]\nEnvironment=FROGG_INSTALL_DIR=/opt/frogg\n");
    expect(serviceFileTargetsInstall(unit, "/opt/frogg")).toBe(true);
  });

  test("a scratch install on a host with a real service falls back to unmanaged", () => {
    const manager = detectServiceManager({
      installDir: makeDir(),
      home: undefined,
      listen: "0.0.0.0:9993",
      platform: "linux",
    });
    expect(manager.kind).toBe("unmanaged");
  });
});

describe("daemon ownership reconciliation", () => {
  function deps(overrides: Partial<OwnershipDeps>): {
    deps: OwnershipDeps;
    stops: number;
    logs: string[];
  } {
    const state = { stops: 0, logs: [] as string[] };
    const base: OwnershipDeps = {
      isUnitActive: async () => false,
      isDaemonRunning: () => false,
      stopDaemon: async () => {
        state.stops += 1;
      },
      log: (line) => state.logs.push(line),
      ...overrides,
    };
    return {
      deps: base,
      get stops() {
        return state.stops;
      },
      get logs() {
        return state.logs;
      },
    };
  }

  test("leaves an active unit alone", async () => {
    const harness = deps({
      isUnitActive: async () => true,
      isDaemonRunning: () => true,
    });
    expect(await reconcileDaemonOwnership(harness.deps)).toBe("unit_active");
    expect(harness.stops).toBe(0);
  });

  test("does nothing when no daemon is running at all", async () => {
    const harness = deps({});
    expect(await reconcileDaemonOwnership(harness.deps)).toBe("no_daemon");
    expect(harness.stops).toBe(0);
  });

  test("stops a hand-started daemon so an inactive unit can take over", async () => {
    const harness = deps({
      isDaemonRunning: () => true,
      unitListen: "0.0.0.0:9969",
      daemonListen: "0.0.0.0:9969",
    });
    expect(await reconcileDaemonOwnership(harness.deps)).toBe("stopped_unowned_daemon");
    expect(harness.stops).toBe(1);
    expect(harness.logs.join("\n")).toContain("inactive");
  });
});

describe("legacy FDE service retirement", () => {
  const unitFile = "/cfg/systemd/user/fde-daemon.service";
  function deps(files: Record<string, string>, active: boolean, listen: string | null) {
    const commands: string[] = [];
    const value: LegacyServiceDeps = {
      platform: "linux",
      listen,
      readFile: (file) => files[file] ?? null,
      run: (command, args) => {
        commands.push([command, ...args].join(" "));
        if (args.includes("is-active") || args.includes("is-enabled")) {
          return { status: active ? 0 : 3, stderr: "" };
        }
        return { status: 0, stderr: "" };
      },
      homeDir: "/home/me",
      configHome: "/cfg",
      uid: 1000,
      log: () => {},
    };
    return { value, commands };
  }
  const fdeUnit =
    '[Service]\nExecStart="/home/me/.local/share/fde/current/bin/fde" daemon start --foreground\nEnvironment=FDE_LISTEN=0.0.0.0:9999\n';

  test("disables an FDE unit registered on the same port", async () => {
    const { value, commands } = deps({ [unitFile]: fdeUnit }, true, "0.0.0.0:9999");
    await expect(retireLegacyServices(value)).resolves.toEqual(["fde-daemon.service"]);
    expect(commands).toContain("systemctl --user disable --now fde-daemon.service");
  });

  test("leaves an FDE unit configured for another port alone, even when forced", async () => {
    const { value, commands } = deps({ [unitFile]: fdeUnit }, true, "127.0.0.1:6767");
    await expect(retireLegacyServices(value)).resolves.toEqual([]);
    // It cannot be the daemon answering on our port.
    await expect(retireLegacyServices(value, { force: true })).resolves.toEqual([]);
    expect(commands.some((line) => line.includes("disable"))).toBe(false);
  });

  test("forced retirement covers an FDE unit whose port is not in the unit file", async () => {
    const bare = '[Service]\nExecStart="/home/me/.local/share/fde/current/bin/fde" daemon start\n';
    const { value } = deps({ [unitFile]: bare }, true, "0.0.0.0:9999");
    await expect(retireLegacyServices(value)).resolves.toEqual([]);
    await expect(retireLegacyServices(value, { force: true })).resolves.toEqual([
      "fde-daemon.service",
    ]);
  });

  test("does nothing when the legacy unit is absent or already inactive and disabled", async () => {
    await expect(retireLegacyServices(deps({}, true, "0.0.0.0:9999").value)).resolves.toEqual([]);
    const inactive = deps({ [unitFile]: fdeUnit }, false, "0.0.0.0:9999");
    await expect(retireLegacyServices(inactive.value)).resolves.toEqual([]);
    expect(inactive.commands.some((line) => line.includes("disable"))).toBe(false);
  });
});

describe("SUPERVISOR_ENV_KEYS", () => {
  test("names each key once, so systemd-run accepts the environment block", () => {
    expect(new Set(SUPERVISOR_ENV_KEYS).size).toBe(SUPERVISOR_ENV_KEYS.length);
    expect(SUPERVISOR_ENV_KEYS).toContain("FROGG_INSTALL_DIR");
  });
});

describe("service listen and home parsing (#241)", () => {
  const key = `${brand.envPrefix}_LISTEN`;
  test.each([
    [`[Service]\nEnvironment=${key}=127.0.0.1:41649\n`, "127.0.0.1:41649"],
    [`[Service]\nEnvironment="${key}=0.0.0.0:9969"\n`, "0.0.0.0:9969"],
    ["[Service]\nEnvironment=FROGG_LISTEN=[::]:7000\n", "[::]:7000"],
    [`[Service]\nEnvironment=${key}=unix:///run/frogg.sock\n`, "unix:///run/frogg.sock"],
    [
      "[Service]\nExecStart=/x/current/bin/frogg daemon start --listen 0.0.0.0:6000\n",
      "0.0.0.0:6000",
    ],
    [`<dict><key>${key}</key>\n  <string>127.0.0.1:5000</string></dict>`, "127.0.0.1:5000"],
    [`[Service]\nEnvironment=${brand.envPrefix}_PUBLIC_LISTEN=0.0.0.0:1\n`, null],
    ["[Service]\nExecStart=/x/current/bin/frogg daemon start\n", null],
  ])("reads the listen address from %j", (contents, expected) => {
    expect(readServiceListen(contents)).toBe(expected);
  });

  test("reads a custom home", () => {
    expect(
      readServiceHome(`[Service]\nEnvironment=${brand.envPrefix}_HOME=/srv/frogg home\n`),
    ).toBe("/srv/frogg home");
    expect(readServiceHome(`<key>${brand.envPrefix}_HOME</key><string>/Users/me/.f</string>`)).toBe(
      "/Users/me/.f",
    );
    expect(readServiceHome("[Service]\nExecStart=frogg\n")).toBeNull();
  });
});

describe("ownership with a drifted unit (#241)", () => {
  function base(overrides: Partial<OwnershipDeps>) {
    const state = { stops: 0 };
    const deps: OwnershipDeps = {
      isUnitActive: async () => false,
      isDaemonRunning: () => true,
      stopDaemon: async () => {
        state.stops += 1;
      },
      log: () => {},
      ...overrides,
    };
    return { deps, state };
  }
  test.each([
    [
      "different listen",
      { unitListen: "127.0.0.1:41649", daemonListen: "0.0.0.0:9969" },
      "kept_outside_unit",
    ],
    [
      "unix socket unit vs TCP daemon",
      { unitListen: "unix:///s", daemonListen: "0.0.0.0:9969" },
      "kept_outside_unit",
    ],
    ["different home", { unitHome: "/a", daemonHome: "/b" }, "kept_outside_unit"],
    [
      "same listen and home",
      {
        unitListen: "0.0.0.0:9969",
        daemonListen: "0.0.0.0:9969",
        unitHome: "/a",
        daemonHome: "/a/",
      },
      "stopped_unowned_daemon",
    ],
    [
      "unit without a listen setting (its address is unknown)",
      { unitListen: null, daemonListen: "0.0.0.0:9969" },
      "kept_outside_unit",
    ],
    [
      "running daemon's address unknown",
      { unitListen: "0.0.0.0:9969", daemonListen: null },
      "kept_outside_unit",
    ],
    ["neither address known", { unitListen: null, daemonListen: null }, "kept_outside_unit"],
    [
      "same address spelled differently",
      { unitListen: "tcp://localhost:9969", daemonListen: "127.0.0.1:9969" },
      "stopped_unowned_daemon",
    ],
    [
      "same unix socket",
      { unitListen: "unix:///run/frogg.sock", daemonListen: "/run/frogg.sock" },
      "stopped_unowned_daemon",
    ],
    [
      "different unix sockets",
      { unitListen: "unix:///a.sock", daemonListen: "unix:///b.sock" },
      "kept_outside_unit",
    ],
    [
      "same listen, different home",
      {
        unitListen: "0.0.0.0:9969",
        daemonListen: "0.0.0.0:9969",
        unitHome: "/a",
        daemonHome: "/b",
      },
      "kept_outside_unit",
    ],
  ] as const)("%s", async (_name, fields, expected) => {
    const { deps, state } = base(fields);
    expect(await reconcileDaemonOwnership(deps)).toBe(expected);
    expect(state.stops).toBe(expected === "kept_outside_unit" ? 0 : 1);
  });

  test("an active unit is never displaced, whatever its address", async () => {
    const { deps } = base({
      isUnitActive: async () => true,
      unitListen: "a:1",
      daemonListen: "b:2",
    });
    expect(await reconcileDaemonOwnership(deps)).toBe("unit_active");
  });
});

describe("managed restart keeps a hand-started daemon's address (#241)", () => {
  function fakeOutside() {
    const calls = { restarts: 0 };
    const manager: ServiceManager = {
      kind: "unmanaged",
      async restart() {
        calls.restarts += 1;
      },
      isRunning: async () => true,
    };
    return { manager, calls };
  }

  for (const [name, create, contents] of [
    [
      "systemd",
      createSystemdServiceManager,
      `[Service]\nEnvironment=${brand.envPrefix}_LISTEN=127.0.0.1:41649\n`,
    ],
    [
      "launchd",
      createLaunchdServiceManager,
      `<dict><key>${brand.envPrefix}_LISTEN</key><string>127.0.0.1:41649</string></dict>`,
    ],
  ] as const) {
    test(`${name}: update and rollback both restart outside the inactive unit`, async () => {
      const dir = makeDir();
      const unitFile = path.join(dir, "unit");
      writeFileSync(unitFile, contents);
      const outside = fakeOutside();
      let daemonRunning = true;
      let unitRestarts = 0;
      const manager = create(
        {
          installDir: dir,
          home: dir,
          listen: "0.0.0.0:9969",
          platform: "linux",
        },
        {
          unitFile,
          outside: () => outside.manager,
          restartUnit: () => {
            unitRestarts += 1;
          },
          isUnitActive: async () => false,
          isDaemonRunning: () => daemonRunning,
          stopDaemon: async () => {},
          log: () => {},
        },
      );
      await manager.restart();
      expect(manager.restartedListen?.()).toBe("0.0.0.0:9969");
      // The new version died: the rollback must not fall through to the unit.
      daemonRunning = false;
      await manager.restart();
      expect(outside.calls.restarts).toBe(2);
      expect(unitRestarts).toBe(0);
      expect(manager.restartedListen?.()).toBe("0.0.0.0:9969");
    });
  }

  test("a matching unit takes over and verification follows the unit's address", async () => {
    const dir = makeDir();
    const unitFile = path.join(dir, "unit");
    writeFileSync(unitFile, `[Service]\nEnvironment=${brand.envPrefix}_LISTEN=0.0.0.0:9969\n`);
    const outside = fakeOutside();
    let unitRestarts = 0;
    let stops = 0;
    const manager = createSystemdServiceManager(
      { installDir: dir, home: dir, listen: "0.0.0.0:9969", platform: "linux" },
      {
        unitFile,
        outside: () => outside.manager,
        restartUnit: () => {
          unitRestarts += 1;
        },
        isUnitActive: async () => false,
        isDaemonRunning: () => true,
        stopDaemon: async () => {
          stops += 1;
        },
        log: () => {},
      },
    );
    await manager.restart();
    expect([unitRestarts, stops, outside.calls.restarts]).toEqual([1, 1, 0]);
    expect(manager.restartedListen?.()).toBe("0.0.0.0:9969");
  });
});

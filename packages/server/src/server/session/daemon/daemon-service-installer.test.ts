import { brand } from "@frogg/branding";
import path from "node:path";
import { describe, expect, it } from "vitest";

import {
  DaemonServiceInstaller,
  SERVICE_UNIT_VERSION,
  SERVICE_UNIT_VERSION_KEY,
  parseInstallResult,
  readUnitVersion,
  type ServiceInstallerDeps,
} from "./daemon-service-installer.js";

const HOME = "/home/u";
const FROGG_HOME = "/home/u/.frogg";
const UNIT_DIR = "/home/u/.config/systemd/user";
const UNIT = path.join(UNIT_DIR, `${brand.serviceName}.service`);
const SUPERVISOR = path.join(UNIT_DIR, `${brand.serviceName}-supervisor.service`);
const RESULT = path.join(FROGG_HOME, "service", "install-result.json");
const STARTED = path.join(FROGG_HOME, "service", "install-started.json");

function fakeDeps(overrides: Partial<ServiceInstallerDeps> = {}) {
  const files = new Map<string, { text: string; mtime: number }>();
  const spawned: { program: string; args: string[] }[] = [];
  let now = 1_000_000;
  const deps: ServiceInstallerDeps = {
    platform: "linux",
    env: { PATH: "/usr/bin" },
    homeDir: HOME,
    user: "u",
    exists: (f) => files.has(f),
    read: (f) => files.get(f)?.text ?? null,
    mtimeMs: (f) => files.get(f)?.mtime ?? null,
    write: (f, text) => files.set(f, { text, mtime: now }),
    insideUnit: () => true,
    lingerFromLoginctl: () => false,
    spawnDetached: (program, args) => spawned.push({ program, args }),
    now: () => now,
    ...overrides,
  };
  return {
    deps,
    files,
    spawned,
    put: (f: string, text: string, mtime = now) => files.set(f, { text, mtime }),
    tick: (ms: number) => {
      now += ms;
    },
  };
}

const currentUnit = `# ${SERVICE_UNIT_VERSION_KEY}: ${SERVICE_UNIT_VERSION}\n[Unit]\nWatchdogSec=30\n`;

describe("DaemonServiceInstaller.status", () => {
  it("reports a host with nothing installed as needing action", () => {
    const { deps } = fakeDeps();
    const s = new DaemonServiceInstaller({ froggHome: FROGG_HOME, cliLauncher: "/x/frogg", deps });
    const status = s.status();
    expect(status.daemon).toMatchObject({ installed: false, current: false, file: UNIT });
    expect(status.supervisor).toBe(false);
    expect(status.linger).toBe(false);
    expect(status.needsAction).toBe(true);
    expect(status.canInstall).toBe(true);
  });

  it("treats an unstamped (pre-watchdog) unit as outdated", () => {
    const f = fakeDeps();
    f.put(UNIT, "[Unit]\nType=simple\n");
    const status = new DaemonServiceInstaller({
      froggHome: FROGG_HOME,
      cliLauncher: "/x/frogg",
      deps: f.deps,
    }).status();
    expect(status.daemon).toMatchObject({ installed: true, current: false, unitVersion: null });
    expect(status.needsAction).toBe(true);
  });

  it("is quiet when unit, supervisor and linger are all in place", () => {
    const f = fakeDeps();
    f.put(UNIT, currentUnit);
    f.put(SUPERVISOR, "[Unit]\n");
    f.put("/var/lib/systemd/linger/u", "");
    const status = new DaemonServiceInstaller({
      froggHome: FROGG_HOME,
      cliLauncher: "/x/frogg",
      deps: f.deps,
    }).status();
    expect(status.daemon.current).toBe(true);
    expect(status.linger).toBe(true);
    expect(status.needsAction).toBe(false);
  });

  it("explains why it cannot install without a CLI launcher", () => {
    const { deps } = fakeDeps();
    const status = new DaemonServiceInstaller({
      froggHome: FROGG_HOME,
      cliLauncher: null,
      deps,
    }).status();
    expect(status.canInstall).toBe(false);
    expect(status.reason).toContain("install-service");
  });

  it("refuses on Windows and for desktop-managed daemons", () => {
    const win = fakeDeps({ platform: "win32" });
    expect(
      new DaemonServiceInstaller({
        froggHome: FROGG_HOME,
        cliLauncher: "x",
        deps: win.deps,
      }).status().canInstall,
    ).toBe(false);
    const desktop = fakeDeps();
    expect(
      new DaemonServiceInstaller({
        froggHome: FROGG_HOME,
        cliLauncher: "x",
        desktopManaged: true,
        deps: desktop.deps,
      }).prepare().accepted,
    ).toBe(false);
  });
});

describe("DaemonServiceInstaller install hand-off", () => {
  it("hands off to a transient systemd unit when inside the service", () => {
    const f = fakeDeps();
    const s = new DaemonServiceInstaller({
      froggHome: FROGG_HOME,
      cliLauncher: "/x/frogg",
      deps: f.deps,
    });
    expect(s.prepare()).toEqual({ accepted: true, restarting: true, error: null });
    s.handOff();
    expect(f.spawned).toHaveLength(1);
    const [call] = f.spawned;
    expect(call.program).toBe("systemd-run");
    expect(call.args).toContain("--user");
    expect(call.args.some((a) => a.startsWith(`--unit=${brand.id}-service-install-`))).toBe(true);
    const script = call.args[call.args.indexOf("-c") + 1];
    expect(script).toContain("daemon install-service --json");
    expect(script).not.toContain("daemon stop");
    // No duplicate --setenv keys (systemd-run rejects them).
    const keys = call.args.filter((a) => a.startsWith("--setenv=")).map((a) => a.split("=")[1]);
    expect(new Set(keys).size).toBe(keys.length);
    expect(s.status().installing).toBe(true);
    expect(s.prepare().accepted).toBe(false);
  });

  it("stops the foreground daemon first when not under the service", () => {
    const f = fakeDeps({ insideUnit: () => false });
    const s = new DaemonServiceInstaller({
      froggHome: FROGG_HOME,
      cliLauncher: "/x/frogg",
      deps: f.deps,
    });
    s.handOff();
    expect(f.spawned[0].program).toBe("/bin/sh");
    expect(f.spawned[0].args[1]).toMatch(/daemon stop.*daemon install-service/);
    // Restarts the stopped daemon when the install fails.
    expect(f.spawned[0].args[1]).toMatch(/daemon install-service[^;]*\|\| "\$0" daemon start/);
  });

  it("shows no last result while the run has only truncated the file", () => {
    const f = fakeDeps();
    const s = new DaemonServiceInstaller({
      froggHome: FROGG_HOME,
      cliLauncher: "/x/frogg",
      deps: f.deps,
    });
    s.handOff();
    f.tick(1000);
    f.put(RESULT, "");
    expect(s.status().lastInstall).toBeNull();
    expect(s.status().installing).toBe(true);
  });

  it("reads the result back after the restart", () => {
    const f = fakeDeps();
    const s = new DaemonServiceInstaller({
      froggHome: FROGG_HOME,
      cliLauncher: "/x/frogg",
      deps: f.deps,
    });
    s.handOff();
    f.tick(5000);
    f.put(RESULT, JSON.stringify({ action: "failed", message: "systemctl exited with 1" }));
    const status = s.status();
    expect(status.installing).toBe(false);
    expect(status.lastInstall).toMatchObject({ ok: false, message: "systemctl exited with 1" });
    expect(f.files.has(STARTED)).toBe(true);
  });
});

describe("helpers", () => {
  it("reads the unit stamp", () => {
    expect(readUnitVersion(currentUnit)).toBe(SERVICE_UNIT_VERSION);
    expect(readUnitVersion("[Unit]\n")).toBeNull();
  });

  it("parses CLI JSON success, nested data and errors", () => {
    expect(parseInstallResult('{"action":"installed","message":"ok"}')).toEqual({
      ok: true,
      message: "ok",
    });
    expect(parseInstallResult('noise\n{"data":{"action":"installed","message":"m"}}')).toEqual({
      ok: true,
      message: "m",
    });
    expect(parseInstallResult('{"error":{"code":"X","message":"boom"}}')).toEqual({
      ok: false,
      message: "boom",
    });
    expect(parseInstallResult("").ok).toBe(false);
  });
});

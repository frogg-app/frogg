import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, test } from "vitest";
import { applyUpdate } from "./apply.js";
import {
  listInstalledVersions,
  readCurrentVersion,
  readLastUpdate,
  readPreviousVersion,
  setCurrentVersion,
} from "./layout.js";
import { installFakeVersion } from "./layout.test.js";
import type { ServiceManager } from "./service.js";
import { waitForDaemonVersion } from "./verify.js";

const dirs: string[] = [];
function makeInstallDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-self-update-apply-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

/**
 * A service manager whose "daemon" reports whichever version `current` points
 * at, except for versions listed as broken, which never come up.
 */
function fakeService(installDir: string, broken: string[]) {
  const restarts: string[] = [];
  const service: ServiceManager = {
    kind: "unmanaged",
    async restart() {
      restarts.push(readCurrentVersion(installDir) ?? "none");
    },
    async isRunning() {
      return !broken.includes(readCurrentVersion(installDir) ?? "");
    },
  };
  const probe = async () => {
    const version = readCurrentVersion(installDir) ?? "";
    if (broken.includes(version)) throw new Error("connection refused");
    return { version, healthy: true };
  };
  return { service, probe, restarts };
}

const immediate = async () => {};

describe("applyUpdate", () => {
  test("applies a healthy version and retains older execution code", async () => {
    const installDir = makeInstallDir();
    for (const version of ["0.1.10", "0.1.11", "0.1.12", "0.1.13", "0.1.14"]) {
      installFakeVersion(installDir, version);
    }
    setCurrentVersion(installDir, "0.1.13");
    const fake = fakeService(installDir, []);
    const log: string[] = [];

    const outcome = await applyUpdate(
      {
        installDir,
        version: "0.1.14",
        previous: "0.1.13",
        httpBase: "http://127.0.0.1:1",
        verifyTimeoutMs: 3000,
      },
      {
        service: fake.service,
        probe: fake.probe,
        log: (line) => log.push(line),
        sleep: immediate,
      },
    );

    expect(outcome).toMatchObject({
      from: "0.1.13",
      to: "0.1.14",
      status: "applied",
      reason: null,
    });
    expect(readCurrentVersion(installDir)).toBe("0.1.14");
    expect(readPreviousVersion(installDir)).toBe("0.1.13");
    expect(fake.restarts).toEqual(["0.1.14"]);
    expect(readLastUpdate(installDir)?.status).toBe("applied");
    expect(listInstalledVersions(installDir)).toEqual([
      "0.1.14",
      "0.1.13",
      "0.1.12",
      "0.1.11",
      "0.1.10",
    ]);
    expect(log.some((line) => line.includes("retained installed versions"))).toBe(true);
  });

  test("rolls back to previous when the new daemon never becomes healthy", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "0.1.13");
    installFakeVersion(installDir, "0.1.14");
    setCurrentVersion(installDir, "0.1.13");
    const fake = fakeService(installDir, ["0.1.14"]);

    const outcome = await applyUpdate(
      {
        installDir,
        version: "0.1.14",
        previous: "0.1.13",
        httpBase: "http://127.0.0.1:1",
        verifyTimeoutMs: 2000,
      },
      {
        service: fake.service,
        probe: fake.probe,
        log: () => {},
        sleep: immediate,
      },
    );

    expect(outcome.status).toBe("rolled_back");
    expect(outcome.reason).toMatch(/not running|timed out/);
    expect(readCurrentVersion(installDir)).toBe("0.1.13");
    expect(fake.restarts).toEqual(["0.1.14", "0.1.13"]);
    expect(readLastUpdate(installDir)).toMatchObject({
      from: "0.1.13",
      to: "0.1.14",
      status: "rolled_back",
    });
    // Both versions stay on disk: the failed one for inspection, previous for the next attempt.
    expect(listInstalledVersions(installDir)).toEqual(["0.1.14", "0.1.13"]);
  });

  test("reports failed when the rollback target is also unhealthy or missing", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "0.1.13");
    installFakeVersion(installDir, "0.1.14");
    setCurrentVersion(installDir, "0.1.13");
    const fake = fakeService(installDir, ["0.1.13", "0.1.14"]);
    const outcome = await applyUpdate(
      {
        installDir,
        version: "0.1.14",
        previous: "0.1.13",
        httpBase: "http://127.0.0.1:1",
        verifyTimeoutMs: 1500,
      },
      {
        service: fake.service,
        probe: fake.probe,
        log: () => {},
        sleep: immediate,
      },
    );
    expect(outcome.status).toBe("failed");
    expect(outcome.reason).toMatch(/rollback to 0.1.13 also failed/);

    const lonely = makeInstallDir();
    installFakeVersion(lonely, "0.1.14");
    const lonelyFake = fakeService(lonely, ["0.1.14"]);
    const noPrevious = await applyUpdate(
      {
        installDir: lonely,
        version: "0.1.14",
        previous: null,
        httpBase: "http://127.0.0.1:1",
        verifyTimeoutMs: 1500,
      },
      {
        service: lonelyFake.service,
        probe: lonelyFake.probe,
        log: () => {},
        sleep: immediate,
      },
    );
    expect(noPrevious.status).toBe("failed");
    expect(noPrevious.reason).toMatch(/no previous version/);
  });

  test("a legacy daemon holding the port is retired, not blamed on the bundle (1.5.6 -> 1.5.7 incident)", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "1.5.6");
    installFakeVersion(installDir, "1.5.7");
    setCurrentVersion(installDir, "1.5.6");
    // The pre-rename FDE service grabs 0.0.0.0:9999 on every restart until it is retired.
    let legacyActive = true;
    const retireCalls: Array<{ force?: boolean }> = [];
    const restarts: string[] = [];
    const service: ServiceManager = {
      kind: "systemd",
      async restart() {
        restarts.push(readCurrentVersion(installDir) ?? "none");
      },
      async isRunning() {
        return true;
      },
      async retireConflictingServices(options) {
        retireCalls.push(options ?? {});
        if (!options?.force || !legacyActive) return [];
        legacyActive = false;
        return ["fde-daemon.service"];
      },
    };
    const probe = async () =>
      legacyActive
        ? {
            version: "0.6.13",
            healthy: false,
            foreign: { product: "fde", brand: "fde" },
          }
        : { version: readCurrentVersion(installDir) ?? "", healthy: true };

    const outcome = await applyUpdate(
      {
        installDir,
        version: "1.5.7",
        previous: "1.5.6",
        httpBase: "http://127.0.0.1:9999",
        verifyTimeoutMs: 90_000,
      },
      { service, probe, log: () => {}, sleep: immediate },
    );

    expect(outcome.status).toBe("applied");
    expect(readCurrentVersion(installDir)).toBe("1.5.7");
    expect(restarts).toEqual(["1.5.7", "1.5.7"]);
    expect(retireCalls).toEqual([{ force: false }, { force: true }]);
  });

  test("restores the known-good version without a verify wait when a foreign daemon keeps the port", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "1.5.6");
    installFakeVersion(installDir, "1.5.7");
    setCurrentVersion(installDir, "1.5.6");
    const restarts: string[] = [];
    const service: ServiceManager = {
      kind: "unmanaged",
      async restart() {
        restarts.push(readCurrentVersion(installDir) ?? "none");
      },
      async isRunning() {
        return true;
      },
    };
    let clock = 0;
    const outcome = await applyUpdate(
      {
        installDir,
        version: "1.5.7",
        previous: "1.5.6",
        httpBase: "http://127.0.0.1:9999",
        verifyTimeoutMs: 90_000,
      },
      {
        service,
        probe: async () => ({
          version: "0.6.13",
          healthy: false,
          foreign: { product: "fde", brand: "fde" },
        }),
        log: () => {},
        sleep: async () => {
          clock += 1000;
        },
      },
    );
    expect(outcome.status).toBe("failed");
    expect(outcome.reason).toMatch(/another daemon \(fde 0\.6\.13\)/);
    expect(outcome.reason).toMatch(/restored 1\.5\.6 without verifying it/);
    expect(outcome.reason).not.toMatch(/rollback to 1\.5\.6 also failed/);
    // The unverified bundle must not stay `current`: if it were broken, the
    // host would be stranded on it once the other daemon lets the port go.
    expect(readCurrentVersion(installDir)).toBe("1.5.6");
    // One restart into the new version, one back into the known-good one, and
    // no 90s rollback verify against a port neither can win.
    expect(restarts).toEqual(["1.5.7", "1.5.6"]);
  });

  test("a broken bundle behind a retired legacy daemon still rolls back", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "1.5.6");
    installFakeVersion(installDir, "1.5.7");
    setCurrentVersion(installDir, "1.5.6");
    let legacyActive = true;
    const restarts: string[] = [];
    const service: ServiceManager = {
      kind: "systemd",
      async restart() {
        restarts.push(readCurrentVersion(installDir) ?? "none");
      },
      async isRunning() {
        return readCurrentVersion(installDir) !== "1.5.7";
      },
      async retireConflictingServices(options) {
        if (!options?.force || !legacyActive) return [];
        legacyActive = false;
        return ["fde-daemon.service"];
      },
    };
    const probe = async () => {
      if (legacyActive) {
        return {
          version: "0.6.13",
          healthy: false,
          foreign: { product: "fde", brand: "fde" },
        };
      }
      const version = readCurrentVersion(installDir) ?? "";
      if (version === "1.5.7") throw new Error("connection refused");
      return { version, healthy: true };
    };

    const outcome = await applyUpdate(
      {
        installDir,
        version: "1.5.7",
        previous: "1.5.6",
        httpBase: "http://127.0.0.1:9999",
        verifyTimeoutMs: 3000,
      },
      { service, probe, log: () => {}, sleep: immediate },
    );

    expect(outcome.status).toBe("rolled_back");
    expect(readCurrentVersion(installDir)).toBe("1.5.6");
    expect(restarts).toEqual(["1.5.7", "1.5.7", "1.5.6"]);
  });

  test("is safe to re-run once the version is already current", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "0.1.13");
    installFakeVersion(installDir, "0.1.14");
    setCurrentVersion(installDir, "0.1.14");
    const fake = fakeService(installDir, []);
    const outcome = await applyUpdate(
      { installDir, version: "0.1.14", previous: "0.1.13", httpBase: null },
      {
        service: fake.service,
        probe: fake.probe,
        log: () => {},
        sleep: immediate,
      },
    );
    expect(outcome.status).toBe("applied");
    expect(readPreviousVersion(installDir)).toBeNull();
    expect(readCurrentVersion(installDir)).toBe("0.1.14");
  });
});

describe("waitForDaemonVersion", () => {
  test("succeeds once identity and health agree, and gives up early when the process dies", async () => {
    let calls = 0;
    const probe = async () => {
      calls += 1;
      return { version: calls >= 3 ? "0.1.14" : "0.1.13", healthy: true };
    };
    let clock = 0;
    const ok = await waitForDaemonVersion(
      {
        httpBase: "http://x",
        expectedVersion: "0.1.14",
        timeoutMs: 90_000,
        sleep: async () => {
          clock += 1000;
        },
        now: () => clock,
      },
      probe,
    );
    expect(ok).toMatchObject({ ok: true });

    clock = 0;
    const dead = await waitForDaemonVersion(
      {
        httpBase: "http://x",
        expectedVersion: "0.1.14",
        timeoutMs: 90_000,
        isRunning: async () => false,
        sleep: async () => {
          clock += 1000;
        },
        now: () => clock,
      },
      async () => {
        throw new Error("ECONNREFUSED");
      },
    );
    expect(dead).toMatchObject({ ok: false });
    expect((dead as { reason: string }).reason).toMatch(/not running/);
    expect(clock).toBeLessThan(90_000);
  });
});

describe("verification follows the restarted daemon's address (#241)", () => {
  function service(installDir: string, broken: string[], restartedListen: string | null) {
    const restarts: string[] = [];
    const manager: ServiceManager = {
      kind: "systemd",
      async restart() {
        restarts.push(readCurrentVersion(installDir) ?? "none");
      },
      isRunning: async () => true,
      restartedListen: () => restartedListen,
    };
    return { manager, restarts };
  }
  function probeAt(installDir: string, liveBase: string, broken: string[], seen: string[]) {
    return async (httpBase: string) => {
      seen.push(httpBase);
      const version = readCurrentVersion(installDir) ?? "";
      if (httpBase !== liveBase || broken.includes(version)) throw new Error("fetch failed");
      return { version, healthy: true };
    };
  }

  test("probes the service's address, not the pre-update daemon's", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "1.0.0");
    installFakeVersion(installDir, "1.1.0");
    setCurrentVersion(installDir, "1.0.0");
    const seen: string[] = [];
    const fake = service(installDir, [], "127.0.0.1:41649");
    const outcome = await applyUpdate(
      {
        installDir,
        version: "1.1.0",
        previous: "1.0.0",
        httpBase: "http://127.0.0.1:9969",
        verifyTimeoutMs: 3000,
      },
      {
        service: fake.manager,
        probe: probeAt(installDir, "http://127.0.0.1:41649", [], seen),
        log: () => {},
        sleep: immediate,
      },
    );
    expect(outcome.status).toBe("applied");
    expect(new Set(seen)).toEqual(new Set(["http://127.0.0.1:41649"]));
  });

  test("the daemon's self-reported address wins, for the update and the rollback", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "1.0.0");
    installFakeVersion(installDir, "1.1.0");
    setCurrentVersion(installDir, "1.0.0");
    const seen: string[] = [];
    // The unit file drifted: it claims 41649, the daemon really bound 9969.
    const fake = service(installDir, ["1.1.0"], "127.0.0.1:41649");
    let now = 0;
    const outcome = await applyUpdate(
      {
        installDir,
        version: "1.1.0",
        previous: "1.0.0",
        httpBase: "http://127.0.0.1:1",
        verifyTimeoutMs: 3000,
      },
      {
        service: fake.manager,
        reportedListen: () => "0.0.0.0:9969",
        probe: probeAt(installDir, "http://127.0.0.1:9969", ["1.1.0"], seen),
        log: () => {},
        sleep: async (ms) => {
          now += ms;
        },
        now: () => new Date(now),
      },
    );
    expect(outcome.status).toBe("rolled_back");
    expect(fake.restarts).toEqual(["1.1.0", "1.0.0"]);
    expect(new Set(seen)).toEqual(new Set(["http://127.0.0.1:9969"]));
  });

  test("a unix socket listen without a reported TCP address is not probed", async () => {
    const installDir = makeInstallDir();
    installFakeVersion(installDir, "1.0.0");
    installFakeVersion(installDir, "1.1.0");
    setCurrentVersion(installDir, "1.0.0");
    const seen: string[] = [];
    const fake = service(installDir, [], "unix:///run/frogg.sock");
    const outcome = await applyUpdate(
      { installDir, version: "1.1.0", previous: "1.0.0", httpBase: null },
      {
        service: fake.manager,
        probe: probeAt(installDir, "", [], seen),
        log: () => {},
        sleep: immediate,
      },
    );
    expect(outcome.status).toBe("applied");
    expect(seen).toEqual([]);
  });
});

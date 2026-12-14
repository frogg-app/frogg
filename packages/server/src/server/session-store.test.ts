import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os, { hostname } from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";

// The beta channel of a branded build.
vi.mock("@frogg/branding", async () => {
  const { resolveBrandManifest } = await import("@frogg/branding/schema");
  return {
    brand: resolveBrandManifest(
      {
        schemaVersion: 1,
        id: "acme",
        name: "Acme",
        applicationId: "com.acme.studio",
        daemonPort: 10099,
        assets: { icon: "icon.png" },
      },
      { channel: "beta" },
    ),
  };
});

const {
  SESSION_STORE_SCHEMA_VERSION,
  SessionStoreError,
  acquireSessionStoreLock,
  openSessionStore,
  readSessionStoreStamp,
  writeMigrationPendingMarker,
} = await import("./session-store.js");
const { resolveMigrationHomes, ChannelMigrationError } =
  await import("./channel-migration/homes.js");

let userHome: string;
let home: string;
const children: ChildProcess[] = [];

beforeEach(() => {
  userHome = mkdtempSync(path.join(os.tmpdir(), "session-store-"));
  vi.spyOn(os, "homedir").mockReturnValue(userHome);
  home = path.join(userHome, ".acme-beta");
  mkdirSync(home, { recursive: true });
});

afterEach(() => {
  vi.restoreAllMocks();
  for (const child of children.splice(0)) child.kill("SIGKILL");
  rmSync(userHome, { recursive: true, force: true });
});

/** A live process that is not this one, to stand in for another daemon. */
function liveOtherPid(): number {
  const child = spawn(process.execPath, ["-e", "setTimeout(() => {}, 60000)"], { stdio: "ignore" });
  children.push(child);
  return child.pid as number;
}

function open(ownerPid = process.pid) {
  return openSessionStore({ froggHome: home, ownerPid, daemonVersion: "9.9.9" });
}

describe("openSessionStore", () => {
  test("claims, stamps and releases the home's store", () => {
    const handle = open();
    const lock = JSON.parse(readFileSync(path.join(home, "store.lock"), "utf8"));
    expect(lock).toMatchObject({ pid: process.pid, home, product: "Acme Beta", purpose: "daemon" });
    expect(readSessionStoreStamp(home)).toMatchObject({
      schemaVersion: SESSION_STORE_SCHEMA_VERSION,
      lastOpenedBy: { product: "Acme Beta", version: "9.9.9", home },
    });
    handle.release();
    expect(existsSync(path.join(home, "store.lock"))).toBe(false);
  });

  test("refuses while a live migration holds the store, naming it", () => {
    const pid = liveOtherPid();
    writeFileSync(
      path.join(home, "store.lock"),
      JSON.stringify({
        product: "Acme",
        channel: "stable",
        pid,
        startedAt: "then",
        hostname: hostname(),
        home: path.join(userHome, ".acme"),
        purpose: "migration",
      }),
    );
    expect(() => open()).toThrow(new RegExp(`session migration \\(PID ${pid}`));
  });

  function writeLock(fields: Record<string, unknown>): void {
    writeFileSync(
      path.join(home, "store.lock"),
      JSON.stringify({
        product: "Acme Beta",
        channel: "beta",
        startedAt: "before the reboot",
        hostname: hostname(),
        home,
        ...fields,
      }),
    );
  }

  test("reclaims a daemon's lock whose PID now belongs to an unrelated live process", () => {
    // The PID lock the supervisor took first already proved no other daemon runs here.
    writeLock({ pid: liveOtherPid(), purpose: "daemon" });
    const log = vi.fn();
    openSessionStore({ froggHome: home, daemonVersion: "9.9.9", log }).release();
    expect(log).toHaveBeenCalledWith(expect.stringContaining("Reclaiming"));
  });

  test("reclaims a daemon's lock from a renamed host, and one written before locks had a purpose", () => {
    writeLock({ pid: liveOtherPid(), hostname: "old-hostname", purpose: "daemon" });
    open().release();
    writeLock({ pid: liveOtherPid() });
    open().release();
  });

  test("still refuses a live migration's lock held by that same unrelated-looking PID", () => {
    const pid = liveOtherPid();
    writeLock({ pid, purpose: "migration" });
    expect(() => open()).toThrow(new RegExp(`session migration \\(PID ${pid}`));
  });

  test("reclaims a lock whose process is gone", () => {
    writeFileSync(
      path.join(home, "store.lock"),
      JSON.stringify({
        product: "Acme",
        channel: "stable",
        pid: 999999,
        startedAt: "then",
        hostname: hostname(),
        home,
      }),
    );
    const log = vi.fn();
    openSessionStore({ froggHome: home, daemonVersion: "9.9.9", log }).release();
    expect(log).toHaveBeenCalledWith(expect.stringContaining("Reclaiming"));
  });

  test("refuses a store stamped by a newer schema", () => {
    writeFileSync(
      path.join(home, "store.json"),
      JSON.stringify({
        schemaVersion: SESSION_STORE_SCHEMA_VERSION + 1,
        lastOpenedBy: { product: "Acme", version: "10.0.0", home, at: "now" },
      }),
    );
    expect(() => open()).toThrow(/has schema v2 \(last opened by Acme 10\.0\.0\)/);
    expect(existsSync(path.join(home, "store.lock"))).toBe(false);
  });

  test("refuses an unreadable stamp", () => {
    writeFileSync(path.join(home, "store.json"), "{nope");
    expect(() => open()).toThrow(SessionStoreError);
  });

  test("refuses to start while a migration is unfinished", () => {
    writeMigrationPendingMarker(home, {
      migrationId: "mig_1",
      journal: "/j",
      cliName: "acme-beta",
    });
    expect(() => open()).toThrow(/acme-beta migrate --recover/);
  });
});

describe.runIf(process.platform === "linux")("boot id (Linux)", () => {
  const bootId = (): string => readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim();
  const migrationLock = (pid: number, boot: string) =>
    writeFileSync(
      path.join(home, "store.lock"),
      JSON.stringify({
        product: "Acme",
        channel: "stable",
        pid,
        startedAt: "then",
        hostname: hostname(),
        home: path.join(userHome, ".acme"),
        purpose: "migration",
        bootId: boot,
      }),
    );

  test("a migration lock from an earlier boot is reclaimed, by a migration (--recover) and a daemon", () => {
    migrationLock(liveOtherPid(), "an-earlier-boot");
    acquireSessionStoreLock({ home, ownerPid: process.pid, purpose: "migration" });
    expect(JSON.parse(readFileSync(path.join(home, "store.lock"), "utf8"))).toMatchObject({
      pid: process.pid,
      purpose: "migration",
      bootId: bootId(),
    });
    migrationLock(liveOtherPid(), "an-earlier-boot");
    open().release();
  });

  test("a migration lock from this boot with a live owner is still refused", () => {
    const pid = liveOtherPid();
    migrationLock(pid, bootId());
    expect(() =>
      acquireSessionStoreLock({ home, ownerPid: process.pid, purpose: "migration" }),
    ).toThrow(new RegExp(`PID ${pid}`));
    expect(() => open()).toThrow(new RegExp(`PID ${pid}`));
  });

  test("a daemon pid file from an earlier boot does not keep a migration out", () => {
    writeFileSync(
      path.join(home, "frogg.pid"),
      JSON.stringify({ pid: liveOtherPid(), bootId: "an-earlier-boot" }),
    );
    acquireSessionStoreLock({ home, ownerPid: process.pid, purpose: "migration" });
  });
});

describe("acquireSessionStoreLock for a migration", () => {
  test("refuses while a daemon's pid file in the home is live", () => {
    const pid = liveOtherPid();
    writeFileSync(path.join(home, "frogg.pid"), JSON.stringify({ pid }));
    expect(() =>
      acquireSessionStoreLock({ home, ownerPid: process.pid, purpose: "migration" }),
    ).toThrow(new RegExp(`PID ${pid}, frogg\\.pid`));
  });

  test("refuses while the execution service still runs", () => {
    const pid = liveOtherPid();
    mkdirSync(path.join(home, "execution-service"));
    writeFileSync(path.join(home, "execution-service", "frogg.pid"), JSON.stringify({ pid }));
    expect(() =>
      acquireSessionStoreLock({ home, ownerPid: process.pid, purpose: "migration" }),
    ).toThrow(/execution-service/);
  });
});

describe("resolveMigrationHomes", () => {
  test("imports from the other channel's default home into this one's", () => {
    expect(resolveMigrationHomes({ from: "stable", env: {} })).toMatchObject({
      source: { channel: "stable", home: path.join(userHome, ".acme") },
      destination: { channel: "beta", home },
    });
  });

  test("refuses the wrong direction", () => {
    expect(() => resolveMigrationHomes({ from: "beta", env: {} })).toThrow(/stable channel only/);
  });

  test("refuses a CLI running on a custom home", () => {
    const env = { ACME_BETA_HOME: path.join(userHome, "dev-home") };
    expect(() => resolveMigrationHomes({ from: "stable", env })).toThrow(ChannelMigrationError);
  });
});

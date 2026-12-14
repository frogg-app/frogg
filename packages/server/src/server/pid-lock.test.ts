import { brand } from "@frogg/branding";
import { readFileSync } from "node:fs";
import { mkdtemp, open, rm, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, test } from "vitest";

import {
  acquirePidLock,
  getPidLockInfo,
  isLocked,
  PidLockError,
  refreshPidLock,
  releasePidLock,
  updatePidLock,
} from "./pid-lock.js";

describe("pid-lock ownership", () => {
  test("writes and releases lock for explicit owner pid", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-owner-"));
    const ownerPid = process.pid + 10_000;

    try {
      await (
        acquirePidLock as unknown as (
          home: string,
          sockPath: string | null,
          options: { ownerPid: number },
        ) => Promise<void>
      )(froggHome, null, { ownerPid });

      const lock = await getPidLockInfo(froggHome);
      expect(lock?.pid).toBe(ownerPid);
      expect(lock?.listen).toBeNull();
      expect(lock?.heartbeat).toBe(true);

      await (
        updatePidLock as unknown as (
          home: string,
          patch: { listen: string },
          options: { ownerPid: number },
        ) => Promise<void>
      )(froggHome, { listen: "127.0.0.1:9999" }, { ownerPid });

      const updatedLock = await getPidLockInfo(froggHome);
      expect(updatedLock?.listen).toBe("127.0.0.1:9999");

      await (
        releasePidLock as unknown as (home: string, options: { ownerPid: number }) => Promise<void>
      )(froggHome, { ownerPid: ownerPid + 1 });
      const lockAfterWrongOwnerRelease = await getPidLockInfo(froggHome);
      expect(lockAfterWrongOwnerRelease?.pid).toBe(ownerPid);

      await (
        releasePidLock as unknown as (home: string, options: { ownerPid: number }) => Promise<void>
      )(froggHome, { ownerPid });
      const lockAfterOwnerRelease = await getPidLockInfo(froggHome);
      expect(lockAfterOwnerRelease).toBeNull();
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test.each([
    ["empty", ""],
    ["corrupt", "{not json"],
  ])("reclaims an %s lock file left by a crash mid-write", async (_label, content) => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-unreadable-"));
    try {
      await writeFile(join(froggHome, "frogg.pid"), content);
      await acquirePidLock(froggHome, null);
      expect((await getPidLockInfo(froggHome))?.pid).toBe(process.pid);
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test("names the holder when a second daemon loses the race", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-race-"));
    try {
      const results = await Promise.allSettled([
        acquirePidLock(froggHome, null, { ownerPid: process.pid }),
        acquirePidLock(froggHome, null, { ownerPid: process.ppid }),
      ]);
      const rejected = results.filter((r) => r.status === "rejected");
      expect(results.filter((r) => r.status === "fulfilled")).toHaveLength(1);
      expect(rejected).toHaveLength(1);
      const reason = (rejected[0] as PromiseRejectedResult).reason;
      expect(reason).toBeInstanceOf(PidLockError);
      expect(reason.existingLock?.pid).toBe((await getPidLockInfo(froggHome))?.pid);
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  const bootId = (): string => readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim();

  test.runIf(process.platform === "linux")(
    "reclaims a lock from an earlier boot whose PID now belongs to another process",
    async () => {
      const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-earlier-boot-"));
      try {
        // process.pid is alive, as a reused PID would be after a reboot.
        await writeFile(
          join(froggHome, "frogg.pid"),
          JSON.stringify({
            pid: process.pid,
            startedAt: "2026-01-01T00:00:00.000Z",
            hostname: "any",
            uid: 0,
            listen: null,
            heartbeat: true,
            bootId: "an-earlier-boot",
          }),
        );
        await expect(isLocked(froggHome)).resolves.toMatchObject({ locked: false });
        await acquirePidLock(froggHome, null, { ownerPid: process.pid + 10_000 });
        const lock = await getPidLockInfo(froggHome);
        expect(lock).toMatchObject({ pid: process.pid + 10_000, bootId: bootId() });
      } finally {
        await rm(froggHome, { recursive: true, force: true });
      }
    },
  );

  test.runIf(process.platform === "linux")(
    "keeps a lock from this boot whose PID is alive",
    async () => {
      const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-same-boot-"));
      try {
        await writeFile(
          join(froggHome, "frogg.pid"),
          JSON.stringify({
            pid: process.pid,
            startedAt: "2026-01-01T00:00:00.000Z",
            hostname: "any",
            uid: 0,
            listen: null,
            heartbeat: true,
            bootId: bootId(),
          }),
        );
        await expect(
          acquirePidLock(froggHome, null, { ownerPid: process.pid + 10_000 }),
        ).rejects.toThrow(`Another ${brand.name} daemon is already running`);
      } finally {
        await rm(froggHome, { recursive: true, force: true });
      }
    },
  );

  test("keeps a stale heartbeat lock when the recorded pid is alive without a reachability check", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-stale-heartbeat-"));
    const replacementOwnerPid = process.pid + 10_000;

    try {
      const pidPath = join(froggHome, "frogg.pid");
      await writeFile(
        pidPath,
        JSON.stringify({
          pid: process.pid,
          startedAt: "2026-01-01T00:00:00.000Z",
          hostname: "old-host",
          uid: process.getuid?.() ?? 0,
          listen: "127.0.0.1:9999",
          desktopManaged: true,
          heartbeat: true,
        }),
      );
      const staleTime = new Date(Date.now() - 10 * 60_000);
      await utimes(pidPath, staleTime, staleTime);

      await expect(isLocked(froggHome)).resolves.toMatchObject({ locked: true });
      await expect(
        acquirePidLock(froggHome, null, { ownerPid: replacementOwnerPid }),
      ).rejects.toThrow(`Another ${brand.name} daemon is already running`);

      const lock = await getPidLockInfo(froggHome);
      expect(lock?.pid).toBe(process.pid);
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test("reclaims a stale desktop heartbeat lock after desktop confirms the daemon is unreachable", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-stale-desktop-heartbeat-"));
    const replacementOwnerPid = process.pid + 10_000;

    try {
      const pidPath = join(froggHome, "frogg.pid");
      await writeFile(
        pidPath,
        JSON.stringify({
          pid: process.pid,
          startedAt: "2026-01-01T00:00:00.000Z",
          hostname: "old-host",
          uid: process.getuid?.() ?? 0,
          listen: "127.0.0.1:9999",
          desktopManaged: true,
          heartbeat: true,
        }),
      );
      const staleTime = new Date(Date.now() - 10 * 60_000);
      await utimes(pidPath, staleTime, staleTime);

      await acquirePidLock(froggHome, null, {
        ownerPid: replacementOwnerPid,
        reclaimStaleDesktopLock: true,
      });

      const lock = await getPidLockInfo(froggHome);
      expect(lock?.pid).toBe(replacementOwnerPid);
      expect(lock?.listen).toBeNull();
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test("keeps a stale live lock written by a pre-heartbeat daemon", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-legacy-live-"));
    const pidPath = join(froggHome, "frogg.pid");

    try {
      await writeFile(
        pidPath,
        JSON.stringify({
          pid: process.pid,
          startedAt: "2026-01-01T00:00:00.000Z",
          hostname: "old-host",
          uid: process.getuid?.() ?? 0,
          listen: "127.0.0.1:9999",
          desktopManaged: true,
        }),
      );
      const staleTime = new Date(Date.now() - 10 * 60_000);
      await utimes(pidPath, staleTime, staleTime);

      await expect(
        acquirePidLock(froggHome, null, { ownerPid: process.pid + 10_000 }),
      ).rejects.toThrow(`Another ${brand.name} daemon is already running`);

      const lock = await getPidLockInfo(froggHome);
      expect(lock?.pid).toBe(process.pid);
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test("reclaims a stale legacy desktop lock after desktop confirms the daemon is unreachable", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-legacy-desktop-"));
    const replacementOwnerPid = process.pid + 10_000;
    const pidPath = join(froggHome, "frogg.pid");

    try {
      await writeFile(
        pidPath,
        JSON.stringify({
          pid: process.pid,
          startedAt: "2026-01-01T00:00:00.000Z",
          hostname: "old-host",
          uid: process.getuid?.() ?? 0,
          listen: "127.0.0.1:9999",
          desktopManaged: true,
        }),
      );
      const staleTime = new Date(Date.now() - 10 * 60_000);
      await utimes(pidPath, staleTime, staleTime);

      await acquirePidLock(froggHome, null, {
        ownerPid: replacementOwnerPid,
        reclaimStaleDesktopLock: true,
      });

      const lock = await getPidLockInfo(froggHome);
      expect(lock?.pid).toBe(replacementOwnerPid);
      expect(lock?.heartbeat).toBe(true);
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test("rejects a heartbeat refresh after another supervisor takes ownership", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-refresh-owner-"));

    try {
      await acquirePidLock(froggHome, null, { ownerPid: process.pid + 10_000 });

      await expect(refreshPidLock(froggHome, { ownerPid: process.pid })).rejects.toBeInstanceOf(
        PidLockError,
      );
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test("retries a heartbeat refresh while its owner is rewriting the lock", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-refresh-rewrite-"));
    const pidPath = join(froggHome, "frogg.pid");

    try {
      await acquirePidLock(froggHome, null, { ownerPid: process.pid });
      const lock = await getPidLockInfo(froggHome);
      expect(lock).not.toBeNull();

      const rewriteHandle = await open(pidPath, "r+");
      await rewriteHandle.truncate(0);

      const refresh = refreshPidLock(froggHome, { ownerPid: process.pid });
      await new Promise((resolve) => setTimeout(resolve, 250));
      await rewriteHandle.writeFile(JSON.stringify(lock));
      await rewriteHandle.close();

      await expect(refresh).resolves.toBeUndefined();
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });

  test("keeps a fresh lock when the recorded pid is alive", async () => {
    const froggHome = await mkdtemp(join(tmpdir(), "frogg-pid-lock-fresh-heartbeat-"));

    try {
      await writeFile(
        join(froggHome, "frogg.pid"),
        JSON.stringify({
          pid: process.pid,
          startedAt: new Date().toISOString(),
          hostname: "current-host",
          uid: process.getuid?.() ?? 0,
          listen: "127.0.0.1:9999",
          desktopManaged: true,
          heartbeat: true,
        }),
      );

      await expect(
        acquirePidLock(froggHome, null, { ownerPid: process.pid + 10_000 }),
      ).rejects.toThrow(`Another ${brand.name} daemon is already running`);

      const lock = await getPidLockInfo(froggHome);
      expect(lock?.pid).toBe(process.pid);
      expect(lock?.listen).toBe("127.0.0.1:9999");
    } finally {
      await rm(froggHome, { recursive: true, force: true });
    }
  });
});

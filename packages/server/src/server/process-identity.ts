import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { hostname } from "node:os";

/**
 * What a lock records about its owner beyond the PID, so a PID that a reboot (or a crash) handed
 * to an unrelated process can be told apart from the owner still running:
 *
 * - Linux (WSL included): the kernel's boot id, which is new on every boot.
 * - macOS: the owner process's start time from `ps`. `kern.boottime` is not used: the kernel
 *   adjusts it when the system clock is stepped, so it is not an exact identity.
 * - Anywhere else: nothing, and a live PID keeps counting as the owner (refuse, never guess).
 */
export interface LockOwnerFacts {
  bootId?: string;
  processStart?: string;
}

export interface LockOwner extends LockOwnerFacts {
  pid: number;
  hostname?: string;
}

export interface ProcessIdentityReader {
  bootId(): string | null;
  processStart(pid: number): string | null;
}

function readLinuxBootId(): string | null {
  if (process.platform !== "linux") return null;
  try {
    return readFileSync("/proc/sys/kernel/random/boot_id", "utf8").trim() || null;
  } catch {
    return null;
  }
}

function readDarwinProcessStart(pid: number): string | null {
  if (process.platform !== "darwin") return null;
  try {
    const started = execFileSync("ps", ["-o", "lstart=", "-p", String(pid)], {
      encoding: "utf8",
      env: { ...process.env, LC_ALL: "C" },
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
    return started || null;
  } catch {
    return null;
  }
}

export const systemProcessIdentity: ProcessIdentityReader = {
  bootId: readLinuxBootId,
  processStart: readDarwinProcessStart,
};

/** The facts to record in a lock owned by `pid` (the current process, in practice). */
export function lockOwnerFacts(
  pid: number,
  reader: ProcessIdentityReader = systemProcessIdentity,
): LockOwnerFacts {
  const bootId = reader.bootId();
  if (bootId) return { bootId };
  const processStart = reader.processStart(pid);
  return processStart ? { processStart } : {};
}

function isPidAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

/**
 * Whether a lock's owner may still be running. False only when that is certain: the PID is gone
 * on this host, or the PID is live but the lock was written in another boot, or by a process
 * that started at another time. A lock from another host, or one this platform cannot check,
 * counts as live.
 */
export function isLockOwnerAlive(
  owner: LockOwner,
  reader: ProcessIdentityReader = systemProcessIdentity,
): boolean {
  if (owner.hostname && owner.hostname !== hostname()) return true;
  if (!isPidAlive(owner.pid)) return false;
  const bootId = owner.bootId ? reader.bootId() : null;
  if (owner.bootId && bootId) return owner.bootId === bootId;
  const processStart = owner.processStart ? reader.processStart(owner.pid) : null;
  if (owner.processStart && processStart) return owner.processStart === processStart;
  return true;
}

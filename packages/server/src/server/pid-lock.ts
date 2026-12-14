import { brand, brandIdentity } from "@frogg/branding";
import { matchesBrand } from "@frogg/branding/identity";
import { link, open, readFile, stat, unlink, mkdir, utimes, writeFile } from "node:fs/promises";
import type { FileHandle } from "node:fs/promises";
import { existsSync } from "node:fs";
import { join } from "node:path";
import { hostname } from "node:os";
import { z } from "zod";
import { isLockOwnerAlive, lockOwnerFacts } from "./process-identity.js";

export const pidLockInfoSchema = z.object({
  brand: z.object({ id: z.string(), applicationId: z.string() }).optional(),
  pid: z.number(),
  startedAt: z.string(),
  hostname: z.string(),
  uid: z.number(),
  listen: z.string().nullable(),
  desktopManaged: z.boolean().optional(),
  heartbeat: z.literal(true).optional(),
  /** Owner identity beyond the PID (`process-identity.ts`): tells a reused PID from the owner. */
  bootId: z.string().optional(),
  processStart: z.string().optional(),
});

export interface PidLockInfo extends z.infer<typeof pidLockInfoSchema> {}

function parsePidLockInfo(raw: unknown): PidLockInfo | null {
  const result = pidLockInfoSchema.safeParse(raw);
  return result.success ? result.data : null;
}

function isErrnoException(err: unknown): err is NodeJS.ErrnoException {
  return err instanceof Error && "code" in err;
}

export class PidLockError extends Error {
  constructor(
    message: string,
    public readonly existingLock?: PidLockInfo,
  ) {
    super(message);
    this.name = "PidLockError";
  }
}

// Stale recovery is for abandoned locks, so keep this well above ordinary event-loop stalls.
const PID_LOCK_STALE_MS = 5 * 60_000;
const PID_LOCK_HEARTBEAT_INTERVAL_MS = 30_000;
const PID_LOCK_READ_RETRY_ATTEMPTS = 10;
const PID_LOCK_READ_RETRY_DELAY_MS = 50;

function getPidFilePath(froggHome: string): string {
  return join(froggHome, "frogg.pid");
}

async function isPidLockFresh(pidPath: string): Promise<boolean> {
  try {
    const lockStat = await stat(pidPath);
    return lockStat.mtimeMs >= Date.now() - PID_LOCK_STALE_MS;
  } catch {
    return false;
  }
}

async function touchPidLockFile(pidPath: string): Promise<void> {
  const now = new Date();
  await utimes(pidPath, now, now);
}

async function readPidLock(pidPath: string): Promise<PidLockInfo | null> {
  try {
    const content = await readFile(pidPath, "utf-8");
    return parsePidLockInfo(JSON.parse(content));
  } catch {
    return null;
  }
}

function resolveOwnerPid(ownerPid?: number): number {
  if (typeof ownerPid === "number" && Number.isInteger(ownerPid) && ownerPid > 0) {
    return ownerPid;
  }
  return process.pid;
}

interface AcquirePidLockOptions {
  ownerPid?: number;
  reclaimStaleDesktopLock?: boolean;
}

function canReclaimLiveLock(
  lock: PidLockInfo,
  options: AcquirePidLockOptions | undefined,
): boolean {
  // COMPAT(pidLockHeartbeat): v0.1.108 desktop startup has already confirmed the old daemon is
  // unreachable before it launches the supervisor. Remove after 2027-01-15.
  return options?.reclaimStaleDesktopLock === true && lock.desktopManaged === true;
}

function isSamePidLock(left: PidLockInfo, right: PidLockInfo): boolean {
  return left.pid === right.pid && left.startedAt === right.startedAt;
}

function createLockHeldError(lock: PidLockInfo): PidLockError {
  return new PidLockError(
    `Another ${brand.name} daemon is already running (PID ${lock.pid}, started ${lock.startedAt})`,
    lock,
  );
}

async function clearExistingPidLock(
  pidPath: string,
  existingLock: PidLockInfo,
  lockOwnerPid: number,
  options: AcquirePidLockOptions | undefined,
): Promise<"already_owned" | "cleared"> {
  if (!matchesBrand(brand, existingLock.brand))
    throw new PidLockError("This state directory belongs to another product", existingLock);
  // The PID lock never compared hosts, so a renamed host does not wedge startup.
  const lockOwnerRunning = isLockOwnerAlive({
    pid: existingLock.pid,
    bootId: existingLock.bootId,
    processStart: existingLock.processStart,
  });
  if (existingLock.pid === lockOwnerPid && lockOwnerRunning) {
    await touchPidLockFile(pidPath);
    return "already_owned";
  }

  if (lockOwnerRunning) {
    const reclaimable = canReclaimLiveLock(existingLock, options);
    if (!reclaimable || (await isPidLockFresh(pidPath))) {
      throw createLockHeldError(existingLock);
    }

    // Re-read immediately before unlinking so a heartbeat at the stale boundary wins.
    const confirmedLock = await readPidLock(pidPath);
    if (
      !confirmedLock ||
      !isSamePidLock(existingLock, confirmedLock) ||
      (await isPidLockFresh(pidPath))
    ) {
      throw new PidLockError("PID lock changed while checking whether it was abandoned");
    }
  }

  await unlink(pidPath).catch(() => {});
  return "cleared";
}

async function readPidLockWithRetry(pidPath: string): Promise<PidLockInfo | null> {
  for (let attempt = 0; attempt < PID_LOCK_READ_RETRY_ATTEMPTS; attempt += 1) {
    const lock = await readPidLock(pidPath);
    if (lock || !existsSync(pidPath)) {
      return lock;
    }
    if (attempt < PID_LOCK_READ_RETRY_ATTEMPTS - 1) {
      await new Promise((resolve) => setTimeout(resolve, PID_LOCK_READ_RETRY_DELAY_MS));
    }
  }
  return null;
}

// Publish the lock with its content in one step: a crash can never leave an empty lock file,
// and link() fails with EEXIST when another daemon got there first.
async function writeNewPidLock(pidPath: string, lockInfo: PidLockInfo): Promise<void> {
  const tmpPath = `${pidPath}.${lockInfo.pid}.tmp`;
  await writeFile(tmpPath, JSON.stringify(lockInfo));
  try {
    await link(tmpPath, pidPath);
  } catch (error) {
    if (!isErrnoException(error) || error.code !== "EEXIST") {
      throw error;
    }
    const raceLock = await readPidLockWithRetry(pidPath);
    if (raceLock) {
      throw createLockHeldError(raceLock);
    }
    throw new PidLockError("Failed to acquire PID lock due to race condition");
  } finally {
    await unlink(tmpPath).catch(() => {});
  }
}

export async function acquirePidLock(
  froggHome: string,
  listen: string | null,
  options?: AcquirePidLockOptions,
): Promise<void> {
  const pidPath = getPidFilePath(froggHome);

  // Ensure froggHome directory exists
  if (!existsSync(froggHome)) {
    await mkdir(froggHome, { recursive: true });
  }

  // Try to read existing lock. A lock file that stays unreadable (empty or corrupt, left by a
  // crash mid-write in an older build) would otherwise wedge every start until removed by hand.
  const existingLock = await readPidLockWithRetry(pidPath);
  if (!existingLock && existsSync(pidPath)) {
    await unlink(pidPath).catch(() => {});
  }

  // Check if existing lock is stale
  const lockOwnerPid = resolveOwnerPid(options?.ownerPid);
  if (existingLock) {
    const result = await clearExistingPidLock(pidPath, existingLock, lockOwnerPid, options);
    if (result === "already_owned") {
      return;
    }
  }

  // Create new lock with exclusive flag
  const lockInfo: PidLockInfo = {
    brand: brandIdentity,
    pid: lockOwnerPid,
    startedAt: new Date().toISOString(),
    hostname: hostname(),
    uid: process.getuid?.() ?? 0,
    listen,
    heartbeat: true,
    ...lockOwnerFacts(lockOwnerPid),
    ...(process.env.FROGG_DESKTOP_MANAGED === "1" ? { desktopManaged: true } : {}),
  };

  await writeNewPidLock(pidPath, lockInfo);
}

export async function refreshPidLock(
  froggHome: string,
  options?: { ownerPid?: number },
): Promise<void> {
  const pidPath = getPidFilePath(froggHome);
  const lockOwnerPid = resolveOwnerPid(options?.ownerPid);
  let fd;
  try {
    fd = await open(pidPath, "r+");
  } catch (error) {
    if (isErrnoException(error) && error.code === "ENOENT") {
      throw new PidLockError("Cannot refresh PID lock: lock file is missing");
    }
    throw error;
  }

  try {
    const lock = await readPidLockFromHandleWithRetry(fd);
    if (!lock) {
      throw new PidLockError("Cannot refresh PID lock: invalid lock file");
    }
    if (lock.pid !== lockOwnerPid || !matchesBrand(brand, lock.brand)) {
      throw new PidLockError(`Cannot refresh PID lock owned by PID ${lock.pid}`, lock);
    }
    const now = new Date();
    await fd.utimes(now, now);
  } finally {
    await fd.close();
  }
}

async function readPidLockFromHandle(fd: FileHandle): Promise<PidLockInfo | null> {
  try {
    const { size } = await fd.stat();
    if (size === 0) {
      return null;
    }
    const content = Buffer.alloc(size);
    const { bytesRead } = await fd.read(content, 0, size, 0);
    return parsePidLockInfo(JSON.parse(content.subarray(0, bytesRead).toString("utf-8")));
  } catch {
    return null;
  }
}

async function readPidLockFromHandleWithRetry(fd: FileHandle): Promise<PidLockInfo | null> {
  for (let attempt = 0; attempt < PID_LOCK_READ_RETRY_ATTEMPTS; attempt += 1) {
    const lock = await readPidLockFromHandle(fd);
    if (lock) {
      return lock;
    }
    if (attempt < PID_LOCK_READ_RETRY_ATTEMPTS - 1) {
      await new Promise((resolve) => setTimeout(resolve, PID_LOCK_READ_RETRY_DELAY_MS));
    }
  }
  return null;
}

export function startPidLockHeartbeat(
  froggHome: string,
  options?: {
    ownerPid?: number;
    intervalMs?: number;
    onError?: (error: unknown) => void;
  },
): () => void {
  const intervalMs = options?.intervalMs ?? PID_LOCK_HEARTBEAT_INTERVAL_MS;
  let refreshing = false;

  const timer = setInterval(() => {
    if (refreshing) {
      return;
    }
    refreshing = true;
    refreshPidLock(froggHome, { ownerPid: options?.ownerPid })
      .catch((error) => {
        if (options?.onError) {
          options.onError(error);
          return;
        }
        const message = error instanceof Error ? error.message : String(error);
        process.stderr.write(`PID lock heartbeat failed: ${message}\n`);
      })
      .finally(() => {
        refreshing = false;
      });
  }, intervalMs);
  timer.unref();

  return () => clearInterval(timer);
}

export async function updatePidLock(
  froggHome: string,
  patch: { listen: string },
  options?: { ownerPid?: number },
): Promise<void> {
  const pidPath = getPidFilePath(froggHome);
  const lockOwnerPid = resolveOwnerPid(options?.ownerPid);
  const fd = await open(pidPath, "r+");
  try {
    const existingLock = await readPidLockFromHandleWithRetry(fd);
    if (!existingLock) {
      throw new PidLockError("Cannot update PID lock: invalid lock file");
    }
    if (existingLock.pid !== lockOwnerPid || !matchesBrand(brand, existingLock.brand)) {
      throw new PidLockError(
        `Cannot update PID lock owned by PID ${existingLock.pid}`,
        existingLock,
      );
    }

    const updatedLock: PidLockInfo = {
      ...existingLock,
      ...patch,
    };
    await fd.truncate(0);
    await fd.writeFile(JSON.stringify(updatedLock));
  } finally {
    await fd.close();
  }
}

export async function releasePidLock(
  froggHome: string,
  options?: { ownerPid?: number },
): Promise<void> {
  const pidPath = getPidFilePath(froggHome);
  const lockOwnerPid = resolveOwnerPid(options?.ownerPid);
  try {
    // Only remove if it's our lock
    const content = await readFile(pidPath, "utf-8");
    const lock = parsePidLockInfo(JSON.parse(content));
    if (lock?.pid === lockOwnerPid && matchesBrand(brand, lock.brand)) {
      await unlink(pidPath);
    }
  } catch {
    // Ignore errors - lock may already be gone
  }
}

export async function getPidLockInfo(froggHome: string): Promise<PidLockInfo | null> {
  const pidPath = getPidFilePath(froggHome);
  return readPidLock(pidPath);
}

export async function isLocked(
  froggHome: string,
): Promise<{ locked: boolean; info?: PidLockInfo }> {
  const info = await getPidLockInfo(froggHome);
  if (!info) {
    return { locked: false };
  }
  if (!isLockOwnerAlive({ pid: info.pid, bootId: info.bootId, processStart: info.processStart })) {
    return { locked: false, info };
  }
  return { locked: true, info };
}

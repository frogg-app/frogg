import { brand } from "@frogg/branding";
import {
  existsSync,
  linkSync,
  mkdirSync,
  readFileSync,
  rmSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { hostname } from "node:os";
import path from "node:path";
import { z } from "zod";
import { writePrivateFileAtomicSync } from "./private-files.js";
import { isLockOwnerAlive, lockOwnerFacts, type LockOwner } from "./process-identity.js";

/**
 * The session store is the part of a home that holds sessions: agents, chats, projects,
 * workspaces and worktrees. Every daemon claims its store before the worker starts (the lock) and
 * stamps the store's schema version, so a channel migration (`channel-migration/`) can tell which
 * build last wrote it and keep a daemon from starting while it moves sessions.
 *
 * Bump SESSION_STORE_SCHEMA_VERSION when a file in the store changes in a way an older daemon
 * would misread, and add the upgrade step to `upgradeSessionStore`. A daemon then refuses a store
 * stamped by a newer schema, and a migration refuses to import from one.
 */
export const SESSION_STORE_SCHEMA_VERSION = 1;

const LOCK_FILENAME = "store.lock";
const STAMP_FILENAME = "store.json";
/** Written into both homes while a migration runs; a daemon refuses to start while it exists. */
export const MIGRATION_PENDING_FILENAME = "migration-pending.json";
// The pid files a daemon leaves in its home: one from before the store lock existed, or the
// execution service, which outlives the daemon and does not take the store lock.
const DAEMON_PID_FILES = ["frogg.pid", path.join("execution-service", "frogg.pid")];

export class SessionStoreError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "SessionStoreError";
  }
}

const lockSchema = z.object({
  product: z.string(),
  channel: z.string(),
  pid: z.number(),
  startedAt: z.string(),
  hostname: z.string(),
  home: z.string(),
  /** "migration" while a channel migration holds the store. Absent means a daemon. */
  purpose: z.enum(["daemon", "migration"]).optional(),
  /** Owner identity beyond the PID (`process-identity.ts`): tells a reused PID from the owner. */
  bootId: z.string().optional(),
  processStart: z.string().optional(),
});
type SessionStoreLock = z.infer<typeof lockSchema>;

const stampSchema = z.object({
  schemaVersion: z.number().int().positive(),
  lastOpenedBy: z
    .object({
      product: z.string(),
      version: z.string(),
      home: z.string(),
      at: z.string(),
    })
    .optional(),
});
export type SessionStoreStamp = z.infer<typeof stampSchema>;

const pendingMigrationSchema = z.object({
  migrationId: z.string(),
  journal: z.string(),
  cliName: z.string(),
});

export interface SessionStoreHandle {
  home: string;
  release(): void;
}

interface OpenSessionStoreOptions {
  froggHome: string;
  /** The process that owns the store for the daemon's lifetime (the supervisor). */
  ownerPid?: number;
  daemonVersion: string;
  log?: (message: string) => void;
}

/**
 * Claim the daemon's own session store before anything reads it: refuse while a migration holds
 * or left it mid-way, refuse a store written by a newer schema, then stamp it. Every refusal is a
 * SessionStoreError whose message says what to do.
 */
export function openSessionStore(options: OpenSessionStoreOptions): SessionStoreHandle {
  const home = path.resolve(options.froggHome);
  const ownerPid = options.ownerPid ?? process.pid;
  const log = options.log ?? (() => undefined);

  refusePendingMigration(home);
  mkdirSync(home, { recursive: true, mode: 0o700 });
  acquireSessionStoreLock({ home, ownerPid, purpose: "daemon", log });
  try {
    stampStoreVersion(home, options.daemonVersion);
  } catch (error) {
    releaseSessionStoreLock(home, ownerPid);
    throw error;
  }
  return { home, release: () => releaseSessionStoreLock(home, ownerPid) };
}

function refusePendingMigration(home: string): void {
  const markerPath = path.join(home, MIGRATION_PENDING_FILENAME);
  if (!existsSync(markerPath)) return;
  let cliName = brand.cliName;
  try {
    cliName = pendingMigrationSchema.parse(readJson(markerPath)).cliName;
  } catch {
    // The marker's presence is what matters; fall back to this build's CLI name.
  }
  throw new SessionStoreError(
    `${brand.name} cannot start: a session migration into or out of ${home} did not finish. ` +
      `Run "${cliName} migrate --recover" to finish or undo it, then start again.`,
  );
}

/** Record that a migration is moving sessions in or out of `home` (see `refusePendingMigration`). */
export function writeMigrationPendingMarker(
  home: string,
  marker: z.infer<typeof pendingMigrationSchema>,
): void {
  writePrivateFileAtomicSync(
    path.join(home, MIGRATION_PENDING_FILENAME),
    `${JSON.stringify(marker, null, 2)}\n`,
  );
}

export function clearMigrationPendingMarker(home: string): void {
  rmSync(path.join(home, MIGRATION_PENDING_FILENAME), { force: true });
}

function describeHolder(lock: SessionStoreLock): string {
  const what = lock.purpose === "migration" ? `a ${lock.product} session migration` : lock.product;
  return `${what} (PID ${lock.pid} on ${lock.hostname}, started ${lock.startedAt}, home ${lock.home})`;
}

function refuseHeld(home: string, holder: string): never {
  throw new SessionStoreError(
    `The session store ${home} is in use by ${holder}. Stop it first, then try again.`,
  );
}

function readJson(filePath: string): unknown {
  return JSON.parse(readFileSync(filePath, "utf8"));
}

function readLock(lockPath: string): SessionStoreLock | null {
  try {
    const parsed = lockSchema.safeParse(readJson(lockPath));
    return parsed.success ? parsed.data : null;
  } catch {
    return null;
  }
}

function readPidOwner(pidPath: string): LockOwner | null {
  try {
    const value = readJson(pidPath) as Record<string, unknown>;
    if (typeof value.pid !== "number") return null;
    const text = (key: string) => (typeof value[key] === "string" ? value[key] : undefined);
    return { pid: value.pid, bootId: text("bootId"), processStart: text("processStart") };
  } catch {
    return null;
  }
}

/** The live daemon processes whose pid files sit in `home`, other than `exceptPid`. */
export function findLiveDaemonPids(
  home: string,
  exceptPid?: number,
): { pid: number; file: string }[] {
  const live: { pid: number; file: string }[] = [];
  for (const relative of DAEMON_PID_FILES) {
    // Like the PID lock itself, a pid file is judged without comparing hosts.
    const owner = readPidOwner(path.join(home, relative));
    if (owner && owner.pid !== exceptPid && isLockOwnerAlive(owner)) {
      live.push({ pid: owner.pid, file: relative });
    }
  }
  return live;
}

/**
 * Take `<home>/store.lock`. A daemon claims its own home (its pid lock already keeps a second
 * daemon out); a migration claims both homes and also refuses while any daemon pid file there
 * belongs to a live process, which covers builds from before the store lock.
 */
export function acquireSessionStoreLock(input: {
  home: string;
  ownerPid: number;
  purpose: "daemon" | "migration";
  log?: (message: string) => void;
}): void {
  const { home, ownerPid, purpose } = input;
  const log = input.log ?? (() => undefined);
  const lockPath = path.join(home, LOCK_FILENAME);
  const existing = existsSync(lockPath) ? readLock(lockPath) : null;
  if (existing) {
    if (existing.pid === ownerPid && existing.hostname === hostname()) return;
    // A daemon claims its store only once it holds the home's PID lock, which already proved no
    // other daemon runs from this home. So a daemon's lock found here is stale whatever its PID
    // or host now shows: after a reboot the PID may belong to an unrelated process, and a
    // renamed host never matches. A migration's lock is still refused while it may be live; its
    // pending marker and `migrate --recover` cover one that died.
    const staleDaemonLock = purpose === "daemon" && existing.purpose !== "migration";
    // Otherwise the owner must be provably gone: its PID is dead, or a live PID belongs to a later
    // boot or another process. A lock from another machine (a network home) cannot be checked.
    if (!staleDaemonLock && isLockOwnerAlive(existing)) {
      refuseHeld(home, describeHolder(existing));
    }
    log(`Reclaiming the stale session store lock left by ${describeHolder(existing)}`);
  } else if (existsSync(lockPath)) {
    log(`Replacing an unreadable session store lock at ${lockPath}`);
  }
  if (purpose === "migration") {
    const [daemon] = findLiveDaemonPids(home, ownerPid);
    if (daemon) refuseHeld(home, `the daemon running from it (PID ${daemon.pid}, ${daemon.file})`);
  }
  rmSync(lockPath, { force: true });

  const lock: SessionStoreLock = {
    product: brand.name,
    channel: brand.channel,
    pid: ownerPid,
    startedAt: new Date().toISOString(),
    hostname: hostname(),
    home,
    purpose,
    ...lockOwnerFacts(ownerPid),
  };
  // Publish with content in one step; link() fails if another process got there first.
  const temporary = `${lockPath}.${ownerPid}.tmp`;
  writeFileSync(temporary, JSON.stringify(lock), { mode: 0o600 });
  try {
    linkSync(temporary, lockPath);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
    const winner = readLock(lockPath);
    refuseHeld(home, winner ? describeHolder(winner) : "another process starting right now");
  } finally {
    rmSync(temporary, { force: true });
  }
}

export function releaseSessionStoreLock(home: string, ownerPid: number): void {
  const lockPath = path.join(home, LOCK_FILENAME);
  const lock = readLock(lockPath);
  if (lock?.pid === ownerPid && lock.hostname === hostname()) {
    try {
      unlinkSync(lockPath);
    } catch {
      // Already gone.
    }
  }
}

/** Read the store's schema stamp; null when no daemon with the stamp has opened it. */
export function readSessionStoreStamp(home: string): SessionStoreStamp | null {
  const stampPath = path.join(home, STAMP_FILENAME);
  if (!existsSync(stampPath)) return null;
  let parsed;
  try {
    parsed = stampSchema.safeParse(readJson(stampPath));
  } catch (error) {
    parsed = { success: false as const, error };
  }
  if (!parsed.success) {
    throw new SessionStoreError(
      `The session store stamp ${stampPath} is unreadable. Restore it from a backup, or delete ` +
        `it only if no newer ${brand.name} build has used this home.`,
    );
  }
  return parsed.data;
}

function stampStoreVersion(home: string, daemonVersion: string): void {
  const stamp = readSessionStoreStamp(home);
  if (stamp && stamp.schemaVersion > SESSION_STORE_SCHEMA_VERSION) {
    const by = stamp.lastOpenedBy
      ? ` (last opened by ${stamp.lastOpenedBy.product} ${stamp.lastOpenedBy.version})`
      : "";
    throw new SessionStoreError(
      `${brand.name} ${daemonVersion} cannot start: the session store ${home} has schema ` +
        `v${stamp.schemaVersion}${by}, and this daemon understands up to ` +
        `v${SESSION_STORE_SCHEMA_VERSION}. Update ${brand.name}, or keep using the newer build.`,
    );
  }
  upgradeSessionStore(home, stamp?.schemaVersion ?? SESSION_STORE_SCHEMA_VERSION);
  writePrivateFileAtomicSync(
    path.join(home, STAMP_FILENAME),
    `${JSON.stringify(
      {
        schemaVersion: SESSION_STORE_SCHEMA_VERSION,
        lastOpenedBy: {
          product: brand.name,
          version: daemonVersion,
          home,
          at: new Date().toISOString(),
        },
      },
      null,
      2,
    )}\n`,
  );
}

/** Upgrade steps from `from` to SESSION_STORE_SCHEMA_VERSION. None yet: v1 is the first stamp. */
function upgradeSessionStore(_home: string, _from: number): void {}

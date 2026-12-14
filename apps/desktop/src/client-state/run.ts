import { BrowserWindow, app, session, type Session } from "electron";
import {
  existsSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import log from "electron-log/main";
import { brand } from "@frogg/branding";
import {
  CARRIED_CLIENT_STATE_KEYS,
  CLIENT_STATE_FORMAT,
  ClientStateExportSchema,
  ClientStateImportError,
  ClientStateMapSchema,
  clientStateBackupKey,
  nextClientStateBackup,
  planClientStateImport,
  type ClientStateChannel,
  type ClientStateExport,
} from "@frogg/protocol/client-state-migration";
import type { ClientStateArgv, ClientStateFailureCode, ClientStateResult } from "./argv.js";
import { copyLocalStorage, describeCopyError } from "./profile-copy.js";
import { readEntriesScript, readKeysScript, writeKeysScript } from "./storage-scripts.js";

/**
 * One deadline for a whole operation, from its start: with the app's own start and exit it ends
 * well inside a 120 s per-call limit.
 */
export const CLIENT_STATE_DEADLINE_MS = 90_000;
const LOCAL_STORAGE_DIR = "Local Storage";
const COPY_PREFIX = "frogg-client-state-";
/** A copy older than this belongs to no run still going. */
const STALE_COPY_MS = 10 * 60_000;

const OWN_CHANNEL: ClientStateChannel = brand.channel === "beta" ? "beta" : "stable";
const OTHER_CHANNEL: ClientStateChannel = OWN_CHANNEL === "beta" ? "stable" : "beta";

class OperationError extends Error {
  constructor(
    readonly code: ClientStateFailureCode,
    message: string,
  ) {
    super(message);
  }
}

/**
 * The other channel's URL scheme, when this run reads a copy of its profile. It must be
 * registered as privileged before the app is ready, beside the app's own, for its origin to get
 * localStorage; nothing else ever loads it.
 */
export function clientStateExtraScheme(argv: ClientStateArgv | null): string | null {
  return argv?.kind === "export" && argv.fromProfile ? brand.channels[OTHER_CHANNEL].scheme : null;
}

class Deadline {
  private readonly endsAt = Date.now() + CLIENT_STATE_DEADLINE_MS;

  async within<T>(work: Promise<T>, what: string): Promise<T> {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const timeout = new Promise<never>((_resolve, reject) => {
      timer = setTimeout(
        () =>
          reject(
            new OperationError(
              "timeout",
              `${what} did not finish within ${CLIENT_STATE_DEADLINE_MS / 1000} s`,
            ),
          ),
        Math.max(0, this.endsAt - Date.now()),
      );
    });
    try {
      return await Promise.race([work, timeout]);
    } finally {
      clearTimeout(timer);
    }
  }
}

/**
 * A never-shown page of `scheme://app` in `target`: a blank page this module serves, so the real
 * app (and its stores, which would write back) never loads. One page serves a whole operation.
 */
class StoragePage {
  private constructor(
    private readonly page: BrowserWindow,
    private readonly deadline: Deadline,
  ) {}

  static async open(target: Session, scheme: string, deadline: Deadline): Promise<StoragePage> {
    if (!target.protocol.isProtocolHandled(scheme)) {
      target.protocol.handle(
        scheme,
        () =>
          new Response("<!doctype html><title>client state</title>", {
            headers: { "content-type": "text/html" },
          }),
      );
    }
    const page = new BrowserWindow({
      show: false,
      webPreferences: {
        session: target,
        sandbox: true,
        contextIsolation: true,
        nodeIntegration: false,
      },
    });
    try {
      await deadline.within(page.loadURL(`${scheme}://app/client-state`), "The storage page");
    } catch (error) {
      page.destroy();
      throw error;
    }
    return new StoragePage(page, deadline);
  }

  async run<T>(script: string, what: string): Promise<T> {
    return (await this.deadline.within(
      this.page.webContents.executeJavaScript(script, true),
      what,
    )) as T;
  }

  close(): void {
    this.page.destroy();
  }
}

async function withPage<T>(
  target: Session,
  scheme: string,
  deadline: Deadline,
  work: (page: StoragePage) => Promise<T>,
): Promise<T> {
  const page = await StoragePage.open(target, scheme, deadline);
  try {
    return await work(page);
  } finally {
    page.close();
  }
}

function writeFileAtomic(file: string, text: string): void {
  const temporary = `${file}.${process.pid}.tmp`;
  writeFileSync(temporary, text);
  renameSync(temporary, file);
}

function readJsonFile(file: string, code: ClientStateFailureCode, what: string): unknown {
  let text: string;
  try {
    text = readFileSync(file, "utf8");
  } catch (error) {
    throw new OperationError(
      code,
      `Could not read the ${what} ${file}: ${(error as Error).message}`,
    );
  }
  try {
    return JSON.parse(text) as unknown;
  } catch {
    // The parser's message quotes the file, which can hold draft text: leave it out of stdout.
    throw new OperationError(code, `The ${what} ${file} is not valid JSON`);
  }
}

/**
 * An empty `Local Storage` holds only Chromium's own version record (a 30-byte log); anything the
 * app wrote makes its `*.log` and `*.ldb` files larger than this.
 */
const EMPTY_STORAGE_BYTES = 64;

/** Whether a `Local Storage` folder holds data the app wrote. Read before Chromium opens it. */
function holdsData(localStorageDir: string): boolean {
  const leveldb = path.join(localStorageDir, "leveldb");
  if (!existsSync(leveldb)) return false;
  let bytes = 0;
  for (const name of readdirSync(leveldb)) {
    if (name.endsWith(".log") || name.endsWith(".ldb"))
      bytes += statSync(path.join(leveldb, name)).size;
  }
  return bytes > EMPTY_STORAGE_BYTES;
}

/** Copies left by earlier runs: Chromium writes a copy's files again as the app exits. */
function removeStaleCopies(): void {
  const now = Date.now();
  try {
    for (const name of readdirSync(os.tmpdir())) {
      if (!name.startsWith(COPY_PREFIX)) continue;
      const dir = path.join(os.tmpdir(), name);
      if (now - statSync(dir).mtimeMs > STALE_COPY_MS) {
        rmSync(dir, { recursive: true, force: true });
      }
    }
  } catch (error) {
    log.warn("[client-state] could not clear earlier profile copies", error);
  }
}

async function readOtherProfileCopy(
  profileDir: string,
  deadline: Deadline,
): Promise<{ entries: Record<string, string>; sourceHasData: boolean }> {
  const source = path.join(profileDir, LOCAL_STORAGE_DIR);
  if (!existsSync(source)) {
    throw new OperationError("profile_not_found", `${source} does not exist`);
  }
  const sourceHasData = holdsData(source);
  removeStaleCopies();
  // Chromium rewrites a LevelDB folder it opens, even to read it, so only a copy is opened.
  const copy = mkdtempSync(path.join(os.tmpdir(), COPY_PREFIX));
  const other = brand.channels[OTHER_CHANNEL];
  try {
    copyLocalStorage(source, path.join(copy, LOCAL_STORAGE_DIR));
  } catch (error) {
    rmSync(copy, { recursive: true, force: true });
    throw new OperationError("read_failed", describeCopyError(error, source, other.name));
  }
  // Only now: a session opens (and locks) its `Local Storage` as soon as it is created.
  const copySession = session.fromPath(copy);
  try {
    const entries = await withPage(copySession, other.scheme, deadline, (page) =>
      page.run<Record<string, string>>(
        readEntriesScript(other.storagePrefix),
        "Reading the profile copy",
      ),
    );
    return { entries, sourceHasData };
  } catch (error) {
    if (error instanceof OperationError) throw error;
    throw new OperationError(
      "read_failed",
      `Could not read the copy of ${source}: ${(error as Error).message}`,
    );
  } finally {
    // The copy holds the other app's drafts: empty it before removing it, since Chromium may
    // write the folder again on exit.
    await copySession.clearStorageData({ storages: ["localstorage"] }).catch(() => undefined);
    try {
      rmSync(copy, { recursive: true, force: true });
    } catch (error) {
      log.warn("[client-state] could not remove the profile copy", copy, error);
    }
  }
}

async function readOwnProfile(
  deadline: Deadline,
): Promise<{ entries: Record<string, string>; sourceHasData: boolean }> {
  // Measured before the page opens the storage, which writes Chromium's own records into it.
  const sourceHasData = holdsData(path.join(app.getPath("userData"), LOCAL_STORAGE_DIR));
  const entries = await withPage(session.defaultSession, brand.scheme, deadline, (page) =>
    page.run<Record<string, string>>(
      readEntriesScript(brand.storagePrefix),
      "Reading this app's storage",
    ),
  );
  return { entries, sourceHasData };
}

async function exportClientState(
  out: string,
  fromProfile: string | null,
  deadline: Deadline,
): Promise<ClientStateResult> {
  const channel = fromProfile ? OTHER_CHANNEL : OWN_CHANNEL;
  const identity = brand.channels[channel];
  const { entries, sourceHasData } = fromProfile
    ? await readOtherProfileCopy(fromProfile, deadline)
    : await readOwnProfile(deadline);
  // An unreadable copy comes back empty rather than failing: a profile with data that reads as
  // nothing is a failed read, so that the caller can fall back.
  if (Object.keys(entries).length === 0 && sourceHasData) {
    throw new OperationError(
      "read_failed",
      "The profile holds data but none of it could be read under this channel's keys",
    );
  }
  const layout = entries["workspace-layout-state"];
  if (layout !== undefined) {
    try {
      JSON.parse(layout);
    } catch {
      throw new OperationError("read_failed", "The stored workspace layout read back unreadable");
    }
  }
  const exported: ClientStateExport = {
    format: CLIENT_STATE_FORMAT,
    channel,
    origin: `${identity.scheme}://app`,
    prefix: identity.storagePrefix,
    exportedBy: app.getVersion(),
    mode: fromProfile ? "profile-copy" : "own-profile",
    entries,
  };
  try {
    writeFileAtomic(out, `${JSON.stringify(exported)}\n`);
  } catch (error) {
    // The read worked: say plainly that the output file is the problem, so the caller does not
    // take it for an unreadable profile.
    throw new OperationError(
      "read_failed",
      `The profile was read, but the export file ${out} could not be written: ${(error as Error).message}`,
    );
  }
  return {
    ok: true,
    operation: "export",
    mode: exported.mode,
    channel,
    entries: Object.keys(entries).length,
    file: out,
  };
}

interface WriteOutcome {
  ok: boolean;
  restored?: boolean;
  message?: string;
}

async function importClientState(
  input: string,
  mapFile: string,
  deadline: Deadline,
): Promise<ClientStateResult> {
  const exported = ClientStateExportSchema.safeParse(
    readJsonFile(input, "invalid_export", "export"),
  );
  if (!exported.success) {
    throw new OperationError("invalid_export", `${input} is not a client state export`);
  }
  const map = ClientStateMapSchema.safeParse(readJsonFile(mapFile, "invalid_map", "map"));
  if (!map.success) throw new OperationError("invalid_map", `${mapFile} is not a client state map`);
  const prefix = brand.storagePrefix;

  return withPage(session.defaultSession, brand.scheme, deadline, async (page) => {
    const backupKey = clientStateBackupKey(map.data.migrationId);
    const current = await page.run<Record<string, string | null>>(
      readKeysScript(prefix, [...CARRIED_CLIENT_STATE_KEYS, backupKey]),
      "Reading this app's storage",
    );
    let plan;
    try {
      plan = planClientStateImport({
        exported: exported.data,
        map: map.data,
        ownChannel: OWN_CHANNEL,
        ownBuild: app.getVersion(),
        destination: current,
      });
    } catch (error) {
      if (error instanceof ClientStateImportError) {
        throw new OperationError(error.code, error.message);
      }
      throw error;
    }
    const result = {
      ok: true as const,
      operation: "import" as const,
      channel: exported.data.channel,
      applied: plan.applied,
      skipped: plan.skipped,
      workspaces: plan.workspaces,
      dropped: plan.dropped,
      backupKey,
    };
    if (plan.applied.length === 0) return result;

    // 1. The backup, on its own and first: nothing else is written unless it is in place.
    const previousBackup = current[backupKey] ?? null;
    const backup = nextClientStateBackup(previousBackup, plan.previous, new Date().toISOString());
    if (backup !== null) {
      const saved = await page.run<WriteOutcome>(
        writeKeysScript(prefix, { [backupKey]: backup }, { [backupKey]: previousBackup }),
        "Writing the backup",
      );
      if (!saved.ok) {
        throw new OperationError("write_failed", `Could not write the backup: ${saved.message}`);
      }
    }
    // 2. The stores. The page puts every store back itself if any write fails.
    const written = await page.run<WriteOutcome>(
      writeKeysScript(prefix, plan.writes, plan.previous),
      "Writing the stores",
    );
    if (!written.ok) {
      let backupRemoved = backup === null;
      if (written.restored !== false && backup !== null) {
        // The stores are as they were: take the backup back out too, so nothing has changed.
        const removed = await page
          .run<WriteOutcome>(
            writeKeysScript(prefix, { [backupKey]: previousBackup }, { [backupKey]: backup }),
            "Removing the backup",
          )
          .catch(() => ({ ok: false }));
        backupRemoved = removed.ok;
      }
      let outcome = "nothing was changed";
      if (written.restored === false) {
        outcome = `some stores may be changed; ${backupKey} holds their previous values`;
      } else if (!backupRemoved) {
        outcome = `the stores are unchanged, but ${backupKey} was left in place`;
      }
      throw new OperationError("write_failed", `${written.message}; ${outcome}`);
    }
    // Asks Chromium to write the page's storage to disk now. It gives no completion signal; the
    // app exits right after, and Chromium commits pending storage on exit too.
    session.defaultSession.flushStorageData();
    return result;
  });
}

/** Runs one operation to completion within the deadline; never throws. */
export async function runClientStateOperation(argv: ClientStateArgv): Promise<ClientStateResult> {
  if (argv.kind === "invalid") {
    return { ok: false, operation: argv.operation, code: "usage", message: argv.message };
  }
  const operation = argv.kind;
  const deadline = new Deadline();
  try {
    return argv.kind === "export"
      ? await exportClientState(argv.out, argv.fromProfile, deadline)
      : await importClientState(argv.input, argv.map, deadline);
  } catch (error) {
    if (error instanceof OperationError) {
      return { ok: false, operation, code: error.code, message: error.message };
    }
    log.error("[client-state] failed", error);
    return {
      ok: false,
      operation,
      code: operation === "export" ? "read_failed" : "write_failed",
      message: error instanceof Error ? error.message : String(error),
    };
  }
}

import { randomUUID } from "node:crypto";
import {
  appendFileSync,
  closeSync,
  existsSync,
  fstatSync,
  openSync,
  readFileSync,
  readSync,
  rmSync,
} from "node:fs";
import { hostname as osHostname } from "node:os";
import path from "node:path";
import { ensurePrivateDirectory, writePrivateFileAtomicSync } from "../../server/private-files.js";

export type LocalCiRunStatus = "running" | "success" | "failure" | "cancelled";
export type LocalCiRunSource = "cli" | "script";

export interface LocalCiRunStep {
  name: string;
  status: string;
}

/**
 * One local build run: a command started with `<cli> ci run` or a workspace script the daemon
 * ran. Persisted under `<home>/ci/` so the CI pane keeps its history across daemon restarts.
 */
export interface LocalCiRunRecord {
  id: string;
  name: string;
  command: string | null;
  cwd: string;
  /** The project the run belongs to: the main checkout of the repo, shared by its worktrees. */
  repoRoot: string | null;
  branch: string | null;
  status: LocalCiRunStatus;
  startedAt: string;
  completedAt: string | null;
  exitCode: number | null;
  steps: LocalCiRunStep[];
  logPath: string;
  source: LocalCiRunSource;
  /** The process whose exit ends the run: the CLI for `ci run`, the daemon for scripts. */
  pid: number | null;
  /** Machine `pid` lives on; liveness is only checked when it is this one. */
  host: string | null;
}

interface LocalCiRunFile {
  version: 1;
  runs: LocalCiRunRecord[];
}

export const LOCAL_CI_RUN_LIMIT = 200;
const DEFAULT_LOG_READ_BYTES = 256 * 1024;

function defaultIsProcessAlive(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    // EPERM means it exists but belongs to someone else.
    return (error as NodeJS.ErrnoException).code === "EPERM";
  }
}

export interface LocalCiRunStoreOptions {
  froggHome: string;
  now?: () => number;
  isProcessAlive?: (pid: number) => boolean;
  hostname?: string;
  daemonPid?: number;
}

export class LocalCiRunStore {
  readonly directory: string;
  private readonly indexPath: string;
  private readonly logDirectory: string;
  private readonly now: () => number;
  private readonly isProcessAlive: (pid: number) => boolean;
  private readonly hostname: string;
  private readonly daemonPid: number;
  private runs: LocalCiRunRecord[] | null = null;
  private readonly listeners = new Set<() => void>();

  constructor(options: LocalCiRunStoreOptions) {
    this.directory = path.join(options.froggHome, "ci");
    this.indexPath = path.join(this.directory, "local-runs.json");
    this.logDirectory = path.join(this.directory, "local-runs");
    this.now = options.now ?? (() => Date.now());
    this.isProcessAlive = options.isProcessAlive ?? defaultIsProcessAlive;
    this.hostname = options.hostname ?? osHostname();
    this.daemonPid = options.daemonPid ?? process.pid;
  }

  /** Called whenever a run starts or finishes. */
  onChange(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  start(input: {
    name: string;
    command?: string | null;
    cwd: string;
    repoRoot: string | null;
    branch: string | null;
    source: LocalCiRunSource;
    pid?: number | null;
    host?: string | null;
    steps?: LocalCiRunStep[];
  }): LocalCiRunRecord {
    const runs = this.load();
    const id = `${this.now().toString(36)}-${randomUUID().slice(0, 8)}`;
    ensurePrivateDirectory(this.logDirectory);
    const logPath = path.join(this.logDirectory, `${id}.log`);
    appendFileSync(logPath, "", { mode: 0o600 });
    const record: LocalCiRunRecord = {
      id,
      name: input.name.trim() || "local run",
      command: input.command ?? null,
      cwd: input.cwd,
      repoRoot: input.repoRoot,
      branch: input.branch,
      status: "running",
      startedAt: new Date(this.now()).toISOString(),
      completedAt: null,
      exitCode: null,
      steps: input.steps ?? [],
      logPath,
      source: input.source,
      pid: input.source === "script" ? this.daemonPid : (input.pid ?? null),
      host: input.source === "script" ? this.hostname : (input.host ?? null),
    };
    runs.push(record);
    this.prune(runs);
    this.save();
    this.notify();
    return { ...record };
  }

  get(id: string): LocalCiRunRecord | null {
    const record = this.load().find((run) => run.id === id);
    return record ? { ...record } : null;
  }

  appendLog(id: string, text: string): void {
    const record = this.load().find((run) => run.id === id);
    if (!record) throw new Error(`Unknown local run: ${id}`);
    if (text.length === 0) return;
    appendFileSync(record.logPath, text, { mode: 0o600 });
  }

  finish(
    id: string,
    input: { status: Exclude<LocalCiRunStatus, "running">; exitCode: number | null },
  ): LocalCiRunRecord {
    const record = this.load().find((run) => run.id === id);
    if (!record) throw new Error(`Unknown local run: ${id}`);
    if (record.status === "running") {
      record.status = input.status;
      record.exitCode = input.exitCode;
      record.completedAt = new Date(this.now()).toISOString();
      closeSteps(record.steps, input.status);
      this.save();
      this.notify();
    }
    return { ...record };
  }

  /** Newest first. With a repoRoot, only that project's runs. */
  list(input: { repoRoot?: string | null } = {}): LocalCiRunRecord[] {
    this.reconcile();
    const runs = this.load().filter(
      (run) => input.repoRoot === undefined || run.repoRoot === input.repoRoot,
    );
    return structuredClone(runs).sort((a, b) => b.startedAt.localeCompare(a.startedAt));
  }

  /** The tail of the run's log, at most `maxBytes`. */
  readLog(id: string, maxBytes = DEFAULT_LOG_READ_BYTES): { text: string; truncated: boolean } {
    const record = this.load().find((run) => run.id === id);
    if (!record) throw new Error(`Unknown local run: ${id}`);
    if (!existsSync(record.logPath)) return { text: "", truncated: false };
    const fd = openSync(record.logPath, "r");
    try {
      const size = fstatSync(fd).size;
      const length = Math.min(size, maxBytes);
      const buffer = Buffer.alloc(length);
      readSync(fd, buffer, 0, length, size - length);
      return { text: buffer.toString("utf8"), truncated: size > length };
    } finally {
      closeSync(fd);
    }
  }

  /**
   * Close runs whose process is gone. On daemon startup this ends every script run of the
   * previous daemon and every `ci run` whose CLI died without reporting back. Returns how many
   * runs were closed.
   */
  reconcile(): number {
    const runs = this.load();
    let closed = 0;
    for (const run of runs) {
      if (run.status !== "running" || !this.isGone(run)) continue;
      run.status = "cancelled";
      run.completedAt = new Date(this.now()).toISOString();
      closeSteps(run.steps, "cancelled");
      closed += 1;
    }
    if (closed > 0) {
      this.save();
      this.notify();
    }
    return closed;
  }

  private isGone(run: LocalCiRunRecord): boolean {
    if (run.source === "script") {
      // The daemon owns script runs; one left running by another daemon process is orphaned.
      return run.pid !== this.daemonPid || run.host !== this.hostname;
    }
    if (run.pid === null || run.host !== this.hostname) return false;
    return !this.isProcessAlive(run.pid);
  }

  private load(): LocalCiRunRecord[] {
    if (this.runs) return this.runs;
    try {
      const parsed = JSON.parse(readFileSync(this.indexPath, "utf8")) as Partial<LocalCiRunFile>;
      this.runs = Array.isArray(parsed.runs) ? parsed.runs.filter(isRecord) : [];
    } catch {
      this.runs = [];
    }
    return this.runs;
  }

  private prune(runs: LocalCiRunRecord[]): void {
    while (runs.length > LOCAL_CI_RUN_LIMIT) {
      const index = runs.findIndex((run) => run.status !== "running");
      if (index < 0) break;
      const [removed] = runs.splice(index, 1);
      if (removed) rmSync(removed.logPath, { force: true });
    }
  }

  private save(): void {
    const file: LocalCiRunFile = { version: 1, runs: this.load() };
    writePrivateFileAtomicSync(this.indexPath, JSON.stringify(file, null, 2));
  }

  private notify(): void {
    for (const listener of this.listeners) {
      try {
        listener();
      } catch {
        // A listener failing must not undo the persisted change.
      }
    }
  }
}

/** Steps still open when a run ends take the run's outcome. */
function closeSteps(steps: LocalCiRunStep[], status: string): void {
  for (const step of steps) {
    if (step.status === "running" || step.status === "queued") step.status = status;
  }
}

function isRecord(value: unknown): value is LocalCiRunRecord {
  if (!value || typeof value !== "object") return false;
  const record = value as Partial<LocalCiRunRecord>;
  return (
    typeof record.id === "string" &&
    typeof record.name === "string" &&
    typeof record.logPath === "string" &&
    typeof record.startedAt === "string" &&
    typeof record.status === "string" &&
    Array.isArray(record.steps)
  );
}

const storesByHome = new Map<string, LocalCiRunStore>();

/** One store per daemon home, shared by sessions, scripts and the CI provider. */
export function getLocalCiRunStore(froggHome: string): LocalCiRunStore {
  const key = path.resolve(froggHome);
  let store = storesByHome.get(key);
  if (!store) {
    store = new LocalCiRunStore({ froggHome: key });
    storesByHome.set(key, store);
  }
  return store;
}

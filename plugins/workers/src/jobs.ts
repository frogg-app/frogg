// The jobs each worker ran: what, for which project, when and how it went. Shown when a worker is
// opened in the Workers list, and kept over restarts for a week.
import { chmod, readFile, rename, writeFile } from "node:fs/promises";
import path from "node:path";

/** What the hub says about a job, in one or more parts. */
export interface JobPart {
  worker?: string;
  kind?: "browser" | "build" | "ci";
  /** The script, command or CI job. */
  title?: string;
  /** The project's folder, or the CI system. */
  source?: string;
  agent?: boolean;
  /** A CI job's ID, to cancel it. */
  run?: string;
  started?: number;
  ended?: number;
  /** Null when nobody can tell, as for a browser. */
  ok?: boolean | null;
  result?: string;
}
export type WorkerJob = JobPart & {
  id: string;
  worker: string;
  started: number;
};

/** Per worker. */
const KEEP = 200;
const KEEP_MS = 7 * 24 * 60 * 60_000;
const SAVE_MS = 10_000;
const INTERRUPTED = { ok: false, result: "Frogg Workers restarted" };

export class JobLog {
  /** Oldest first. */
  private all: WorkerJob[] = [];
  /** Those that run, by the hub's number. It starts at 1 again with the hub. */
  private live = new Map<number, WorkerJob>();
  private timer: ReturnType<typeof setTimeout> | null = null;
  private readonly file: string;
  private readonly now: () => number;

  private constructor(dataDir: string, now: () => number) {
    this.file = path.join(dataDir, "jobs.json");
    this.now = now;
  }

  static async open(dataDir: string, now = Date.now): Promise<JobLog> {
    const log = new JobLog(dataDir, now);
    try {
      const all: unknown = JSON.parse(await readFile(log.file, "utf8"));
      if (Array.isArray(all)) log.all = all as WorkerJob[];
      for (const j of log.all) if (!j.ended) Object.assign(j, { ended: j.started }, INTERRUPTED);
    } catch {
      // none yet, or damaged: it starts again
    }
    return log;
  }

  note(id: number, part: JobPart): void {
    const known = this.live.get(id);
    if (known) {
      Object.assign(known, part);
      if (part.ended) this.live.delete(id);
    } else {
      // The rest of one that has ended already, or of one that never got a worker.
      if (!part.worker || !part.started) return;
      const job = {
        ...part,
        id: `${part.started}-${id}`,
        worker: part.worker,
        started: part.started,
      };
      this.live.set(id, job);
      this.all.push(job);
    }
    this.timer ??= setTimeout(() => void this.save(), SAVE_MS);
  }

  /** The hub ended, and all jobs with it. */
  interrupt(): void {
    // A map may lose what is being visited.
    for (const id of this.live.keys()) this.note(id, { ended: this.now(), ...INTERRUPTED });
  }

  /** A worker's jobs, those that run first, then the latest. */
  of(worker: string): WorkerJob[] {
    const mine = this.all.filter((j) => j.worker === worker);
    return mine.sort((a, b) => Number(!!a.ended) - Number(!!b.ended) || b.started - a.started);
  }

  private prune(): void {
    const from = this.now() - KEEP_MS;
    const count = new Map<string, number>();
    const keep = (j: WorkerJob) => {
      const n = (count.get(j.worker) ?? 0) + 1;
      count.set(j.worker, n);
      return !j.ended || (n <= KEEP && j.started > from);
    };
    this.all = this.all.toReversed().filter(keep).toReversed();
  }

  async save(): Promise<void> {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    this.prune();
    try {
      // Names of projects and scripts are this user's business only.
      await writeFile(`${this.file}.tmp`, JSON.stringify(this.all), {
        mode: 0o600,
      });
      await chmod(`${this.file}.tmp`, 0o600);
      await rename(`${this.file}.tmp`, this.file);
    } catch {
      // Only the list is lost, and the next job tries again.
    }
  }

  /** Writes what isn't written yet. */
  async stop(): Promise<void> {
    this.interrupt();
    if (this.timer) await this.save();
  }
}

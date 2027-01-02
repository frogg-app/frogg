// How many jobs each worker was sent over the last day, for the line in the Workers list. The hub only
// says what runs now, so a job counts when a worker is seen with one more than before.
import { readFile, rename, writeFile } from "node:fs/promises";
import path from "node:path";
import type { Computer } from "./view.ts";

const STEP_MS = 30 * 60_000;
export const POINTS = 48;

/** Jobs per `step`, oldest first; the first one begins at `start`. Both in ms. */
export interface Sent {
  values: number[];
  start: number;
  step: number;
}
const SAVE_MS = 10_000;

/** Browsers, builds and CI jobs apart: one can start in the moment another kind ends. */
const running = (c: Computer): number[] => [c.jobs, Number(!!c.building), Number(!!c.ciJob)];

export class History {
  /** By code, then by half hour since 1970. */
  private readonly sent = new Map<string, Map<number, number>>();
  private last = new Map<string, number[]>();
  private timer: ReturnType<typeof setTimeout> | null = null;
  private readonly file: string;
  private readonly now: () => number;

  private constructor(dataDir: string, now: () => number) {
    this.file = path.join(dataDir, "history.json");
    this.now = now;
  }

  static async open(dataDir: string, now = Date.now): Promise<History> {
    const h = new History(dataDir, now);
    try {
      const all: Record<string, Record<string, number>> = JSON.parse(
        await readFile(h.file, "utf8"),
      );
      for (const [code, steps] of Object.entries(all))
        h.sent.set(code, new Map(Object.entries(steps).map(([k, n]) => [Number(k), Number(n)])));
    } catch {
      h.sent.clear(); // none yet, or damaged: it starts again
    }
    return h;
  }

  /** The step now, by number. */
  private step(): number {
    return Math.floor(this.now() / STEP_MS);
  }

  /** Counts the jobs that are new since the last list. */
  note(all: Computer[]): void {
    const step = this.step();
    const seen = new Map<string, number[]>();
    let changed = false;
    for (const c of all) {
      const now = running(c);
      const before = this.last.get(c.code) ?? [];
      const started = now.reduce((n, k, i) => n + Math.max(0, k - (before[i] ?? 0)), 0);
      seen.set(c.code, now);
      if (started === 0) continue;
      const steps = this.sent.get(c.code) ?? new Map<number, number>();
      steps.set(step, (steps.get(step) ?? 0) + started);
      this.sent.set(c.code, steps);
      changed = true;
    }
    this.last = seen;
    if (changed) this.timer ??= setTimeout(() => void this.save(), SAVE_MS);
  }

  /** Jobs per half hour over the last day, oldest first. */
  of(code: string): Sent {
    const first = this.step() - POINTS + 1;
    const steps = this.sent.get(code);
    const values = Array.from({ length: POINTS }, (_, i) => steps?.get(first + i) ?? 0);
    return { values, start: first * STEP_MS, step: STEP_MS };
  }

  async save(): Promise<void> {
    if (this.timer) clearTimeout(this.timer);
    this.timer = null;
    const first = this.step() - POINTS + 1;
    for (const [code, steps] of this.sent) {
      for (const k of steps.keys()) if (k < first) steps.delete(k);
      if (steps.size === 0) this.sent.delete(code);
    }
    const all = Object.fromEntries([...this.sent].map(([c, s]) => [c, Object.fromEntries(s)]));
    try {
      await writeFile(`${this.file}.tmp`, JSON.stringify(all));
      await rename(`${this.file}.tmp`, this.file);
    } catch {
      // Only the graph is lost, and the next job tries again.
    }
  }

  /** Writes what isn't written yet. */
  async stop(): Promise<void> {
    if (this.timer) await this.save();
  }
}

// Runs the hub program (apps/compute-worker) and speaks its line-by-line JSON.
import { spawn, type ChildProcess } from "node:child_process";
import readline from "node:readline";
import type { JobPart } from "./jobs.ts";
import type { Ci, Computer } from "./view.ts";

export interface HubOptions {
  program: string;
  env: Record<string, string>;
  onReady(key: string): void;
  onComputers(all: Computer[]): void;
  onCi(ci: Ci): void;
  /** Part of what is known about a job. `id` counts from 1 in each run of the hub. */
  onJob(id: number, part: JobPart): void;
  /** The hub ended, and all its jobs with it. */
  onEnd(): void;
  /** A computer used the pairing code, which is spent now. */
  onJoined(name: string): void;
  onLog(message: string): void;
  onError(message: string): void;
}

export type Command =
  | "approve"
  | "reject"
  | "remove"
  | "update"
  | "settings"
  | "own-settings"
  | "sandbox-on"
  | "sandbox-off"
  | "pair-code"
  | "provider-allow"
  | "provider-block"
  | "provider-remove"
  | "cancel-job"
  | "ci-allow";

const MAX_WAIT_MS = 60_000;

export class Hub {
  private child: ChildProcess | null = null;
  private stopped = false;
  private wait = 1000;
  private next = 1;
  private readonly pending = new Map<number, (error: string | null, value?: string) => void>();
  private timer: ReturnType<typeof setTimeout> | null = null;
  private readonly options: HubOptions;

  constructor(options: HubOptions) {
    this.options = options;
  }

  start(): void {
    const o = this.options;
    // It ends when its input closes, so it can't outlive this process.
    const child = spawn(o.program, ["serve", "--json"], {
      env: { ...process.env, ...o.env },
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    this.child = child;
    let problem = "";
    child.stderr.on("data", (d) => (problem = (problem + String(d)).slice(-500)));
    child.stdin.on("error", () => {});
    readline.createInterface({ input: child.stdout }).on("line", (line) => this.receive(line));
    let ended = false;
    const end = (why: string) => {
      if (ended) return;
      ended = true;
      for (const done of this.pending.values()) done("Frogg Workers is restarting. Try again.");
      this.pending.clear();
      o.onEnd();
      if (this.stopped) return;
      o.onComputers([]);
      o.onCi({ providers: [], jobs: [] });
      o.onError(problem.trim() || why);
      this.timer = setTimeout(() => this.start(), this.wait);
      this.wait = Math.min(this.wait * 2, MAX_WAIT_MS);
    };
    child.on("error", (e) => end(e.message));
    child.on("close", (code) => end(`it stopped with code ${code}`));
  }

  private receive(line: string): void {
    let m: Record<string, unknown>;
    try {
      m = JSON.parse(line);
    } catch {
      return;
    }
    if (m.event === "ready") {
      this.wait = 1000;
      this.options.onReady(String(m.key));
    } else if (m.event === "workers") {
      this.options.onComputers(m.workers as Computer[]);
    } else if (m.event === "ci") {
      this.options.onCi(m as unknown as Ci);
    } else if (m.event === "job") {
      this.options.onJob(Number(m.id), m.job as JobPart);
    } else if (m.event === "joined") {
      this.options.onJoined(String(m.name));
    } else if (m.event === "log") {
      this.options.onLog(String(m.message));
    } else if (m.event === "reply") {
      const value = typeof m.value === "string" ? m.value : undefined;
      this.pending.get(Number(m.id))?.((m.error as string | null) ?? null, value);
      this.pending.delete(Number(m.id));
    }
  }

  /** Resolves with what the command gives, which only `pair-code` does. */
  async send(cmd: Command, code: string, extra?: unknown): Promise<string | undefined> {
    const child = this.child;
    if (!child?.stdin?.writable) throw new Error("Frogg Workers isn't running on this host.");
    const id = this.next++;
    return new Promise((resolve, reject) => {
      this.pending.set(id, (error, value) => {
        if (error) reject(new Error(error));
        else resolve(value);
      });
      child.stdin!.write(`${JSON.stringify({ id, cmd, code, value: extra })}\n`);
    });
  }

  stop(): void {
    this.stopped = true;
    if (this.timer) clearTimeout(this.timer);
    this.child?.stdin?.end();
    this.child?.kill();
  }
}

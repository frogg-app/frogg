export interface Worker {
  id: string;
  name: string;
  os: string;
  arch: string;
  version: string;
  labels: string[];
  tools: { name: string; version: string }[];
  state: "free" | "busy" | "paused" | "off";
  why: string;
}

export interface Job {
  id: string;
  provider: string;
  label: string;
  state: "queued" | "starting" | "running" | "ended";
  reason:
    | "exited"
    | "cancelled"
    | "time-limit"
    | "stopped-by-job"
    | "worker-stopped"
    | "worker-lost"
    | "refused"
    | "failed"
    | "no-worker"
    | null;
  detail: string;
  exitCode: number | null;
  worker: string;
  /** Milliseconds since 1970. */
  created: number;
  started: number | null;
  ended: number | null;
  timeLimitMinutes: number;
}

export interface JobRequest {
  label: string;
  command: string[];
  env?: Record<string, string>;
  secretEnv?: Record<string, string>;
  files?: { path: string; data: string }[];
  tools?: string[];
  labels?: string[];
  os?: string;
  arch?: string;
  timeLimitMinutes?: number;
  queueLimitMinutes?: number;
}

export type Followed =
  | { event: "output"; stream: "stdout" | "stderr"; data: Buffer; at: number; next: number }
  | { event: "job" | "ended"; job: Job };

export class RunnersError extends Error {
  status: number;
}

export class Runners {
  constructor(options: { id: string; name: string; dataDir: string; workersDir?: string });
  register(): Promise<"waiting" | "allowed" | "blocked">;
  workers(): Promise<Worker[]>;
  submit(job: JobRequest): Promise<Job>;
  job(id: string): Promise<Job>;
  jobs(): Promise<Job[]>;
  cancel(id: string): Promise<Job>;
  events(
    signal?: AbortSignal,
  ): AsyncGenerator<
    { event: "workers"; workers: Worker[] } | { event: "job"; job: Job } | { event: "blocked" }
  >;
  follow(id: string, options?: { from?: number; signal?: AbortSignal }): AsyncGenerator<Followed>;
}

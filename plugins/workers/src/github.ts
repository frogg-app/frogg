// Offers GitHub Actions runners, built only on the local API (../client/runners.mjs). A runner is made
// for one queued job, runs in a fresh sandbox and is gone after it. The credential stays on this host;
// the sandbox gets GitHub's one-time configuration only.
import { randomBytes } from "node:crypto";
import { readFile, rename, writeFile } from "node:fs/promises";
import { setTimeout as sleep } from "node:timers/promises";
import type { Job, Runners, Worker } from "../client/runners.mjs";

export const LABELS = ["self-hosted", "windows", "x64", "frogg-worker"];
/** Jobs must ask for this one, so that those meant for other runners are left alone. */
const OURS = "frogg-worker";
/** Nothing a stranger can start. Must match EVENTS in ../client/github/hook.cjs. */
export const EVENTS = ["push", "workflow_dispatch", "schedule", "repository_dispatch", "release"];

export interface Repo {
  name: string;
  tools: string[];
}

/** `owner/name`, or `owner/name+android+node` to add tool packs. Apart by spaces or commas. */
export function parseRepos(text: string): { repos: Repo[]; bad: string[] } {
  const repos: Repo[] = [];
  const bad: string[] = [];
  for (const entry of text.split(/[\s,;]+/).filter(Boolean)) {
    const [name, ...tools] = entry.split("+");
    const ok = /^[A-Za-z0-9][\w-]*\/[\w.-]+$/.test(name) && !/\/\.{1,2}$/.test(name);
    if (!ok || !tools.every((t) => /^[a-z0-9][\w.-]*$/.test(t))) bad.push(entry.slice(0, 80));
    else if (!repos.some((r) => r.name.toLowerCase() === name.toLowerCase()))
      repos.push({ name, tools });
  }
  return { repos, bad };
}

interface WorkflowRun {
  id: number;
  name?: string | null;
  event: string;
  head_repository?: { full_name?: string } | null;
}

interface WorkflowJob {
  id: number;
  name: string;
  status: string;
  labels: string[];
  runner_id?: number | null;
}

/** Whether a run is one a runner may be made for. The sandbox checks again what really comes. */
export function mayRun(repo: string, run: WorkflowRun): boolean {
  return (
    EVENTS.includes(run.event) &&
    run.head_repository?.full_name?.toLowerCase() === repo.toLowerCase()
  );
}

/** `tools` are the names a job may ask for with a label of the same name. */
export function wants(job: WorkflowJob, tools: string[] = []): boolean {
  const labels = job.labels.map((l) => l.toLowerCase());
  return (
    job.status === "queued" &&
    labels.includes(OURS) &&
    labels.every((l) => LABELS.includes(l) || tools.includes(l))
  );
}

/** The tool packs a job asks for with its labels. */
export function toolLabels(job: WorkflowJob): string[] {
  return [...new Set(job.labels.map((l) => l.toLowerCase()))].filter((l) => !LABELS.includes(l));
}

/** Turns off the runner's own updates, so that it stays the version whose checksum was checked. */
export function withoutUpdates(encoded: string): string {
  const files: Record<string, string> = JSON.parse(Buffer.from(encoded, "base64").toString("utf8"));
  for (const name of [".runner", ".runner_migrated"].filter((n) => files[n])) {
    const text = Buffer.from(files[name], "base64").toString("utf8");
    const settings = JSON.parse(text.replace(/^\uFEFF/, ""));
    for (const k of Object.keys(settings)) if (/^disableupdate$/i.test(k)) delete settings[k];
    settings.DisableUpdate = true;
    files[name] = Buffer.from(JSON.stringify(settings)).toString("base64");
  }
  return Buffer.from(JSON.stringify(files)).toString("base64");
}

class GithubError extends Error {
  readonly status: number;
  constructor(message: string, status: number) {
    super(message);
    this.status = status;
  }
}

/** A runner we registered, kept on disk until GitHub has forgotten it. */
interface Made {
  repo: string;
  id: number;
  name: string;
}

interface Live extends Made {
  job: string;
  /** The queued job it was made for. */
  forJob: number;
  /** The run it really works on is known, and may run. */
  checked: boolean;
}

export interface GithubOptions {
  repos: Repo[];
  runners: Runners;
  /** Where to remember the runners made. */
  file: string;
  /** The two programs for the sandbox. */
  scripts: { start: string; hook: string };
  /** Tools that exist, whether or not this host has them. Their names count as labels. */
  tools?: string[];
  token(): Promise<string>;
  log(message: string): void;
  onChange?(): void;
  api?: string;
  os?: string;
  everyMs?: number;
}

const RETRY_MINUTES = [1, 5, 15, 60];
/** Keeps many repositories within GitHub's hourly limit. */
const PER_REPO_MS = 3000;
const TIDY_MS = 10 * 60_000;
/** The repository variable that tells workflows whether a worker is free. */
export const FREE_VARIABLE = "FROGG_WORKERS";
/** It runs out by itself, so workflows use GitHub's machines when this host is gone too. */
const FREE_MS = 10 * 60_000;

/** What workflows read; ../../../.github/actions/frogg-worker-or decides by it. */
export function freeState(free: Worker[], now: number): { until: number; tools: string[] } {
  if (free.length === 0) return { until: 0, tools: [] };
  const tools = [...new Set(free.flatMap((w) => w.tools.map((t) => t.name)))].toSorted();
  return { until: Math.floor((now + FREE_MS) / 1000), tools };
}

export class Github {
  /** What the page says; empty when all is well. */
  problem = "";
  private readonly o: Required<Omit<GithubOptions, "onChange">> & GithubOptions;
  private made: Made[] = [];
  private readonly live = new Map<string, Live>();
  /** Queued jobs a runner was made for: how often, and when one may be made again. */
  private readonly tried = new Map<number, { times: number; after: number }>();
  /** What each repository was told last, and when to tell it again. */
  private readonly told = new Map<string, { what: string; again: number; problem: string }>();
  private pausedUntil = 0;
  private tidied = 0;

  constructor(options: GithubOptions) {
    this.o = {
      api: "https://api.github.com",
      tools: [],
      os: "windows",
      everyMs: 20_000,
      ...options,
    };
  }

  async run(signal: AbortSignal): Promise<void> {
    this.made = await readFile(this.o.file, "utf8")
      .then((t) => JSON.parse(t) as Made[])
      .catch(() => []);
    while (!signal.aborted) {
      let problem = "";
      let every = Math.max(this.o.everyMs, this.o.repos.length * PER_REPO_MS);
      try {
        problem = await this.look(signal);
      } catch (e) {
        problem = (e as Error).message;
        // The hub isn't up yet, or restarting.
        if ((e as { status?: number }).status === 0) every = Math.min(every, 3000);
      }
      if (problem !== this.problem) {
        this.problem = problem;
        if (problem) this.o.log(`GitHub: ${problem}`);
        this.o.onChange?.();
      }
      await sleep(every, undefined, { signal }).catch(() => {});
    }
  }

  private async call<T>(method: string, to: string, body?: unknown): Promise<T> {
    const r = await fetch(this.o.api + to, {
      method,
      headers: {
        accept: "application/vnd.github+json",
        authorization: `Bearer ${await this.o.token()}`,
        "user-agent": "frogg-workers",
        "x-github-api-version": "2022-11-28",
        ...(body ? { "content-type": "application/json" } : {}),
      },
      body: body ? JSON.stringify(body) : undefined,
      // A renamed repository should be corrected in the settings, not followed with the credential.
      redirect: "manual",
      signal: AbortSignal.timeout(20_000),
    });
    const text = await r.text();
    if (r.ok) return (text ? JSON.parse(text) : null) as T;
    const wait = Number(r.headers.get("retry-after")) * 1000;
    if (r.status === 429 || (r.status === 403 && r.headers.get("x-ratelimit-remaining") === "0")) {
      const reset = Number(r.headers.get("x-ratelimit-reset")) * 1000;
      this.pausedUntil = Math.max(Date.now() + (wait || 60_000), reset || 0);
    }
    const where = to.split("/").slice(2, 4).join("/");
    const why: Record<number, string> = {
      301: "it was renamed or moved",
      401: "GitHub refused the token",
      403: "the token may not do this, or GitHub's limit is reached",
      404: "not found, or the token can't manage its runners",
    };
    throw new GithubError(`${where}: ${why[r.status] ?? `GitHub answered ${r.status}`}`, r.status);
  }

  private async save(): Promise<void> {
    await writeFile(`${this.o.file}.tmp`, JSON.stringify(this.made), { mode: 0o600 });
    await rename(`${this.o.file}.tmp`, this.o.file);
  }

  /** One round. Resolves with what a person should know. */
  private async look(signal: AbortSignal): Promise<string> {
    // Also finds the hub again after it restarted.
    const state = await this.o.runners.register();
    if (state !== "allowed") return state === "waiting" ? "waiting for you to allow it" : "blocked";
    if (Date.now() < this.pausedUntil) return this.problem || "waiting for GitHub's limit";
    const problems: string[] = [];
    const note = (e: unknown) => problems.push((e as Error).message);
    if (Date.now() - this.tidied > TIDY_MS) {
      this.tidied = Date.now();
      await this.tidy().catch(note);
    }
    for (const l of this.live.values()) if (!l.checked) await this.check(l).catch(note);

    const all = await this.o.runners.workers();
    const free = all.filter((w) => w.state === "free" && w.os === this.o.os && w.arch === "x64");
    for (const repo of this.o.repos) {
      const problem = await this.tell(repo.name, free);
      if (problem) problems.push(problem);
    }
    // Those made but not started yet will take one each.
    const jobs = await this.o.runners.jobs();
    const coming = jobs.filter((j) => j.state === "queued" || j.state === "starting").length;
    let room = free.length - coming;
    for (const repo of this.o.repos) {
      if (room <= 0 || signal.aborted) break;
      const usual = this.toolsFor(repo.tools, free);
      if (typeof usual === "string") {
        problems.push(usual);
        continue;
      }
      try {
        const known = [...this.o.tools, ...free.flatMap((w) => w.tools.map((t) => t.name))];
        for (const [run, job] of await this.queued(repo.name, known)) {
          if (room <= 0 || signal.aborted) break;
          const tools = this.toolsFor([...repo.tools, ...toolLabels(job)], free);
          if (typeof tools === "string") {
            problems.push(tools);
            continue;
          }
          if (await this.offer(repo, tools, run, job)) room--;
        }
      } catch (e) {
        note(e);
      }
    }
    return [...new Set(problems)].join("; ");
  }

  /** Says in a repository whether a worker is free: at once when that changes, or before it runs out. */
  private async tell(repo: string, free: Worker[]): Promise<string> {
    const state = freeState(free, Date.now());
    const what = state.until ? state.tools.join() : "none";
    const last = this.told.get(repo);
    if (last?.what === what && Date.now() < last.again) return last.problem;
    const body = { name: FREE_VARIABLE, value: JSON.stringify(state) };
    const all = `/repos/${repo}/actions/variables`;
    let problem = "";
    try {
      await this.call("PATCH", `${all}/${FREE_VARIABLE}`, body).catch((e: GithubError) => {
        if (e.status !== 404) throw e;
        return this.call("POST", all, body);
      });
    } catch (e) {
      // Jobs still run on workers. Only the choice in workflows then falls to GitHub's machines.
      problem = `can't tell workflows whether a worker is free: ${(e as Error).message}`;
    }
    this.told.set(repo, { what, again: Date.now() + FREE_MS / 2, problem });
    return problem;
  }

  private toolsFor(names: string[], free: Worker[]): string[] | string {
    const have = (t: string) => free.some((w) => w.tools.some((x) => x.name === t));
    const missing = ["github-runner", ...names].filter((t) => !have(t));
    if (missing.length > 0) return `add ${missing.join(", ")} under Build tools first`;
    // Useful for almost every job, but not needed.
    const git = have("git") ? ["git"] : [];
    return [...new Set(["github-runner", ...git, ...names])];
  }

  private async runs(repo: string, status: string): Promise<WorkflowRun[]> {
    const to = `/repos/${repo}/actions/runs?status=${status}&per_page=50`;
    return (await this.call<{ workflow_runs: WorkflowRun[] }>("GET", to)).workflow_runs;
  }

  private async jobsOf(repo: string, run: number): Promise<WorkflowJob[]> {
    const to = `/repos/${repo}/actions/runs/${run}/jobs?filter=latest&per_page=100`;
    return (await this.call<{ jobs: WorkflowJob[] }>("GET", to)).jobs;
  }

  /** Queued jobs that want us and may run. A run in progress can have some too. */
  private async queued(repo: string, known: string[]): Promise<[WorkflowRun, WorkflowJob][]> {
    const runs = [...(await this.runs(repo, "queued")), ...(await this.runs(repo, "in_progress"))];
    const out: [WorkflowRun, WorkflowJob][] = [];
    for (const run of runs.filter((r) => mayRun(repo, r)).toReversed())
      for (const job of await this.jobsOf(repo, run.id))
        if (wants(job, known)) out.push([run, job]);
    return out;
  }

  private async offer(
    repo: Repo,
    tools: string[],
    run: WorkflowRun,
    job: WorkflowJob,
  ): Promise<boolean> {
    const before = this.tried.get(job.id);
    if (before && Date.now() < before.after) return false;
    if ([...this.live.values()].some((l) => l.forJob === job.id)) return false;
    const times = (before?.times ?? 0) + 1;
    const pause = RETRY_MINUTES[Math.min(times, RETRY_MINUTES.length) - 1];
    this.tried.set(job.id, { times, after: Date.now() + pause * 60_000 });
    if (this.tried.size > 500) this.tried.delete(this.tried.keys().next().value!);

    const name = `frogg-worker-${randomBytes(5).toString("hex")}`;
    const reply = await this.call<{ runner: { id: number }; encoded_jit_config: string }>(
      "POST",
      `/repos/${repo.name}/actions/runners/generate-jitconfig`,
      {
        name,
        runner_group_id: 1,
        labels: [...LABELS, ...toolLabels(job)],
        work_folder: "_work",
      },
    );
    const made: Made = { repo: repo.name, id: reply.runner.id, name };
    this.made.push(made);
    await this.save();
    const program = this.o.os === "windows" ? "node.exe" : "node";
    const file = (path: string, text: string) => ({
      path,
      data: Buffer.from(text).toString("base64"),
    });
    let started: Job;
    try {
      started = await this.o.runners.submit({
        label: `${repo.name}: ${run.name ?? "workflow"}, ${job.name}`,
        os: this.o.os,
        arch: "x64",
        tools,
        command: [
          `\${tool:github-runner}/externals/node24/bin/${program}`,
          "start.js",
          "${tool:github-runner}",
        ],
        files: [file("start.js", this.o.scripts.start), file("hook.js", this.o.scripts.hook)],
        env: { FROGG_GITHUB_REPO: repo.name },
        secretEnv: { ACTIONS_RUNNER_INPUT_JITCONFIG: withoutUpdates(reply.encoded_jit_config) },
        // GitHub's own limit; `timeout-minutes` in the workflow sets a shorter one.
        timeLimitMinutes: 360,
        queueLimitMinutes: 10,
      });
    } catch (e) {
      await this.forget(made).catch(() => {});
      throw e;
    }
    const live: Live = { ...made, job: started.id, forJob: job.id, checked: false };
    this.live.set(started.id, live);
    this.o.log(`GitHub: made a runner for ${repo.name}, job ${job.id}`);
    void this.finish(live);
    return true;
  }

  /** Waits for the end, then removes the runner if GitHub still has it. */
  private async finish(live: Live): Promise<void> {
    let end: Job | null = null;
    while (!end) {
      try {
        const now = await this.o.runners.job(live.job);
        if (now.state === "ended") end = now;
      } catch (e) {
        // Gone with the hub, and its sandbox with it.
        if ((e as { status?: number }).status === 404) break;
      }
      if (!end) await sleep(Math.min(5000, this.o.everyMs));
    }
    this.live.delete(live.job);
    const how = end ? [end.reason, end.detail].filter(Boolean).join(": ") : "the hub restarted";
    this.o.log(`GitHub: the runner for ${live.repo} ended (${how})`);
    // One that ran its job is gone from GitHub already.
    await this.forget(live).catch(() => {});
  }

  /** Looks up which job a runner really got, a third check after the two before a step runs. */
  private async check(live: Live): Promise<void> {
    const job = await this.o.runners.job(live.job);
    if (job.state !== "running") return;
    for (const run of await this.runs(live.repo, "in_progress")) {
      const jobs = await this.jobsOf(live.repo, run.id);
      if (!jobs.some((j) => j.runner_id === live.id)) continue;
      live.checked = true;
      if (!mayRun(live.repo, run)) {
        this.o.log(`GitHub: ended a runner that got a ${run.event} job`);
        await this.o.runners.cancel(live.job);
      }
      return;
    }
  }

  /** Removes a runner we made, only if it is still that one and not at work. */
  private async forget(made: Made): Promise<void> {
    const to = `/repos/${made.repo}/actions/runners/${made.id}`;
    try {
      const now = await this.call<{ name: string; status: string; busy: boolean }>("GET", to);
      if (now.name === made.name) {
        // Tried again later.
        if (now.busy || now.status !== "offline") return;
        await this.call("DELETE", to);
      }
    } catch (e) {
      if ((e as GithubError).status !== 404) throw e;
    }
    this.made = this.made.filter((m) => m.id !== made.id || m.repo !== made.repo);
    await this.save();
  }

  private async tidy(): Promise<void> {
    const busy = new Set([...this.live.values()].map((l) => `${l.repo}/${l.id}`));
    for (const m of this.made) if (!busy.has(`${m.repo}/${m.id}`)) await this.forget(m);
  }
}

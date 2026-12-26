import { execFile } from "node:child_process";
import { promisify } from "node:util";
import { brand } from "@frogg/branding";

/** `gh <args>`, its standard output. */
export type Gh = (args: string[]) => Promise<string>;

export interface WatchOptions {
  repo?: string;
  branch?: string;
  /** A workflow the run starts, waited for as well once the run has passed. */
  next?: string;
  /** Seconds between looks. */
  interval: number;
  /** Minutes to wait before giving up; 0 for no limit. */
  timeout: number;
}

export interface WatchedRun {
  id: string;
  workflow: string;
  title: string;
  conclusion: string;
  url: string;
  minutes: number;
  failed: { job: string; step: string | null; log: string[] }[];
}

export interface WatchDeps {
  gh: Gh;
  sleep: (ms: number) => Promise<void>;
  now: () => number;
}

interface Job {
  databaseId: number;
  name: string;
  conclusion: string | null;
  steps?: { name: string; conclusion: string | null }[];
}

interface Run {
  databaseId: number;
  workflowName: string;
  displayTitle: string;
  status: string;
  conclusion: string | null;
  url: string;
  headBranch: string;
  createdAt: string;
  updatedAt: string;
  jobs?: Job[];
}

const LIST_FIELDS = "databaseId,workflowName,status,createdAt";
const RUN_FIELDS =
  "databaseId,workflowName,displayTitle,status,conclusion,url,headBranch,createdAt,updatedAt";
/** Failed looks in a row before giving up: GitHub or the network may be away for a while. */
const MAX_FAILURES = 10;
/** How long a run that the first one starts may take to appear. */
const THEN_APPEARS_MS = 5 * 60_000;
const LOG_LINES = 15;
const LOG_JOBS = 3;

const runGh = promisify(execFile);

export const defaultDeps: WatchDeps = {
  gh: async (args) => {
    const { stdout } = await runGh("gh", args, { maxBuffer: 256 * 1024 * 1024 });
    return stdout;
  },
  sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  now: () => Date.now(),
};

/** A run's id and repository from what the user named it by: its number or its address. */
export function parseRun(value: string): { id: string; repo?: string } {
  if (/^\d+$/.test(value)) return { id: value };
  const match = /^https?:\/\/([^/]+)\/([^/]+\/[^/]+)\/actions\/runs\/(\d+)/.exec(value);
  if (!match) throw new Error(`Not a run number or address: ${value}`);
  const [, host, repo, id] = match;
  return { id, repo: host === "github.com" ? repo : `${host}/${repo}` };
}

/** The lines of a job's log that say what went wrong: its errors, else how it ended. */
export function tellingLines(log: string, max = LOG_LINES): string[] {
  const lines = log
    .split("\n")
    .map((line) =>
      line
        .replace(/^\uFEFF?\d{4}-\d\d-\d\dT[\d:.]+Z ?/, "")
        // eslint-disable-next-line no-control-regex
        .replace(/\u001b\[[\d;]*m/g, "")
        .trimEnd(),
    )
    .filter((line) => line !== "");
  // What follows the first failure is clean-up.
  const end = lines.findIndex((line) => line.startsWith("##[error]Process completed"));
  const kept = (end >= 0 ? lines.slice(0, end) : lines).filter(
    (line) => !/^##\[(group|endgroup|debug)\]/.test(line),
  );
  // With what comes right after an error, which is often the reason.
  const isError = (line: string | undefined) =>
    line !== undefined &&
    /^##\[error\]|^error(\[|:)|\bFAILED\b|^not ok|\bError:|^\s+error: |panicked at|✗|✖/.test(line);
  const errors = kept.filter((line, at) =>
    [line, kept[at - 1], kept[at - 2]].some((near) => isError(near)),
  );
  return (errors.length > 0 ? errors.slice(0, max) : kept.slice(-max)).map((line) =>
    line.replace(/^##\[error\]/, "").slice(0, 300),
  );
}

/** `gh api` takes no `--repo`; the placeholders stand for the current directory's. */
function jobLogArgs(repo: string | undefined, job: number): string[] {
  const parts = (repo ?? "{owner}/{repo}").split("/");
  const host = parts.length > 2 ? ["--hostname", parts[0]] : [];
  return ["api", ...host, `repos/${parts.slice(-2).join("/")}/actions/jobs/${job}/logs`];
}

export async function watchRun(
  value: string | undefined,
  options: WatchOptions,
  deps: WatchDeps = defaultDeps,
): Promise<WatchedRun[]> {
  const named = value === undefined ? undefined : parseRun(value);
  const repo = options.repo ?? named?.repo;
  const inRepo = repo ? ["--repo", repo] : [];
  const deadline = options.timeout > 0 ? deps.now() + options.timeout * 60_000 : Infinity;
  const pause = () => {
    if (deps.now() >= deadline) {
      throw new Error(`Still running after ${options.timeout} minutes`);
    }
    return deps.sleep(options.interval * 1000);
  };

  const list = async (filter: string[]): Promise<Run[]> =>
    JSON.parse(
      await deps.gh(["run", "list", ...inRepo, ...filter, "--limit", "20", "--json", LIST_FIELDS]),
    );

  const settle = async (id: string): Promise<Run> => {
    let failures = 0;
    for (;;) {
      try {
        const run: Run = JSON.parse(
          await deps.gh(["run", "view", id, ...inRepo, "--json", RUN_FIELDS]),
        );
        failures = 0;
        if (run.status === "completed") return run;
      } catch (error) {
        // The first look says whether the run exists at all.
        failures += 1;
        const missing = /not found|HTTP 404|auth login|ENOENT/i.test(String(error));
        if (missing || failures >= MAX_FAILURES) throw error;
      }
      await pause();
    }
  };

  const report = async (run: Run): Promise<WatchedRun> => {
    const out: WatchedRun = {
      id: String(run.databaseId),
      workflow: run.workflowName,
      title: run.displayTitle,
      conclusion: run.conclusion || "unknown",
      url: run.url,
      minutes: Math.round((Date.parse(run.updatedAt) - Date.parse(run.createdAt)) / 60_000),
      failed: [],
    };
    if (out.conclusion === "success") return out;
    const { jobs = [] }: { jobs?: Job[] } = JSON.parse(
      await deps.gh(["run", "view", out.id, ...inRepo, "--json", "jobs"]),
    );
    const failed = jobs.filter((job) => /failure|timed_out/.test(job.conclusion ?? ""));
    for (const [index, job] of failed.entries()) {
      const step = job.steps?.find((s) => /failure|timed_out/.test(s.conclusion ?? ""));
      let log: string[] = [];
      if (index < LOG_JOBS) {
        // Best effort: the outcome stands without it. Not `run view --log-failed`, which can
        // print nothing for a run with many jobs.
        log = await deps
          .gh(jobLogArgs(repo, job.databaseId))
          .then((text) => tellingLines(text))
          .catch(() => []);
      }
      out.failed.push({ job: job.name, step: step?.name ?? null, log });
    }
    return out;
  };

  let id = named?.id;
  if (id === undefined) {
    const branch = options.branch ?? (await runGit(["rev-parse", "--abbrev-ref", "HEAD"])).trim();
    const runs = await list(["--branch", branch]);
    const newest = runs.find((run) => run.status !== "completed") ?? runs[0];
    if (!newest) throw new Error(`No runs on ${branch}`);
    id = String(newest.databaseId);
  }
  const first = await settle(id);
  const results = [await report(first)];
  if (options.next && first.conclusion === "success") {
    const appears = deps.now() + THEN_APPEARS_MS;
    const filter = ["--workflow", options.next, "--branch", first.headBranch];
    for (;;) {
      const runs = await list(filter).catch((): Run[] => []);
      // Newest first: the one it started is the oldest since.
      const next = runs.findLast((run) => Date.parse(run.createdAt) > Date.parse(first.createdAt));
      if (next) {
        results.push(await report(await settle(String(next.databaseId))));
        break;
      }
      if (deps.now() >= appears) throw new Error(`${options.next} did not start`);
      await pause();
    }
  }
  return results;
}

async function runGit(args: string[]): Promise<string> {
  const { stdout } = await runGh("git", args);
  return stdout;
}

export function describeRun(run: WatchedRun): string {
  const words: Record<string, string> = { success: "passed", failure: "failed" };
  const verdict = words[run.conclusion] ?? run.conclusion.replaceAll("_", " ");
  const lines = [`${run.workflow} (${run.title}): ${verdict} after ${run.minutes}m`, run.url];
  for (const { job, step, log } of run.failed) {
    lines.push("", `Failed: ${job}${step ? ` / ${step}` : ""}`, ...log.map((line) => `  ${line}`));
  }
  return lines.join("\n");
}

function positive(value: string | undefined, fallback: number, name: string): number {
  const parsed = value === undefined ? fallback : Number(value);
  if (!Number.isFinite(parsed) || parsed < 0) throw new Error(`Invalid ${name}: ${value}`);
  return parsed;
}

/** Silent until the run is over. Exit code 0: passed, 1: did not pass, 2: could not watch it. */
export async function runCiWatchCommand(
  run: string | undefined,
  options: { [key: string]: unknown },
): Promise<void> {
  const text = (key: string) => options[key] as string | undefined;
  try {
    const results = await watchRun(run, {
      repo: text("repo"),
      branch: text("branch"),
      next: text("then"),
      interval: Math.max(5, positive(text("interval"), 30, "interval")),
      timeout: positive(text("timeout"), 0, "timeout"),
    });
    const json = options.json === true || options.format === "json";
    console.log(json ? JSON.stringify(results, null, 2) : results.map(describeRun).join("\n\n"));
    process.exitCode = results.every((r) => r.conclusion === "success") ? 0 : 1;
  } catch (error) {
    const missing = (error as { code?: unknown }).code === "ENOENT";
    // What gh said, rather than the command line that failed.
    const said = (error as { stderr?: unknown }).stderr;
    const message = error instanceof Error ? error.message : String(error);
    const reason = (typeof said === "string" && said.trim()) || message.trim();
    console.error(
      missing
        ? `${brand.cliName} ci watch needs the GitHub CLI (gh), signed in: https://cli.github.com`
        : `Could not watch the run: ${reason}`,
    );
    process.exitCode = 2;
  }
}

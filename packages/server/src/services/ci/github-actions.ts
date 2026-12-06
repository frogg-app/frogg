import { z } from "zod";
import { parse as parseYaml } from "yaml";
import type { CiJob, CiRun, CiRunHistoryEntry } from "@frogg/protocol/messages";

/** `gh api <path>` for the checkout, parsed as JSON. `{owner}/{repo}` resolve from the remote. */
export type GitHubApiGet = (path: string) => Promise<unknown>;

const StepSchema = z.object({
  name: z.string(),
  status: z.string(),
  conclusion: z.string().nullable().optional(),
  started_at: z.string().nullable().optional(),
  completed_at: z.string().nullable().optional(),
});

const JobSchema = z.object({
  id: z.number(),
  name: z.string(),
  status: z.string(),
  conclusion: z.string().nullable().optional(),
  created_at: z.string().nullable().optional(),
  started_at: z.string().nullable().optional(),
  completed_at: z.string().nullable().optional(),
  html_url: z.string().nullable().optional(),
  runner_name: z.string().nullable().optional(),
  runner_group_name: z.string().nullable().optional(),
  labels: z.array(z.string()).optional(),
  steps: z.array(StepSchema).optional(),
});

const RunSchema = z.object({
  id: z.number(),
  name: z.string().nullable().optional(),
  workflow_id: z.number(),
  path: z.string().nullable().optional(),
  head_sha: z.string().nullable().optional(),
  run_number: z.number(),
  event: z.string().nullable().optional(),
  status: z.string().nullable().optional(),
  conclusion: z.string().nullable().optional(),
  html_url: z.string().nullable().optional(),
  head_branch: z.string().nullable().optional(),
  run_started_at: z.string().nullable().optional(),
  updated_at: z.string().nullable().optional(),
});

const RunsResponseSchema = z.object({ workflow_runs: z.array(RunSchema) });
const JobsResponseSchema = z.object({ jobs: z.array(JobSchema) });

/**
 * One run per workflow *per branch*: the newest, since older ones on the same branch are
 * superseded. The pane lists the whole project rather than only the checkout's branch, so the
 * cap is on runs rather than workflows.
 */
const MAX_RUNS = 20;

/**
 * GitHub reports `status` and, once completed, `conclusion`. The pane speaks one vocabulary for
 * every provider, so both collapse into it here.
 */
export function mapGitHubStatus(
  status: string | null | undefined,
  conclusion?: string | null
) {
  switch (status) {
    case "completed":
      switch (conclusion) {
        case "success":
          return "success";
        case "cancelled":
          return "cancelled";
        case "skipped":
        case "neutral":
          return "skipped";
        default:
          return "failure";
      }
    case "in_progress":
      return "running";
    default:
      return "queued";
  }
}

function toJob(job: z.infer<typeof JobSchema>): CiJob {
  const status = mapGitHubStatus(job.status, job.conclusion);
  const steps = (job.steps ?? []).map((step) => ({
    name: step.name,
    status: mapGitHubStatus(step.status, step.conclusion),
    startedAt: step.started_at ?? null,
    completedAt: step.completed_at ?? null,
  }));
  let progress: number | null;
  if (status === "queued") progress = 0;
  else if (status !== "running") progress = 1;
  else if (steps.length === 0) progress = null;
  else
    progress =
      steps.filter(
        (step) => step.status !== "queued" && step.status !== "running"
      ).length / steps.length;
  const hosted = job.runner_group_name === "GitHub Actions";
  return {
    id: `githubActions:job:${job.id}`,
    name: job.name,
    status,
    progress,
    startedAt: job.started_at ?? null,
    completedAt: job.completed_at ?? null,
    url: job.html_url ?? null,
    runner: job.runner_name
      ? { name: job.runner_name, hosted, labels: job.labels ?? [] }
      : null,
    steps,
    createdAt: job.created_at ?? null,
  };
}

export function summarizeRunProgress(
  status: string,
  jobs: CiJob[]
): number | null {
  if (status !== "running" && status !== "queued") return 1;
  const known = jobs
    .map((job) => job.progress)
    .filter((value): value is number => value !== null);
  if (known.length === 0) return status === "queued" ? 0 : null;
  return known.reduce((sum, value) => sum + value, 0) / jobs.length;
}

/**
 * Jobs of a finished run never change, and GitHub run ids are globally unique, so they are kept
 * across polls. Without this every poll fanned out one jobs request per run (up to 20 at once),
 * which tripped GitHub's secondary rate limit for everything else on the machine using `gh`.
 */
const completedJobsCache = new Map<
  number,
  { updatedAt: string | null; jobs: CiJob[] }
>();
const COMPLETED_JOBS_CACHE_LIMIT = 500;
/** Jobs requests in flight at once; GitHub's secondary limit punishes concurrency. */
const JOBS_CONCURRENCY = 4;

export function clearGitHubActionsJobsCache(): void {
  completedJobsCache.clear();
}

async function mapWithConcurrency<T, R>(
  items: T[],
  limit: number,
  fn: (item: T) => Promise<R>
): Promise<R[]> {
  const results: R[] = [];
  let next = 0;
  const workers = Array.from(
    { length: Math.min(limit, items.length) },
    async () => {
      while (next < items.length) {
        const index = next++;
        results[index] = await fn(items[index] as T);
      }
    }
  );
  await Promise.all(workers);
  return results;
}

/**
 * Every workflow run in the project, newest per workflow and branch. `filter` narrows the listing
 * with GitHub's own query parameters (`head_sha`, `branch`), which the CI run watcher uses to
 * ask only for the checkout's runs.
 */
export async function listGitHubActionsRuns(input: {
  api: GitHubApiGet;
  filter?: { headSha?: string; branch?: string };
}): Promise<CiRun[]> {
  const params = new URLSearchParams({ per_page: input.filter ? "30" : "100" });
  if (input.filter?.headSha) params.set("head_sha", input.filter.headSha);
  if (input.filter?.branch) params.set("branch", input.filter.branch);
  const runsResponse = RunsResponseSchema.parse(
    await input.api(`repos/{owner}/{repo}/actions/runs?${params.toString()}`)
  );
  const latestPerWorkflow = new Map<string, z.infer<typeof RunSchema>>();
  for (const run of runsResponse.workflow_runs) {
    const key = `${run.workflow_id}:${run.head_branch ?? ""}`;
    if (!latestPerWorkflow.has(key)) latestPerWorkflow.set(key, run);
  }
  const runs = [...latestPerWorkflow.values()].slice(0, MAX_RUNS);
  const historyByKey = new Map<string, CiRunHistoryEntry[]>();
  for (const run of runsResponse.workflow_runs) {
    const key = `${run.workflow_id}:${run.head_branch ?? ""}`;
    const status = mapGitHubStatus(run.status, run.conclusion);
    if (status === "running" || status === "queued") continue;
    const list = historyByKey.get(key) ?? [];
    if (list.length >= HISTORY_LIMIT) continue;
    list.push({
      number: run.run_number,
      status,
      durationSec: secondsBetween(run.run_started_at, run.updated_at),
    });
    historyByKey.set(key, list);
  }
  return mapWithConcurrency(runs, JOBS_CONCURRENCY, async (run) => {
    const status = mapGitHubStatus(run.status, run.conclusion);
    const finished = status !== "running" && status !== "queued";
    const updatedAt = run.updated_at ?? null;
    const cached = completedJobsCache.get(run.id);
    let jobs: CiJob[];
    if (finished && cached && cached.updatedAt === updatedAt) {
      jobs = cached.jobs;
    } else {
      const jobsResponse = JobsResponseSchema.parse(
        await input.api(
          `repos/{owner}/{repo}/actions/runs/${run.id}/jobs?per_page=100&filter=latest`
        )
      );
      jobs = jobsResponse.jobs.map(toJob);
      if (finished) {
        completedJobsCache.delete(run.id);
        completedJobsCache.set(run.id, { updatedAt, jobs });
        if (completedJobsCache.size > COMPLETED_JOBS_CACHE_LIMIT) {
          const oldest = completedJobsCache.keys().next().value;
          if (oldest !== undefined) completedJobsCache.delete(oldest);
        }
      } else {
        completedJobsCache.delete(run.id);
      }
    }
    const graph = await loadWorkflowGraph(input.api, run.path, run.head_sha);
    if (graph) jobs = applyNeeds(jobs, graph);
    const key = `${run.workflow_id}:${run.head_branch ?? ""}`;
    const history = (historyByKey.get(key) ?? []).filter(
      (h) => h.number !== run.run_number
    );
    return {
      id: `githubActions:run:${run.id}`,
      provider: "githubActions",
      pipeline: run.name ?? "Workflow",
      branch: run.head_branch ?? null,
      headSha: run.head_sha ?? null,
      number: run.run_number,
      trigger: run.event ?? null,
      status,
      progress: summarizeRunProgress(status, jobs),
      startedAt: run.run_started_at ?? null,
      completedAt:
        status === "running" || status === "queued"
          ? null
          : run.updated_at ?? null,
      url: run.html_url ?? null,
      jobs,
      history,
    } satisfies CiRun;
  });
}

/** `gh api <path>` for the checkout, returned as text (job logs are plain text, not JSON). */
export type GitHubApiGetText = (path: string) => Promise<string>;

const JOB_ID_PREFIX = "githubActions:job:";

/** The numeric GitHub job id inside a `githubActions:job:<id>` CI job id, or null. */
export function parseGitHubActionsJobId(id: string): number | null {
  if (!id.startsWith(JOB_ID_PREFIX)) return null;
  const value = Number(id.slice(JOB_ID_PREFIX.length));
  return Number.isSafeInteger(value) && value > 0 ? value : null;
}

// oxlint-disable-next-line no-control-regex
const ANSI_ESCAPE = /\u001b\[[0-9;]*[A-Za-z]/g;
const LINE_TIMESTAMP = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z /;

/**
 * A job log as an agent should read it: without the per-line ISO timestamps and
 * terminal colour codes GitHub keeps, which roughly double the token count and
 * carry nothing a reader needs.
 */
export function cleanGitHubActionsLog(raw: string): string {
  return raw
    .replace(/^﻿/, "")
    .split(/\r?\n/)
    .map((line) => line.replace(LINE_TIMESTAMP, "").replace(ANSI_ESCAPE, ""))
    .join("\n");
}

export async function fetchGitHubActionsJobLog(input: {
  apiText: GitHubApiGetText;
  jobId: number;
}): Promise<string> {
  const raw = await input.apiText(
    `repos/{owner}/{repo}/actions/jobs/${input.jobId}/logs`
  );
  return cleanGitHubActionsLog(raw);
}

/** Earlier finished runs kept per workflow and branch, for the inspector's history. */
const HISTORY_LIMIT = 20;
/** Trailing log lines the inspector asks for by default, and the most it may ask for. */
const LOG_TAIL_DEFAULT = 60;
const LOG_TAIL_MAX = 500;

function secondsBetween(
  a: string | null | undefined,
  b: string | null | undefined
): number | null {
  if (!a || !b) return null;
  const d = (Date.parse(b) - Date.parse(a)) / 1000;
  return Number.isFinite(d) && d >= 0 ? d : null;
}

/** The last `count` non-empty lines of a log. */
export function tailLines(text: string, count?: number): string[] {
  const n = Math.min(Math.max(1, count ?? LOG_TAIL_DEFAULT), LOG_TAIL_MAX);
  const lines = text.split("\n");
  while (lines.length > 0 && lines[lines.length - 1]?.trim() === "")
    lines.pop();
  return lines.slice(-n);
}

/**
 * A workflow's jobs as GitHub names them, with what each waits on. A reusable-workflow call
 * expands into its callee's jobs, named `caller / callee` the way GitHub shows them.
 */
export interface WorkflowNode {
  /** The displayed job name; `${{ … }}` expressions become wildcards. */
  pattern: RegExp;
  /** Indices of the nodes this one waits on. */
  needs: number[];
}

const WORKFLOW_YAML_CACHE_LIMIT = 200;
const workflowYamlCache = new Map<string, unknown | null>();

async function fetchWorkflowYaml(
  api: GitHubApiGet,
  path: string,
  ref: string
): Promise<unknown | null> {
  const key = `${path}@${ref}`;
  if (workflowYamlCache.has(key)) return workflowYamlCache.get(key) ?? null;
  let parsed: unknown | null = null;
  try {
    const res = (await api(
      `repos/{owner}/{repo}/contents/${path
        .split("/")
        .map(encodeURIComponent)
        .join("/")}?ref=${encodeURIComponent(ref)}`
    )) as { content?: string; encoding?: string } | null;
    if (res?.content && res.encoding === "base64") {
      parsed = parseYaml(Buffer.from(res.content, "base64").toString("utf8"));
    }
  } catch {
    parsed = null;
  }
  workflowYamlCache.set(key, parsed);
  if (workflowYamlCache.size > WORKFLOW_YAML_CACHE_LIMIT) {
    const oldest = workflowYamlCache.keys().next().value;
    if (oldest !== undefined) workflowYamlCache.delete(oldest);
  }
  return parsed;
}

function escapeRegex(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** A display-name template as a pattern: expressions match anything, a matrix suffix is allowed. */
function namePattern(template: string): RegExp {
  const parts = template.split(/\$\{\{[^}]*\}\}/).map(escapeRegex);
  return new RegExp(`^${parts.join(".*")}(?: \\(.*\\))?$`);
}

type JobsMap = Record<
  string,
  { name?: unknown; needs?: unknown; uses?: unknown }
>;

function jobsOf(doc: unknown): JobsMap | null {
  const jobs = (doc as { jobs?: unknown } | null)?.jobs;
  return jobs && typeof jobs === "object" ? (jobs as JobsMap) : null;
}

function needsOf(job: { needs?: unknown }): string[] {
  if (typeof job.needs === "string") return [job.needs];
  return Array.isArray(job.needs)
    ? job.needs.filter((n): n is string => typeof n === "string")
    : [];
}

/**
 * Flatten a workflow (and the local reusable workflows it calls, one level deep) into nodes.
 * Returns null when the file cannot be read, so the run is shown without dependencies.
 */
export async function loadWorkflowGraph(
  api: GitHubApiGet,
  path: string | null | undefined,
  ref: string | null | undefined
): Promise<WorkflowNode[] | null> {
  if (!path || !ref) return null;
  const jobs = jobsOf(await fetchWorkflowYaml(api, path, ref));
  if (!jobs) return null;
  const callees = new Map<string, JobsMap | null>();
  for (const job of Object.values(jobs)) {
    const uses = typeof job.uses === "string" ? job.uses : null;
    if (uses?.startsWith("./") && !callees.has(uses)) {
      callees.set(
        uses,
        jobsOf(
          await fetchWorkflowYaml(api, uses.slice(2).split("@")[0] ?? "", ref)
        )
      );
    }
  }
  return buildWorkflowGraph(jobs, callees);
}

/** The pure half of `loadWorkflowGraph`, for tests. */
export function buildWorkflowGraph(
  jobs: JobsMap,
  callees: Map<string, JobsMap | null>
): WorkflowNode[] {
  const nodes: WorkflowNode[] = [];
  // Every outer job key → the node indices it stands for (one, or a callee's whole set).
  const byKey = new Map<string, number[]>();
  const pending: Array<{
    index: number;
    outer: string[];
    inner: Array<{ map: Map<string, number[]>; key: string }>;
  }> = [];
  for (const [key, job] of Object.entries(jobs)) {
    const display = typeof job.name === "string" ? job.name : key;
    const callee =
      typeof job.uses === "string" ? callees.get(job.uses) : undefined;
    if (callee) {
      const innerKeys = new Map<string, number[]>();
      const created: number[] = [];
      for (const [ik, ij] of Object.entries(callee)) {
        const idisplay = typeof ij.name === "string" ? ij.name : ik;
        const index =
          nodes.push({
            pattern: namePattern(`${display} / ${idisplay}`),
            needs: [],
          }) - 1;
        innerKeys.set(ik, [index]);
        created.push(index);
        const innerNeeds = needsOf(ij);
        pending.push({
          index,
          outer: innerNeeds.length === 0 ? needsOf(job) : [],
          inner: innerNeeds.map((k) => ({ map: innerKeys, key: k })),
        });
      }
      byKey.set(key, created);
    } else {
      const index =
        nodes.push({ pattern: namePattern(display), needs: [] }) - 1;
      byKey.set(key, [index]);
      pending.push({ index, outer: needsOf(job), inner: [] });
    }
  }
  for (const p of pending) {
    const deps = new Set<number>();
    for (const k of p.outer) for (const i of byKey.get(k) ?? []) deps.add(i);
    for (const { map, key } of p.inner)
      for (const i of map.get(key) ?? []) deps.add(i);
    deps.delete(p.index);
    nodes[p.index]!.needs = [...deps];
  }
  return nodes;
}

/** Fill each job's `needs` with the ids of the run's jobs its workflow node waits on. */
export function applyNeeds(jobs: CiJob[], graph: WorkflowNode[]): CiJob[] {
  const nodeOf = jobs.map((job) =>
    graph.findIndex((n) => n.pattern.test(job.name))
  );
  const jobsOfNode = new Map<number, string[]>();
  nodeOf.forEach((n, i) => {
    if (n < 0) return;
    const list = jobsOfNode.get(n) ?? [];
    list.push(jobs[i]!.id);
    jobsOfNode.set(n, list);
  });
  return jobs.map((job, i) => {
    const n = nodeOf[i]!;
    if (n < 0) return job;
    const needs = graph[n]!.needs.flatMap((d) => jobsOfNode.get(d) ?? []);
    return { ...job, needs };
  });
}

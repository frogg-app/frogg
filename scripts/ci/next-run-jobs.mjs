// Job bookkeeping for frogg-next.yml runs (docs/plans/frogg-next-release-flow.md).
//
//   wait-core --repo OWNER/REPO --run ID --jobs "rust client / check,daemon / daemon bundle linux-x64"
//     Waits until every named job of this run has passed. The cut runs as soon as the gates and the
//     core artifacts are ready; slower jobs keep building and the release attaches them later.
//     Exits non-zero as soon as one of them fails, is cancelled or is skipped.
//
//   cancel-superseded --repo OWNER/REPO --run ID
//     Cancels older frogg-next push runs that this run supersedes, unless they have started their
//     cut: a run that cut keeps building the assets its release is still waiting for.
//
// Needs GH_TOKEN (actions: write for cancel-superseded).
import { execFileSync } from "node:child_process";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { fileURLToPath } from "node:url";

export const WORKFLOW = "frogg-next.yml";
export const BRANCH = "frogg-next";
export const CUT_JOB = "cut frogg next";
export const CUT_STEP = "Cut and push the Frogg Next prerelease";

/**
 * Where the named jobs stand: `ready` when all passed, `failed` (with the culprits) when any
 * finished otherwise, else `pending`. A job that has not appeared yet is pending.
 * @param {{ name: string, status: string, conclusion: string | null }[]} jobs
 * @param {string[]} names
 * @returns {{ state: "ready" | "pending" | "failed", failed: string[], pending: string[] }}
 */
export function coreJobsState(jobs, names) {
  const failed = [];
  const pending = [];
  for (const name of names) {
    const job = jobs.find((entry) => entry.name === name);
    if (!job || job.status !== "completed") pending.push(name);
    else if (job.conclusion !== "success") failed.push(`${name} (${job.conclusion})`);
  }
  if (failed.length) return { state: "failed", failed, pending };
  return { state: pending.length ? "pending" : "ready", failed, pending };
}

/**
 * Whether a run has started cutting: its cut step is running or has run.
 * @param {{ name: string, steps?: { name: string, status: string, conclusion: string | null }[] }[]} jobs
 */
export function hasStartedCut(jobs) {
  const step = jobs
    .find((job) => job.name === CUT_JOB)
    ?.steps?.find((entry) => entry.name === CUT_STEP);
  if (!step) return false;
  if (step.status === "in_progress") return true;
  return step.status === "completed" && step.conclusion !== "skipped";
}

/**
 * Older unfinished frogg-next push runs to cancel. Manual runs are never cancelled: they are
 * release requests.
 * @param {{ self: { id: number, run_number: number },
 *   runs: { id: number, run_number: number, event: string, status: string, head_branch: string }[],
 *   jobsByRun: Map<number, Parameters<typeof hasStartedCut>[0]> }} input
 * @returns {number[]}
 */
export function supersededRuns({ self, runs, jobsByRun }) {
  return runs
    .filter(
      (run) =>
        run.id !== self.id &&
        run.run_number < self.run_number &&
        run.event === "push" &&
        run.head_branch === BRANCH &&
        run.status !== "completed" &&
        !hasStartedCut(jobsByRun.get(run.id) ?? []),
    )
    .map((run) => run.id);
}

function option(args, name) {
  const index = args.indexOf(name);
  return index === -1 ? "" : (args[index + 1] ?? "");
}

function gh(args) {
  return execFileSync("gh", args, { encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
}

function runJobs(repo, runId) {
  return JSON.parse(
    gh(["api", "--paginate", "--slurp", `repos/${repo}/actions/runs/${runId}/jobs?per_page=100`]),
  ).flatMap((page) => page.jobs);
}

async function waitCore(repo, runId, names) {
  for (;;) {
    const status = coreJobsState(runJobs(repo, runId), names);
    if (status.state === "ready") {
      process.stdout.write(`Core jobs passed: ${names.join(", ")}\n`);
      return;
    }
    if (status.state === "failed") {
      process.stdout.write(`::error::Core jobs did not pass: ${status.failed.join(", ")}\n`);
      process.exit(1);
    }
    process.stdout.write(`Waiting for ${status.pending.join(", ")}\n`);
    await sleep(30_000);
  }
}

function cancelSuperseded(repo, runId) {
  const self = JSON.parse(gh(["api", `repos/${repo}/actions/runs/${runId}`]));
  const runs = JSON.parse(
    gh([
      "api",
      `repos/${repo}/actions/workflows/${WORKFLOW}/runs?branch=${BRANCH}&event=push&per_page=50`,
    ]),
  ).workflow_runs;
  const jobsByRun = new Map();
  for (const run of runs) {
    if (run.status !== "completed" && run.id !== self.id) {
      jobsByRun.set(run.id, runJobs(repo, run.id));
    }
  }
  for (const id of supersededRuns({ self, runs, jobsByRun })) {
    process.stdout.write(`Cancelling run ${id}: superseded by ${self.id}.\n`);
    try {
      gh(["api", "-X", "POST", `repos/${repo}/actions/runs/${id}/cancel`]);
    } catch {
      process.stdout.write(`::warning::Could not cancel run ${id} (it may have just finished).\n`);
    }
  }
}

async function main(argv) {
  const [command, ...args] = argv;
  const repo = option(args, "--repo");
  const runId = option(args, "--run");
  if (!repo || !/^\d+$/.test(runId)) throw new Error("usage: <command> --repo OWNER/REPO --run ID");
  if (command === "wait-core") {
    const names = option(args, "--jobs")
      .split(",")
      .map((name) => name.trim())
      .filter(Boolean);
    if (!names.length) throw new Error("wait-core needs --jobs");
    await waitCore(repo, runId, names);
  } else if (command === "cancel-superseded") {
    cancelSuperseded(repo, runId);
  } else {
    throw new Error(`Unknown command ${command}`);
  }
}

if (process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1])) {
  await main(process.argv.slice(2));
}

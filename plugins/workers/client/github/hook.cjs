// Runs inside the sandbox, as hook.js, before a job's first step (ACTIONS_RUNNER_HOOK_JOB_STARTED), with
// the runner's own Node. GitHub may hand a runner another queued job than the one it was made for, so
// this looks at the job that came.
//
// A hook that fails is not enough: steps with `if: always()` would still run. So on a refusal this ends
// the program that runs the steps and never returns; start.cjs then ends the sandbox.
// What a workflow sets under `env:` doesn't reach hooks, only what the runner says does.
const fs = require("node:fs");

/** Must match EVENTS in ../../src/github.ts. */
const EVENTS = new Set(["push", "workflow_dispatch", "schedule", "repository_dispatch", "release"]);

/** Why the job may not run; null when it may. */
function refusal(env) {
  const event = env.GITHUB_EVENT_NAME;
  if (!EVENTS.has(event)) return `${event || "unknown"} jobs do not run here`;
  const repo = (env.FROGG_GITHUB_REPO || "").toLowerCase();
  if (!repo || (env.GITHUB_REPOSITORY || "").toLowerCase() !== repo)
    return "the job is from another repository";
  if ((env.GITHUB_REF || "").startsWith("refs/pull/")) return "pull requests do not run here";
  const payload = JSON.parse(fs.readFileSync(env.GITHUB_EVENT_PATH, "utf8"));
  if (payload.pull_request) return "pull requests do not run here";
  const from = payload.repository && payload.repository.full_name;
  if (from && from.toLowerCase() !== repo) return "the job is from another repository";
  return null;
}

let why;
try {
  why = refusal(process.env);
} catch (e) {
  why = `could not read what started the job (${e.code || e.name})`;
}
if (why === null) {
  console.log("Frogg Worker: this job may run.");
  process.exit(0);
}
try {
  fs.writeFileSync(process.env.FROGG_REFUSED, why);
} catch {}
// start.cjs tries this script first.
if (process.env.FROGG_HOOK_TEST) process.exit(3);
console.log(`Frogg Worker refused this job: ${why}.`);
let ended = false;
try {
  process.kill(process.ppid, "SIGKILL");
  ended = true;
} catch {}
if (!ended) fs.writeFileSync(process.env.FROGG_JOB_STOP, why);
setInterval(() => {}, 1000);

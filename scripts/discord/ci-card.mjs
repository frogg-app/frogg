// Live CI card: turns GitHub Actions runs into card text with progress bars. The Discord side (posting,
// editing, card colours) stays in discord.mjs.
import { spawnSync } from "node:child_process";

const SHOWN = 8; // running jobs listed before "+N more"
const ms = (t) => (t && !t.startsWith("0001") ? Date.parse(t) : null);
const BAD = new Set(["failure", "timed_out", "startup_failure", "cancelled", "action_required"]);

export function bar(fraction, width = 10) {
  const n = Math.max(0, Math.min(width, Math.floor(fraction * width)));
  return "█".repeat(n) + "░".repeat(width - n);
}

export function mins(t) {
  const m = Math.floor(t / 60_000);
  if (m < 1) return "<1m";
  return m < 60 ? `${m}m` : `${Math.floor(m / 60)}h ${m % 60}m`;
}

// Fraction of a job done: against how long it took last time, else its finished steps. An unfinished
// job never shows full, however late it runs.
export function jobFraction(job, usual, now) {
  if (job.status === "completed") return 1;
  const start = ms(job.started_at);
  if (job.status !== "in_progress" || !start) return 0;
  const steps = job.steps ?? [];
  const guess = usual
    ? (now - start) / usual
    : steps.filter((s) => s.status === "completed").length / (steps.length || 1);
  return Math.max(0, Math.min(0.95, guess));
}

// Job name -> duration, from an earlier successful run.
export function durations(jobs = []) {
  const out = {};
  for (const j of jobs)
    if (j.conclusion === "success" && ms(j.started_at) && ms(j.completed_at))
      out[j.name] = ms(j.completed_at) - ms(j.started_at);
  return out;
}

const pct = (f) => `${Math.floor(f * 100)}%`.padStart(4);
const row = (f, rest) => `\`${bar(f)} ${pct(f)}\` ${rest}`;

function eta(left) {
  if (left === null) return "";
  if (left > 60_000) return `, about ${mins(left)} left`;
  return left > -60_000 ? ", nearly there" : ", longer than usual";
}

// One run as card lines. usual: { total, jobs } from the last successful run, or null.
export function runSection({ run, jobs, usual }, now) {
  const real = jobs.filter((j) => j.conclusion !== "skipped");
  const done = real.filter((j) => j.status === "completed");
  const bad = done.filter((j) => BAD.has(j.conclusion));
  const running = real.filter((j) => j.status === "in_progress");
  const waiting = real.length - done.length - running.length;
  const start = ms(run.run_started_at) ?? ms(run.created_at);
  const finished = run.status === "completed";
  const took = (finished ? ms(run.updated_at) : now) - start;
  const overall = finished
    ? 1
    : Math.min(0.95, usual?.total ? took / usual.total : done.length / (real.length || 1));
  const left = usual?.total ? usual.total - took : null;
  const time = finished
    ? `${run.conclusion === "success" ? "passed" : run.conclusion} in ${mins(took)}`
    : `${mins(took)}${eta(left)}`;
  const lines = [`**[${run.name}](<${run.html_url}>)** · ${time}`];
  if (!finished) lines.push(row(overall, "**overall**"));
  for (const j of bad) lines.push(`❌ [${j.name}](<${j.html_url}>)`);
  const by = running
    .map((j) => [j, jobFraction(j, usual?.jobs[j.name], now)])
    .sort((a, b) => b[1] - a[1]);
  for (const [j, f] of by.slice(0, SHOWN))
    lines.push(row(f, `${j.name} · ${mins(now - ms(j.started_at))}`));
  if (by.length > SHOWN) lines.push(`-# +${by.length - SHOWN} more running`);
  lines.push(`-# ${done.length - bad.length} passed${waiting ? ` · ${waiting} waiting` : ""}`);
  return lines.join("\n");
}

// The Release run a cut job started, if this run cut one: created while the cut job ran or just after.
export function cutWindow(jobs) {
  const cut = jobs.find((j) => /(^|\/ )cut /.test(j.name) && j.conclusion === "success");
  return cut ? { from: ms(cut.started_at), to: ms(cut.completed_at) + 120_000 } : null;
}

// What the whole card says. release: the published tag, once known. cutting: a cut landed but its
// Release run has not shown up yet.
export function view({ sections, release, cutting }, now) {
  const failed = sections.find(
    (s) => s.run.status === "completed" && s.run.conclusion !== "success",
  );
  const over = !cutting && sections.every((s) => s.run.status === "completed");
  const main = sections[0].run;
  let head = `${main.name} is running on ${main.head_branch}`;
  if (failed)
    head = `${failed.run.name} ${failed.run.conclusion === "cancelled" ? "was cancelled" : "failed"}`;
  else if (over) head = release ? `${release.replace(/^v/, "")} is ready` : `${main.name} passed`;
  let kind = over ? "done" : "progress";
  if (failed) kind = "error";
  return {
    over,
    head,
    kind,
    body: [head, ...sections.map((s) => runSection(s, now))].join("\n---\n"),
  };
}

// GitHub reads with ETags: an unchanged answer is a 304, which doesn't use up the hourly limit.
export function github(repo) {
  const r = spawnSync("gh", ["auth", "token"], { encoding: "utf8" });
  const token = r.stdout?.trim();
  if (!token) throw new Error("ci: gh is not signed in");
  const seen = new Map();
  return async (path) => {
    const old = seen.get(path);
    const res = await fetch(`https://api.github.com/repos/${repo}/${path}`, {
      headers: {
        Authorization: `Bearer ${token}`,
        Accept: "application/vnd.github+json",
        "User-Agent": "discord-triage",
        ...(old ? { "If-None-Match": old.etag } : {}),
      },
      signal: AbortSignal.timeout(20_000),
    });
    if (res.status === 304) return old.data;
    if (!res.ok) throw new Error(`GitHub ${path}: ${res.status}`);
    const data = await res.json();
    if (res.headers.get("etag")) seen.set(path, { etag: res.headers.get("etag"), data });
    return data;
  };
}

async function allJobs(gh, id) {
  const out = [];
  for (let page = 1; ; page++) {
    const { jobs } = await gh(`actions/runs/${id}/jobs?per_page=100&page=${page}`);
    out.push(...jobs);
    if (jobs.length < 100) return out;
  }
}

// How long this workflow usually takes: its last successful run, on the same branch if there is one.
async function usualFor(gh, run) {
  const base = `actions/workflows/${run.workflow_id}/runs?status=success&per_page=1`;
  for (const q of [`&branch=${encodeURIComponent(run.head_branch)}`, ""]) {
    const last = (await gh(base + q)).workflow_runs[0];
    if (!last) continue;
    return {
      total: ms(last.updated_at) - ms(last.run_started_at),
      jobs: durations(await allJobs(gh, last.id)),
    };
  }
  return null;
}

// A run id, or a workflow file: its newest run started in the last few minutes (gh workflow run
// returns before the run exists, so wait for it).
export async function findRun(gh, what, tries = 10) {
  if (/^\d+$/.test(what)) return what;
  for (let i = 0; i < tries; i++) {
    const { workflow_runs: runs } = await gh(
      `actions/workflows/${encodeURIComponent(what)}/runs?event=workflow_dispatch&per_page=1`,
    );
    if (runs[0] && Date.now() - ms(runs[0].created_at) < 5 * 60_000) return String(runs[0].id);
    await new Promise((r) => setTimeout(r, 3000));
  }
  throw new Error(`ci: no run of ${what} started in the last 5 minutes; pass the run id`);
}

// Returns a function that reads the run (and the Release run it cuts) and gives the current view.
export function tracker(gh, runId) {
  const usual = new Map();
  let releaseId;
  const section = async (id) => {
    const run = await gh(`actions/runs/${id}`);
    if (!usual.has(id)) usual.set(id, await usualFor(gh, run).catch(() => null));
    return { run, jobs: await allJobs(gh, id), usual: usual.get(id) };
  };
  return async () => {
    const sections = [await section(runId)];
    const { run, jobs } = sections[0];
    const win = run.path?.endsWith("/release.yml") ? null : cutWindow(jobs);
    if (win && !releaseId) {
      const { workflow_runs: runs } = await gh(
        `actions/workflows/release.yml/runs?branch=${encodeURIComponent(run.head_branch)}&per_page=10`,
      );
      releaseId = runs.findLast((r) => {
        const at = ms(r.created_at);
        return at >= win.from && at <= win.to;
      })?.id;
    }
    if (releaseId) sections.push(await section(releaseId));
    const last = sections.at(-1).run;
    let release;
    if (last.path?.endsWith("/release.yml") && last.conclusion === "success")
      // Old drafts list ahead of newer releases, so read a full page.
      release = (await gh("releases?per_page=100")).find(
        (r) => !r.draft && ms(r.published_at) >= ms(last.created_at),
      )?.tag_name;
    const now = Date.now();
    return view({ sections, release, cutting: !!win && !releaseId && now < win.to }, now);
  };
}

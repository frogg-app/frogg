// Decides whether a Frogg Next release may attach the artifacts its CI run already built instead
// of building them again.
//
// frogg-next.yml builds every push's Rust client bundles and daemon bundles at the version the cut
// will give it (stamp-version.mjs), uploads a `stamp-<version>` marker, and only after every
// gating job passes cuts `X.Y.Z-next.N` and dispatches release.yml with `ci-run=<its run id>`.
// The release reuses that run's artifacts only when all of these hold; otherwise it builds as it
// always did, so a mismatch costs time, never correctness:
//
//   - the run is a frogg-next.yml push or manual (scope=minimal or minimal-mac) run on the frogg-next branch of
//     this repository;
//   - its gating jobs passed (its `cut frogg next` job ran and has not failed);
//   - its commit is the code the tag was cut from (streams.mjs tested-chain);
//   - the tag differs from that commit only in version-owned files;
//   - its `stamp-<version>` marker names the tag's version, and every required artifact exists.
//
//   node scripts/ci/resolve-ci-artifacts.mjs --repo OWNER/REPO --tag vX.Y.Z-next.N --run ID \
//     --require name1,name2
// Writes reuse=true|false and reason=... to $GITHUB_OUTPUT (stdout without it). Needs GH_TOKEN.
import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

export const CI_WORKFLOW = ".github/workflows/frogg-next.yml";
export const CI_BRANCH = "frogg-next";
export const CUT_JOB = "cut frogg next";

/** Files a release cut rewrites (set-release-version.mjs and the root `version` script). */
export function isVersionOwnedFile(file) {
  return (
    file === "package-lock.json" ||
    file === "deploy/nix/npm-deps.hash" ||
    /^(?:(?:apps|packages)\/[^/]+\/)?package\.json$/.test(file) ||
    /^apps\/(?:client|daemon-rs)\/Cargo\.(?:toml|lock)$/.test(file)
  );
}

/** Why a CI run cannot vouch for a tag, or null when it can. Pure, for the tests. */
export function rejection({ repo, run, jobs, chain, changed, artifacts, version, required }) {
  if (run.path !== CI_WORKFLOW) return `run ${run.id} is ${run.path}, not ${CI_WORKFLOW}`;
  if (run.event !== "push" && run.event !== "workflow_dispatch")
    return `run ${run.id} is a ${run.event} run, not a push or dispatch`;
  if (run.head_branch !== CI_BRANCH) return `run ${run.id} ran on ${run.head_branch}`;
  if (run.head_repository?.full_name !== repo) return `run ${run.id} built another repository`;
  const cut = jobs.find((job) => job.name === CUT_JOB);
  if (!cut) return `run ${run.id} has no "${CUT_JOB}" job`;
  if (cut.status === "completed" ? cut.conclusion !== "success" : cut.status !== "in_progress")
    return `run ${run.id}'s "${CUT_JOB}" job is ${cut.status}/${cut.conclusion}`;
  if (!chain.includes(run.head_sha))
    return `run ${run.id} built ${run.head_sha.slice(0, 8)}, not the code the tag was cut from`;
  const foreign = changed.filter((file) => !isVersionOwnedFile(file));
  if (foreign.length) return `the tag changes more than versions: ${foreign.join(", ")}`;
  const live = new Set(artifacts.filter((a) => !a.expired).map((a) => a.name));
  if (!live.has(`stamp-${version}`)) {
    const stamps = [...live].filter((name) => name.startsWith("stamp-")).join(", ") || "none";
    return `run ${run.id} built ${stamps}, not stamp-${version}`;
  }
  const missing = required.filter((name) => !live.has(name));
  if (missing.length) return `run ${run.id} lacks ${missing.join(", ")}`;
  return null;
}

function option(args, name) {
  const index = args.indexOf(name);
  return index === -1 ? "" : (args[index + 1] ?? "");
}

function gh(args) {
  return JSON.parse(execFileSync("gh", args, { cwd: rootDir, encoding: "utf8" }));
}

function git(args) {
  return execFileSync("git", args, { cwd: rootDir, encoding: "utf8" }).trim();
}

function output(values) {
  const text = Object.entries(values)
    .map(([key, value]) => `${key}=${value}\n`)
    .join("");
  if (process.env.GITHUB_OUTPUT) appendFileSync(process.env.GITHUB_OUTPUT, text);
  process.stdout.write(text);
}

function main(args) {
  const repo = option(args, "--repo");
  const tag = option(args, "--tag");
  const runId = option(args, "--run");
  const required = option(args, "--require").split(",").filter(Boolean);
  if (!repo || !tag) throw new Error("usage: --repo OWNER/REPO --tag TAG --run ID [--require a,b]");
  if (!/^\d+$/.test(runId)) return output({ reuse: false, reason: '"no CI run given"' });

  const version = tag.replace(/^v/, "");
  const run = gh(["api", `repos/${repo}/actions/runs/${runId}`]);
  const jobs = gh([
    "api",
    "--paginate",
    "--slurp",
    `repos/${repo}/actions/runs/${runId}/jobs?per_page=100`,
  ]).flatMap((page) => page.jobs);
  const artifacts = gh([
    "api",
    "--paginate",
    "--slurp",
    `repos/${repo}/actions/runs/${runId}/artifacts?per_page=100`,
  ]).flatMap((page) => page.artifacts);
  let chain;
  let changed;
  try {
    chain = execFileSync(process.execPath, ["scripts/release/streams.mjs", "tested-chain", tag], {
      cwd: rootDir,
      encoding: "utf8",
    })
      .trim()
      .split(/\s+/);
    changed = git(["diff", "--name-only", run.head_sha, `${tag}^{commit}`])
      .split("\n")
      .filter(Boolean);
  } catch {
    return output({ reuse: false, reason: `"cannot compare ${run.head_sha} with ${tag}"` });
  }
  const reason = rejection({ repo, run, jobs, chain, changed, artifacts, version, required });
  if (reason) return output({ reuse: false, reason: JSON.stringify(reason) });
  output({ reuse: true, reason: JSON.stringify(`CI run ${runId} built ${version}`) });
}

if (process.argv[1] && fileURLToPath(import.meta.url) === path.resolve(process.argv[1])) {
  main(process.argv.slice(2));
}

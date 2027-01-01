// Staged Frogg Next release: attaches one artifact of the vetted frogg-next.yml run to a -next.N
// release as soon as it exists (release.yml next-core and next-late; docs/plans/frogg-next-release-flow.md).
//
//   node scripts/release/attach-next-assets.mjs --repo OWNER/REPO --tag vX.Y.Z-next.N --run ID \
//     --artifact frogg-next-rs-windows-x64 --kind client|daemon --clobber true|false
//
// Waits for the artifact while the run is still going. If the run ends without it because GitHub never
// found a machine for the job that makes it (the Mac ones run out), that job is started again, up to
// MAX_RESTARTS times. Any other ending without the artifact fails.
// A daemon bundle is uploaded as it is: the daemon's self-update only takes a release that carries
// its own bundle. A client platform uploads its bundles and signatures, then its own
// electron-updater feed, then rewrites the shared files (frogg-next-latest.json and the SHA256SUMS
// list) from what is on the release. Each feed entry therefore appears only once its payload is
// uploaded. Parallel uploaders can overwrite each other's shared files, so every uploader re-reads
// the release after writing and rewrites until the files match it: the last one to finish leaves
// them complete. Needs GH_TOKEN.
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { parseArgs } from "node:util";
import { pathToFileURL } from "node:url";
import {
  ELECTRON_MIGRATION_FEEDS,
  RUST_CLIENT_FEED,
  RUST_CLIENT_PREFIX,
  buildElectronMigrationFeed,
  buildRustClientFeed,
  planRustClientAssets,
  rustClientChecksumsName,
} from "./rust-client-assets.mjs";

/**
 * The checksum list for every Frogg Next asset of `version` on the release, from the SHA-256
 * digests GitHub records. Null when an asset has no digest yet.
 * @param {{ name: string, digest?: string | null }[]} assets
 * @param {string} version
 */
export function checksumsFromAssets(assets, version) {
  const prefix = `${RUST_CLIENT_PREFIX}-${version}-`;
  const sumsName = rustClientChecksumsName(version);
  const lines = [];
  for (const asset of [...assets].sort((a, b) => a.name.localeCompare(b.name))) {
    if (!asset.name.startsWith(prefix) || asset.name === sumsName) continue;
    const digest = /^sha256:([a-f0-9]{64})$/.exec(asset.digest ?? "")?.[1];
    if (!digest) return null;
    lines.push(`${digest}  ${asset.name}\n`);
  }
  return lines.join("");
}

/**
 * Whether the release's shared files describe exactly what is on it: the feed lists every signed
 * payload (and nothing else), and the checksum list matches.
 * @param {{ feed: object | null, currentFeed: object | null, sums: string, currentSums: string | null }} state
 */
export function sharedFilesCurrent({ feed, currentFeed, sums, currentSums }) {
  const platforms = (value) => JSON.stringify(value?.platforms ?? null);
  return platforms(feed) === platforms(currentFeed) && sums === currentSums;
}

/** How often a job that never got a machine is started again. GitHub gives up on each after 15 min. */
export const MAX_RESTARTS = 5;

/**
 * The job of a finished run that should have made `artifact` but never got a machine, or null.
 * GitHub ends such a job as cancelled, with no runner and no steps, and the run as failed. A run
 * that a person cancelled leaves the same kind of jobs, but ends as cancelled: it stays down.
 * @param {{ conclusion: string | null }} run
 * @param {{ id: number, name: string, conclusion: string | null, runner_name?: string | null,
 *   steps?: unknown[] }[]} jobs
 * @param {string} artifact
 */
export function unstartedJob(run, jobs, artifact) {
  if (run.conclusion === "cancelled") return null;
  const target = artifact.replace(/^(frogg-next-rs|daemon-bundle)-/, "");
  return (
    jobs.find(
      (job) =>
        job.name.split(/[ /]+/).includes(target) &&
        (job.conclusion === "cancelled" || job.conclusion === "failure") &&
        !job.runner_name &&
        !job.steps?.length,
    ) ?? null
  );
}

/** Prefix of the temporary name a shared file is uploaded under before it is swapped into place. */
export const STAGING_PREFIX = "staging-";

/**
 * Replaces a shared release file (the feed, the checksum list) without the multi-second gap
 * `gh release upload --clobber` leaves, which deletes the old asset before uploading the new one:
 * a reader in that gap (release.yml's verify step, an updater) finds no feed at all. The new bytes
 * go up under a staging name first; only then is the old asset deleted and the staged one renamed,
 * so the file is missing for one API call at most. Another uploader may swap its own copy in between
 * (the rename then conflicts): its copy is replaced once more, and syncSharedFiles re-checks the
 * result either way. `api` is injected for tests.
 * @param {{ list: () => { id: number, name: string }[], uploadAs: (file: string, name: string) => void,
 *   remove: (id: number) => void, rename: (id: number, name: string) => void }} api
 */
export function replaceSharedAsset(api, file, token = Math.random().toString(36).slice(2, 10)) {
  const name = path.basename(file);
  const staged = `${STAGING_PREFIX}${token}-${name}`;
  api.uploadAs(file, staged);
  for (let attempt = 1; ; attempt += 1) {
    const assets = api.list();
    const fresh = assets.find((asset) => asset.name === staged);
    if (!fresh) throw new Error(`staged upload of ${name} is not on the release`);
    for (const asset of assets) if (asset.name === name) removeIfPresent(api, asset.id);
    try {
      api.rename(fresh.id, name);
      return;
    } catch (error) {
      if (attempt >= 3) {
        api.remove(fresh.id);
        throw error;
      }
    }
  }
}

// Parallel attach jobs replace the same shared file, so another job may delete it between our
// list and our delete. An asset that is already gone is the outcome we wanted.
function removeIfPresent(api, id) {
  try {
    api.remove(id);
  } catch (error) {
    if (api.list().some((asset) => asset.id === id)) throw error;
  }
}

function sharedAssetApi(repo, tag, work) {
  return {
    list: () => releaseAssets(repo, tag),
    uploadAs: (file, staged) => {
      const dir = mkdtempSync(path.join(work, "stage-"));
      const target = path.join(dir, staged);
      writeFileSync(target, readFileSync(file));
      upload(tag, target, "true");
    },
    remove: (id) => gh(["api", "-X", "DELETE", `repos/${repo}/releases/assets/${id}`]),
    rename: (id, name) =>
      gh(["api", "-X", "PATCH", `repos/${repo}/releases/assets/${id}`, "-f", `name=${name}`], {
        quiet: true,
      }),
  };
}

function gh(args, options = {}) {
  return execFileSync("gh", args, {
    encoding: "utf8",
    stdio: ["ignore", "pipe", options.quiet ? "ignore" : "inherit"],
  });
}

function upload(tag, file, clobber) {
  execFileSync(
    "bash",
    [path.join(import.meta.dirname, "../ci/release-upload.sh"), tag, file, clobber],
    {
      stdio: "inherit",
    },
  );
}

// releases/tags/<tag> 404s on drafts, and a staged release attaches while it is still one.
function releaseAssets(repo, tag) {
  const found = gh([
    "api",
    `repos/${repo}/releases?per_page=100`,
    "--paginate",
    "--jq",
    `.[] | select(.tag_name == ${JSON.stringify(tag)}) | .assets | tojson`,
  ]).trim();
  if (!found) throw new Error(`no release (draft or published) for ${tag}`);
  return JSON.parse(found.split("\n")[0]);
}

function download(repo, tag, name, directory) {
  try {
    gh(
      [
        "release",
        "download",
        tag,
        "--repo",
        repo,
        "--dir",
        directory,
        "--pattern",
        name,
        "--clobber",
      ],
      {
        quiet: true,
      },
    );
    return readFileSync(path.join(directory, name), "utf8");
  } catch {
    return null;
  }
}

/**
 * Waits until `run` has `artifact`, starting its job again when that never got a machine. `api` is
 * injected for tests.
 * @param {{ hasArtifact: () => boolean, run: () => { status: string, conclusion: string | null },
 *   jobs: () => Parameters<typeof unstartedJob>[1], restart: (id: number) => void,
 *   pause: () => Promise<unknown> }} api
 * @param {string} artifact
 */
export async function waitForArtifact(api, artifact) {
  let restarts = 0;
  for (;;) {
    // Read before the artifacts: one uploaded between the two calls is then still seen.
    const run = api.run();
    if (api.hasArtifact()) return;
    if (run.status === "completed") {
      const job = restarts < MAX_RESTARTS ? unstartedJob(run, api.jobs(), artifact) : null;
      if (!job) {
        throw new Error(
          `The CI run finished without ${artifact}; its job failed, was cancelled or never got a machine.`,
        );
      }
      restarts += 1;
      process.stdout.write(
        `::warning::GitHub had no machine for "${job.name}"; starting it again (${restarts} of ${MAX_RESTARTS}).\n`,
      );
      try {
        api.restart(job.id);
      } catch (error) {
        // Another attach job may have restarted the run first. The next pass looks again.
        process.stdout.write(`Could not start it again yet: ${error.message}\n`);
      }
    } else {
      process.stdout.write(`Waiting for ${artifact} from the CI run...\n`);
    }
    await api.pause();
  }
}

function ciRunApi(repo, run, artifact) {
  const base = `repos/${repo}/actions/runs/${run}`;
  const pages = (what) =>
    JSON.parse(gh(["api", "--paginate", "--slurp", `${base}/${what}?per_page=100`])).flatMap(
      (page) => page[what],
    );
  return {
    hasArtifact: () =>
      pages("artifacts").some((entry) => entry.name === artifact && !entry.expired),
    run: () => JSON.parse(gh(["api", base])),
    jobs: () => pages("jobs"),
    restart: (id) => gh(["api", "-X", "POST", `repos/${repo}/actions/jobs/${id}/rerun`]),
    pause: () => sleep(60_000),
  };
}

function walk(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(directory, entry.name);
    return entry.isDirectory() ? walk(full) : [full];
  });
}

async function syncSharedFiles({ repo, tag, version, work }) {
  for (let attempt = 1; attempt <= 10; attempt += 1) {
    const assets = releaseAssets(repo, tag);
    const names = assets.map((asset) => asset.name);
    const sums = checksumsFromAssets(assets, version);
    if (sums === null) {
      await sleep(5_000);
      continue;
    }
    const signatures = {};
    for (const name of names.filter(
      (entry) => entry.startsWith(`${RUST_CLIENT_PREFIX}-${version}-`) && entry.endsWith(".sig"),
    )) {
      const text = download(repo, tag, name, work);
      if (text !== null) signatures[name] = text;
    }
    const feed = buildRustClientFeed({
      version,
      names,
      signatures,
      repo,
      tag,
      pubDate: new Date().toISOString(),
    });
    const currentFeedText = names.includes(RUST_CLIENT_FEED)
      ? download(repo, tag, RUST_CLIENT_FEED, work)
      : null;
    const sumsName = rustClientChecksumsName(version);
    const currentSums = names.includes(sumsName) ? download(repo, tag, sumsName, work) : null;
    const current = {
      feed,
      currentFeed: currentFeedText ? JSON.parse(currentFeedText) : null,
      sums,
      currentSums,
    };
    if (sharedFilesCurrent(current)) {
      process.stdout.write(`Shared files match the release (attempt ${attempt}).\n`);
      return;
    }
    const out = mkdtempSync(path.join(os.tmpdir(), "next-shared-"));
    writeFileSync(path.join(out, sumsName), sums);
    const api = sharedAssetApi(repo, tag, work);
    try {
      replaceSharedAsset(api, path.join(out, sumsName));
      if (feed) {
        writeFileSync(path.join(out, RUST_CLIENT_FEED), `${JSON.stringify(feed, null, 2)}\n`);
        replaceSharedAsset(api, path.join(out, RUST_CLIENT_FEED));
      }
    } catch (error) {
      // Another attach job is replacing the same files. The next pass re-reads the release and
      // only gives up if the files still don't match after every attempt.
      process.stdout.write(
        `Shared file replace lost a race (attempt ${attempt}): ${error.message}\n`,
      );
    }
    await sleep(2_000 + Math.floor(Math.random() * 3_000));
  }
  throw new Error("The shared feed files kept changing under this job; rerun it.");
}

async function attachClient({ repo, tag, version, bundles, clobber, work }) {
  const plan = planRustClientAssets(walk(bundles), version);
  if (!plan.length) throw new Error(`No Frogg Next bundles in ${bundles}`);
  const out = path.join(work, "assets");
  mkdirSync(out, { recursive: true });
  // Payloads first, then their signatures, then this platform's own feed.
  const ordered = [...plan].sort(
    (a, b) => Number(a.name.endsWith(".sig")) - Number(b.name.endsWith(".sig")),
  );
  const existing = new Set(releaseAssets(repo, tag).map((asset) => asset.name));
  for (const { source, name } of ordered) {
    const target = path.join(out, name);
    writeFileSync(target, readFileSync(source));
    if (clobber !== "true" && existing.has(name)) {
      process.stdout.write(`::warning::${name} already on ${tag}; skipping\n`);
      continue;
    }
    upload(tag, target, clobber);
  }
  const names = new Set(plan.map(({ name }) => name));
  for (const [feedName, kind] of Object.entries(ELECTRON_MIGRATION_FEEDS)) {
    const name = `${RUST_CLIENT_PREFIX}-${version}-${kind}`;
    if (!names.has(name)) continue;
    const target = path.join(out, feedName);
    writeFileSync(
      target,
      buildElectronMigrationFeed({
        version,
        name,
        bytes: readFileSync(path.join(out, name)),
        releaseDate: new Date().toISOString(),
      }),
    );
    upload(tag, target, "true");
  }
  await syncSharedFiles({ repo, tag, version, work });
}

async function main() {
  const { values } = parseArgs({
    options: {
      repo: { type: "string" },
      tag: { type: "string" },
      run: { type: "string" },
      artifact: { type: "string" },
      kind: { type: "string" },
      clobber: { type: "string", default: "false" },
    },
  });
  const { repo, tag, run, artifact, kind, clobber } = values;
  if (!repo || !tag || !run || !artifact || (kind !== "client" && kind !== "daemon"))
    throw new Error("Usage: --repo --tag --run --artifact --kind client|daemon [--clobber]");
  const version = tag.replace(/^v/, "");
  await waitForArtifact(ciRunApi(repo, run, artifact), artifact);
  const work = mkdtempSync(path.join(os.tmpdir(), "next-attach-"));
  const bundles = path.join(work, "bundles");
  gh(["run", "download", run, "--repo", repo, "--name", artifact, "--dir", bundles]);
  if (kind === "daemon") {
    execFileSync(
      "bash",
      [path.join(import.meta.dirname, "../ci/release-upload-dir.sh"), tag, bundles, clobber],
      {
        stdio: "inherit",
      },
    );
    return;
  }
  await attachClient({ repo, tag, version, bundles, clobber, work });
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) await main();

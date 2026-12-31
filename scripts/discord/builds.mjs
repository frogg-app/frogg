#!/usr/bin/env node
// Removes Cargo build folders under the Discord triage folder. The daemon's own sweep
// (apps/daemon-rs/src/workspaces/idle_builds.rs) covers only worktrees Frogg made, and triage
// builds in its own checkout. A folder goes once nothing has built in it for IDLE_HOURS, or once it
// is over MAX_GB and has been quiet for QUIET_MIN: the checkout is used daily, so it may never idle.
// Usage: builds.mjs [--dry-run]   (hourly, from frogg-discord-builds.timer)
import { spawnSync } from "node:child_process";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  readlinkSync,
  renameSync,
  rmSync,
} from "node:fs";
import { homedir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const IDLE_HOURS = 24;
const MAX_GB = 40;
const QUIET_MIN = 60;
const SEARCH_DEPTH = 6;
// `<target>/<triple>/<profile>/incremental/<crate>`: a build changes something this near the top.
const ACTIVITY_DEPTH = 4;
const SKIP = new Set(["node_modules", ".git", "attachments", ".trash-builds"]);

const dirs = (d) => readdirSync(d, { withFileTypes: true }).filter((e) => e.isDirectory());

// Cargo tags the build folders it makes, whatever they are called. Links are not followed.
export function isCargoTarget(dir) {
  try {
    const tag = readFileSync(join(dir, "CACHEDIR.TAG"), "utf8");
    return tag.startsWith("Signature: 8a477f597d28d172789f06886806bc55") && tag.includes("cargo");
  } catch {
    return false;
  }
}

export function findTargets(root, depth = SEARCH_DEPTH) {
  if (isCargoTarget(root)) return [root];
  if (depth === 0) return [];
  let found;
  try {
    found = dirs(root);
  } catch {
    return [];
  }
  return found
    .filter((e) => !SKIP.has(e.name))
    .flatMap((e) => findTargets(join(root, e.name), depth - 1));
}

// Throws if part of it can't be read: the caller then keeps the folder.
export function newestChange(path, depth = ACTIVITY_DEPTH) {
  const st = lstatSync(path);
  if (!st.isDirectory() || depth === 0) return st.mtimeMs;
  return readdirSync(path).reduce(
    (at, name) => Math.max(at, newestChange(join(path, name), depth - 1)),
    st.mtimeMs,
  );
}

// `quietMs` since the last build; `gb` is a function, as sizing is slow.
export function shouldRemove(quietMs, gb) {
  if (quietMs >= IDLE_HOURS * 3_600_000) return true;
  return quietMs >= QUIET_MIN * 60_000 && gb() > MAX_GB;
}

// A running build holds `<target>/[<triple>/]<profile>/.cargo*lock`.
function building(target, depth = 2) {
  return readdirSync(target, { withFileTypes: true }).some((e) => {
    const p = join(target, e.name);
    if (e.isDirectory()) return depth > 0 && building(p, depth - 1);
    if (!e.isFile() || !/^\.cargo.*lock$/.test(e.name)) return false;
    return spawnSync("flock", ["-n", p, "true"]).status !== 0;
  });
}

// A program started from the folder, or working in it.
function running(target) {
  return readdirSync("/proc")
    .filter((n) => /^\d+$/.test(n))
    .some((pid) =>
      ["exe", "cwd"].some((l) => {
        try {
          return `${readlinkSync(`/proc/${pid}/${l}`)}/`.startsWith(`${target}/`);
        } catch {
          return false; // gone, or another user's
        }
      }),
    );
}

export function sizeGb(dir) {
  const r = spawnSync("du", ["-sk", dir], { encoding: "utf8", maxBuffer: 1 << 24 });
  return Number.parseInt(r.stdout, 10) / 1e6 || 0;
}

export function sweep(root, { dry = false, now = Date.now(), size = sizeGb } = {}) {
  const trash = join(root, ".trash-builds");
  if (!dry) rmSync(trash, { recursive: true, force: true }); // left by a run that was cut short
  const removed = [];
  for (const target of findTargets(root)) {
    try {
      if (!shouldRemove(now - newestChange(target), () => size(target))) continue;
      if (building(target) || running(target)) continue;
      if (!dry) {
        // Moved first, so a build that starts meanwhile gets a fresh folder, not a half-deleted one.
        mkdirSync(trash, { recursive: true });
        const gone = join(trash, String(removed.length));
        renameSync(target, gone);
        rmSync(gone, { recursive: true, force: true });
      }
      removed.push(target);
    } catch (e) {
      console.error(`builds: kept ${target}: ${e.message}`);
    }
  }
  if (!dry) rmSync(trash, { recursive: true, force: true });
  return removed;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  const dry = process.argv.includes("--dry-run");
  const root = process.env.FROGG_DISCORD_STATE_DIR || join(homedir(), ".frogg/discord-triage");
  if (existsSync(root))
    for (const t of sweep(root, { dry })) console.log(`${dry ? "would remove" : "removed"} ${t}`);
}

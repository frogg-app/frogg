#!/usr/bin/env node
// Lists (and with --apply deletes) branches that are safe to remove.
//
// Remote mode (default): origin branches whose patch is already on main or
// frogg-next (ancestor or every commit cherry-picked, per `git cherry`), or
// whose tip is older than --days (default 30) with no open PR.
// Local mode (--local): local branches whose upstream is gone or whose patch is
// on main/frogg-next. Branches checked out in any worktree are skipped.
//
// Protected: main, frogg-next, stable, release/*, archive/*, backup/*, and any branch with an open
// PR (dependabot included). Dry-run unless --apply.
//
//   node scripts/git/prune-branches.mjs [--local] [--apply] [--days N] [--remote origin]

import { execFileSync } from "node:child_process";

const args = process.argv.slice(2);
const flag = (name) => args.includes(name);
const opt = (name, fallback) => {
  const i = args.indexOf(name);
  return i >= 0 && args[i + 1] ? args[i + 1] : fallback;
};
const LOCAL = flag("--local");
const APPLY = flag("--apply");
const DAYS = Number(opt("--days", "30"));
const REMOTE = opt("--remote", "origin");
const BASES = ["main", "frogg-next"];
const PROTECTED = new Set(["main", "master", "frogg-next", "stable", "HEAD"]);

function git(...a) {
  return execFileSync("git", a, { encoding: "utf8", maxBuffer: 64 << 20 }).trim();
}
function gitOk(...a) {
  try {
    execFileSync("git", a, { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}
const isProtected = (b) =>
  PROTECTED.has(b) || ["release/", "archive/", "backup/"].some((p) => b.startsWith(p));

function openPrBranches() {
  try {
    const out = execFileSync(
      "gh",
      ["pr", "list", "--state", "open", "--limit", "1000", "--json", "headRefName"],
      { encoding: "utf8" },
    );
    return new Set(JSON.parse(out).map((p) => p.headRefName));
  } catch (error) {
    // Without PR data we can't tell what's in review: only patch-merged go.
    console.error(
      `warning: gh pr list failed (${error.message.split("\n")[0]}); age rule disabled`,
    );
    return null;
  }
}

/** The base ref whose history already carries `ref`'s patch, or null. */
function upstreamIn(ref, baseRefs) {
  for (const base of baseRefs) {
    if (gitOk("merge-base", "--is-ancestor", ref, base)) return base;
  }
  for (const base of baseRefs) {
    let out;
    try {
      out = git("cherry", base, ref);
    } catch {
      continue;
    }
    const lines = out.split("\n").filter(Boolean);
    if (lines.length > 0 && lines.every((l) => l.startsWith("-"))) return base;
  }
  return null;
}

function refsWithDates(pattern) {
  const out = git(
    "for-each-ref",
    "--format=%(refname:short)\t%(committerdate:unix)\t%(upstream:track)",
    pattern,
  );
  return out
    .split("\n")
    .filter(Boolean)
    .map((line) => {
      const [name, ts, track] = line.split("\t");
      return { name, at: Number(ts) * 1000, gone: track === "[gone]" };
    });
}

const cutoff = Date.now() - DAYS * 24 * 60 * 60 * 1000;
const candidates = [];

if (!LOCAL) {
  git("fetch", "--prune", "--quiet", REMOTE);
  const baseRefs = BASES.map((b) => `${REMOTE}/${b}`).filter((r) =>
    gitOk("rev-parse", "--verify", "--quiet", r),
  );
  const prs = openPrBranches();
  for (const ref of refsWithDates(`refs/remotes/${REMOTE}`)) {
    const branch = ref.name.slice(REMOTE.length + 1);
    if (!branch || ref.name === REMOTE || isProtected(branch)) continue;
    if (prs === null ? false : prs.has(branch)) continue;
    const merged = upstreamIn(ref.name, baseRefs);
    if (merged) candidates.push({ branch, reason: `patch in ${merged}` });
    else if (prs !== null && ref.at < cutoff)
      candidates.push({ branch, reason: `older than ${DAYS}d, no open PR` });
  }
} else {
  const checkedOut = new Set(
    git("worktree", "list", "--porcelain")
      .split("\n")
      .filter((l) => l.startsWith("branch "))
      .map((l) => l.slice("branch refs/heads/".length)),
  );
  const baseRefs = BASES.flatMap((b) => [`${REMOTE}/${b}`, b]).filter((r) =>
    gitOk("rev-parse", "--verify", "--quiet", r),
  );
  for (const ref of refsWithDates("refs/heads")) {
    if (isProtected(ref.name) || checkedOut.has(ref.name)) continue;
    if (ref.gone) {
      candidates.push({ branch: ref.name, reason: "upstream gone" });
      continue;
    }
    const merged = upstreamIn(`refs/heads/${ref.name}`, baseRefs);
    if (merged) candidates.push({ branch: ref.name, reason: `patch in ${merged}` });
  }
}

for (const c of candidates) console.log(`${c.branch}\t${c.reason}`);
console.error(
  `${candidates.length} ${LOCAL ? "local" : "remote"} branch(es) ${APPLY ? "to delete" : "would be deleted (dry run)"}`,
);

if (APPLY && candidates.length > 0) {
  let failed = 0;
  const names = candidates.map((c) => c.branch);
  for (let i = 0; i < names.length; i += 50) {
    const chunk = names.slice(i, i + 50);
    try {
      if (LOCAL) git("branch", "-D", ...chunk);
      else git("push", "--quiet", REMOTE, ...chunk.map((b) => `:refs/heads/${b}`));
    } catch (error) {
      failed += chunk.length;
      console.error(`delete failed: ${error.message.split("\n")[0]}`);
    }
  }
  console.error(`deleted ${names.length - failed}, failed ${failed}`);
  if (failed > 0) process.exitCode = 1;
}

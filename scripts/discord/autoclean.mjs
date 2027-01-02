// The "Clean up" button without an agent: dispatch checks the work is safe to remove, runs
// scripts/discord/cleanup and closes the thread. Anything doubtful goes to the thread's agent.
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const LINES = new Set(["frogg-next", "main", "stable", "HEAD"]);
const SCRIPT = fileURLToPath(new URL("./cleanup", import.meta.url));

export const isCleanup = (label) => /^clean up\b/i.test(label ?? "");

// What may keep Clean up off a done card. "They might reply" is not one: they click it when they are done.
const OPEN_REASONS = ["ci", "server", "session", "branch", "decision"];

// Takes `--open <reason>` out of a `triage done` argument list. Returns whether it was there.
export function takeOpen(args) {
  const i = args.indexOf("--open");
  if (i < 0) return false;
  if (!OPEN_REASONS.includes(args[i + 1]))
    throw new Error(
      `--open hides the Clean up button, so it needs what is still pending: --open ${OPEN_REASONS.join("|")}. Nothing pending (an answer, or waiting to hear back)? Drop --open`,
    );
  args.splice(i, 2);
  return true;
}

// What a thread's cards have reported so far, plus one more card's fields ([[name, value]]).
export function addRefs(refs, fields) {
  const pick = (re) => fields.filter(([k]) => re.test(k)).map(([, v]) => v.trim());
  const join = (a, b) => [...new Set([...(a ?? []), ...b])];
  return {
    branches: join(refs?.branches, pick(/branch/i)),
    commits: join(refs?.commits, pick(/commit/i)),
  };
}

// { branches } to remove, or { why } when it needs the agent. `busyDirs` are the working
// directories of running agents.
export function planCleanup(refs, cwd, busyDirs = []) {
  const git = (dir, ...a) => spawnSync("git", a, { cwd: dir, encoding: "utf8", timeout: 60_000 });
  const topics = refs.branches.filter((b) => !LINES.has(b));
  if (!topics.length)
    return refs.commits.length ? { why: "the card names no topic branch" } : { branches: [] };
  if (git(cwd, "fetch", "-q", "--prune", "origin").status !== 0) return { why: "git fetch failed" };
  const list = git(cwd, "worktree", "list", "--porcelain");
  if (list.status !== 0) return { why: "can't list worktrees" };
  const trees = list.stdout.split("\n\n").map((t) => ({
    dir: /^worktree (.+)$/m.exec(t)?.[1],
    ref: /^branch (.+)$/m.exec(t)?.[1],
  }));
  const landed = (ref) =>
    ["frogg-next", "main"].some(
      (l) => git(cwd, "merge-base", "--is-ancestor", ref, `refs/remotes/origin/${l}`).status === 0,
    );
  const branches = [];
  for (const b of topics) {
    if (b.startsWith("-") || git(cwd, "check-ref-format", "--branch", b).status !== 0)
      return { why: `"${b}" is not a branch name` };
    const refsOf = [`refs/heads/${b}`, `refs/remotes/origin/${b}`].filter(
      (r) => git(cwd, "rev-parse", "-q", "--verify", r).status === 0,
    );
    if (!refsOf.length) continue; // already gone
    if (!refsOf.every(landed)) return { why: `${b} is not merged` };
    const tree = trees.find((t) => t.ref === `refs/heads/${b}`);
    if (tree) {
      if (tree === trees[0]) return { why: `${b} is checked out in the main checkout` };
      const st = git(tree.dir, "status", "--porcelain");
      if (st.status !== 0 || st.stdout.trim()) return { why: `${b} has uncommitted files` };
      if (busyDirs.some((d) => d === tree.dir || d?.startsWith(`${tree.dir}/`)))
        return { why: `an agent is working in ${b}` };
    }
    branches.push(b);
  }
  return { branches };
}

// Runs the cleanup script per branch. Throws if a branch is still there afterwards.
export function runCleanup(branches, cwd) {
  // No agent id: the script would archive that session, and closing the thread does it already.
  const { FROGG_AGENT_ID: _, ...env } = process.env;
  for (const b of branches) {
    const r = spawnSync("sh", [SCRIPT, b], { cwd, env, encoding: "utf8", timeout: 300_000 });
    const left = spawnSync("git", ["rev-parse", "-q", "--verify", `refs/heads/${b}`], { cwd });
    const remote = spawnSync(
      "git",
      ["ls-remote", "--exit-code", "--heads", "origin", `refs/heads/${b}`],
      {
        cwd,
        timeout: 60_000,
      },
    );
    if (r.status !== 0 || left.status === 0 || remote.status !== 2)
      throw new Error(`the script could not remove ${b}`);
  }
}

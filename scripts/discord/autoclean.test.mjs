import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { addRefs, isCleanup, planCleanup, runCleanup, takeOpen } from "./autoclean.mjs";

const root = mkdtempSync(join(tmpdir(), "autoclean-"));
after(() => rmSync(root, { recursive: true, force: true }));
const dir = join(root, "repo");
const git = (cwd, ...a) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", ...a], {
    cwd,
    encoding: "utf8",
  }).trim();
git(root, "init", "-q", "--bare", "origin.git");
git(root, "init", "-q", "-b", "main", "repo");
git(dir, "remote", "add", "origin", join(root, "origin.git"));
git(dir, "commit", "-q", "--allow-empty", "-m", "base");
git(dir, "branch", "frogg-next");
const tree = (name, land) => {
  const wt = join(root, name);
  git(dir, "worktree", "add", "-q", "-b", name, wt, "frogg-next");
  git(wt, "commit", "-q", "--allow-empty", "-m", name);
  if (land) git(dir, "branch", "-f", "frogg-next", name);
  return wt;
};
const done = tree("done", true);
const dirty = tree("dirty", true);
writeFileSync(join(dirty, "loose.txt"), "x");
const open = tree("open", false);
git(dir, "push", "-q", "origin", "--all");
const refs = (...branches) => ({ branches, commits: ["abc1234"] });

test("only the Clean up button is scripted", () => {
  assert.ok(isCleanup("Clean up 🧹"));
  assert.ok(!isCleanup("Merge"));
  assert.ok(!isCleanup(undefined));
});
test("a thread's refs add up over its cards", () => {
  const one = addRefs(undefined, [
    ["Branch", "a"],
    ["Commit", "1"],
  ]);
  assert.deepEqual(
    addRefs(one, [
      ["Branch", "b"],
      ["PR", "#1"],
    ]),
    {
      branches: ["a", "b"],
      commits: ["1"],
    },
  );
});
test("unmerged, dirty, busy, unnamed and odd branches go to the agent", () => {
  assert.match(planCleanup(refs("open"), dir).why, /not merged/);
  assert.match(planCleanup(refs("done", "open"), dir).why, /not merged/);
  assert.match(planCleanup(refs("dirty"), dir).why, /uncommitted/);
  assert.match(planCleanup(refs("done"), dir, [join(done, "apps")]).why, /working in/);
  assert.match(planCleanup(refs("frogg-next"), dir).why, /no topic branch/);
  assert.match(planCleanup(refs("done → main"), dir).why, /not a branch name/);
});
test("a thread with no code, or a branch already gone, has nothing to remove", () => {
  assert.deepEqual(planCleanup({ branches: [], commits: [] }, dir), { branches: [] });
  assert.deepEqual(planCleanup(refs("gone"), dir), { branches: [] });
});
test("a merged, clean branch is removed with its worktree, and nothing else", () => {
  const plan = planCleanup(refs("done"), dir);
  assert.deepEqual(plan, { branches: ["done"] });
  runCleanup(plan.branches, dir);
  assert.ok(!existsSync(done));
  assert.ok(existsSync(dirty) && existsSync(open));
  assert.equal(git(dir, "ls-remote", "--heads", "origin", "done"), "");
  assert.notEqual(git(dir, "ls-remote", "--heads", "origin", "open"), "");
});

test("--open needs a reason from the list, or the card keeps Clean up", () => {
  const args = ["--title", "x", "--open", "ci", "-"];
  assert.equal(takeOpen(args), true);
  assert.deepEqual(args, ["--title", "x", "-"]);
  assert.equal(takeOpen(["-"]), false);
  assert.throws(() => takeOpen(["--open", "-"]), /Drop --open/);
  assert.throws(() => takeOpen(["--open"]), /Drop --open/);
});

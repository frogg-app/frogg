import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { mergedInto, mergedLabel } from "./merged.mjs";

const dir = mkdtempSync(join(tmpdir(), "merged-"));
after(() => rmSync(dir, { recursive: true, force: true }));
const git = (...a) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", ...a], {
    cwd: dir,
    encoding: "utf8",
  }).trim();
const commit = (m) => {
  git("commit", "-q", "--allow-empty", "-m", m);
  return git("rev-parse", "HEAD");
};
git("init", "-q", "-b", "main");
commit("base");
git("checkout", "-q", "-b", "frogg-next");
git("checkout", "-q", "-b", "fix/landed");
const landed = commit("landed");
git("checkout", "-q", "frogg-next");
git("merge", "-q", "--ff-only", "fix/landed");
git("checkout", "-q", "-b", "fix/open");
const open = commit("open");
git("remote", "add", "origin", dir);

test("a commit on a line is merged into it, whatever branch the card names", () => {
  const s = mergedInto(
    [
      ["Commit", landed.slice(0, 9)],
      ["Branch", "fix/landed"],
    ],
    dir,
  );
  assert.deepEqual(s, { lines: ["frogg-next"] });
  assert.equal(mergedLabel(s), "Merged into frogg-next");
});
test("an unlanded commit or branch is not merged", () => {
  assert.equal(mergedLabel(mergedInto([["Commit", open]], dir)), "Not merged yet");
  assert.equal(mergedLabel(mergedInto([["Branch", "fix/open"]], dir)), "Not merged yet");
  assert.deepEqual(mergedInto([["Commits", `${landed}, ${open}`]], dir), { lines: [] });
});
test("nothing is claimed without a commit or branch git knows", () => {
  assert.equal(mergedInto([["PR", "#4"]], dir), null);
  assert.equal(mergedInto([["Commit", "deadbeef"]], dir), null);
  assert.equal(mergedLabel(null), "");
});

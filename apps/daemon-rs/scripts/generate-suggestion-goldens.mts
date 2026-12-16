// Runs the real TS searchDirectoryEntries over tests/fixtures/suggestions/spec.json and
// writes expected.json. Run from the repo root:
//   node --import tsx apps/daemon-rs/scripts/generate-suggestion-goldens.mts
import { execFileSync } from "node:child_process";
import {
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { searchDirectoryEntries } from "../../../packages/server/src/utils/directory-suggestions.ts";

const dir = "apps/daemon-rs/tests/fixtures/suggestions";
const spec = JSON.parse(readFileSync(`${dir}/spec.json`, "utf8"));
const root = realpathSync(mkdtempSync(path.join(tmpdir(), "frogg-suggest-")));
for (const node of spec.tree) {
  const target = path.join(root, node.path);
  mkdirSync(path.dirname(target), { recursive: true });
  if (node.kind === "file") writeFileSync(target, node.content ?? "");
  else if (node.kind === "dir") mkdirSync(target, { recursive: true });
  else symlinkSync(node.target, target);
}
if (spec.git) execFileSync("git", ["init", "-q"], { cwd: root });

const results = [];
for (const testCase of spec.cases) {
  const { profile, query, ...rest } = testCase;
  const entries = await searchDirectoryEntries({
    ...spec[profile],
    ...rest,
    root,
    query: query.replaceAll("<root>", root),
  });
  results.push(entries.map((e) => ({ path: e.path.replaceAll(root, "<root>"), kind: e.kind })));
}
writeFileSync(`${dir}/expected.json`, `${JSON.stringify(results, null, 2)}\n`);
console.log(`wrote ${results.length} cases`);

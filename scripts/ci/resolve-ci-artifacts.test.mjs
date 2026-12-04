import assert from "node:assert/strict";
import { test } from "node:test";
import { isVersionOwnedFile, rejection } from "./resolve-ci-artifacts.mjs";

const repo = "frogg-app/frogg";
const good = {
  repo,
  run: {
    id: 1,
    path: ".github/workflows/frogg-next.yml",
    event: "push",
    head_branch: "frogg-next",
    head_sha: "aaaa1111",
    head_repository: { full_name: repo },
  },
  jobs: [{ name: "cut frogg next", status: "in_progress", conclusion: null }],
  chain: ["bbbb2222", "aaaa1111"],
  changed: ["package.json", "apps/client/Cargo.toml", "apps/daemon-rs/Cargo.lock"],
  artifacts: [
    { name: "stamp-1.6.14-next.28", expired: false },
    { name: "frogg-next-rs-android", expired: false },
    { name: "daemon-bundle-linux-x64", expired: false },
  ],
  version: "1.6.14-next.28",
  required: ["frogg-next-rs-android", "daemon-bundle-linux-x64"],
};

test("a frogg-next push run that built the tag's version vouches for it", () => {
  assert.equal(rejection(good), null);
  const done = {
    ...good,
    jobs: [{ name: "cut frogg next", status: "completed", conclusion: "success" }],
  };
  assert.equal(rejection(done), null);
  assert.equal(rejection({ ...good, run: { ...good.run, event: "workflow_dispatch" } }), null);
});

test("anything else falls back to building", () => {
  const cases = {
    "another workflow": { run: { ...good.run, path: ".github/workflows/ci.yml" } },
    "a pull request run": { run: { ...good.run, event: "pull_request" } },
    "another branch": { run: { ...good.run, head_branch: "rs/ci" } },
    "a fork": { run: { ...good.run, head_repository: { full_name: "someone/frogg" } } },
    "no cut job": { jobs: [] },
    "a skipped cut": {
      jobs: [{ name: "cut frogg next", status: "completed", conclusion: "skipped" }],
    },
    "other code": { chain: ["bbbb2222", "cccc3333"] },
    "a code change in the cut": { changed: ["package.json", "apps/client/ui/src/lib.rs"] },
    "another version": { version: "1.6.14-next.29" },
    "a missing artifact": { required: [...good.required, "frogg-next-rs-linux-x64"] },
    "an expired artifact": {
      artifacts: good.artifacts.map((a) => ({ ...a, expired: a.name.includes("android") })),
    },
  };
  for (const [name, change] of Object.entries(cases))
    assert.ok(rejection({ ...good, ...change }), name);
});

test("version-owned files are exactly what a cut rewrites", () => {
  for (const file of [
    "package.json",
    "package-lock.json",
    "apps/cli/package.json",
    "packages/server/package.json",
    "apps/client/Cargo.lock",
    "apps/daemon-rs/Cargo.toml",
    "deploy/nix/npm-deps.hash",
  ])
    assert.ok(isVersionOwnedFile(file), file);
  for (const file of [
    "apps/client/src-tauri/Cargo.toml",
    "apps/client/ui/package.json.bak",
    "crates/frogg-protocol/Cargo.toml",
    ".github/workflows/release.yml",
  ])
    assert.equal(isVersionOwnedFile(file), false, file);
});

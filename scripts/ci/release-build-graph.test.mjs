import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { DAEMON_WORKSPACES } from "../release/build-daemon-bundle.mjs";

function readWorkflow(name) {
  return readFileSync(new URL(`../../.github/workflows/${name}`, import.meta.url), "utf8");
}

function jobsOf(workflow) {
  return new Map(
    workflow.split(/(?=^  [\w-]+:\n)/m).flatMap((section) => {
      const name = /^  ([\w-]+):\n/.exec(section)?.[1];
      return name ? [[name, section]] : [];
    }),
  );
}

const jobs = jobsOf(readWorkflow("release.yml"));
const daemonJobs = jobsOf(readWorkflow("daemon-bundles.yml").split(/^jobs:\n/m)[1]);
const frogg = readWorkflow("frogg-next.yml");
const froggJobs = jobsOf(frogg.split(/^jobs:\n/m)[1]);

function ancestors(name, visited = new Set(), graph = jobs) {
  assert.ok(graph.has(name), `Missing job: ${name}`);
  const section = graph.get(name);
  const needs = /^    needs:\s*\n?\s*(\[[^\]]+\]|.+)$/m.exec(section)?.[1];
  if (!needs) return visited;
  for (const parent of needs
    .replaceAll("[", "")
    .replaceAll("]", "")
    .split(",")
    .map((value) => value.trim())
    .filter(Boolean)) {
    if (visited.has(parent)) continue;
    visited.add(parent);
    ancestors(parent, visited, graph);
  }
  return visited;
}

test("daemon availability is independent of Android and desktop build outcomes", () => {
  for (const name of ["daemon", "daemon-reuse"]) {
    const parents = ancestors(name);
    assert.equal(parents.has("android"), false, name);
    assert.equal(parents.has("desktop"), false, name);
    assert.equal(parents.has("ui"), false, name);
  }
  assert.match(jobs.get("daemon"), /uses: \.\/\.github\/workflows\/daemon-bundles\.yml/);
  assert.equal(ancestors("daemon-bundle", new Set(), daemonJobs).has("daemon-build"), true);
  assert.equal(ancestors("daemon-build", new Set(), daemonJobs).has("web-ui"), true);
});

test("all daemon workspace output is shared and bundle jobs never rebuild the web UI", () => {
  const build = daemonJobs.get("daemon-build");
  const bundle = daemonJobs.get("daemon-bundle");
  assert.match(build, /uses: \.\/\.github\/actions\/select-brand/);
  assert.match(build, /name: daemon-web-ui/);
  assert.match(build, /build:daemon-web-ui -- --skip-export/);
  assert.match(build, /name: daemon-dist/);
  for (const workspace of DAEMON_WORKSPACES)
    assert.ok(build.includes(`${workspace}/dist`), workspace);
  assert.match(bundle, /name: daemon-dist\n\s+path: \./);
  assert.doesNotMatch(bundle, /npm run build:server|npm run build:daemon-web-ui|npm run build:ui/);
  assert.match(bundle, /name: daemon-bundle-\$\{\{ matrix\.target \}\}/);
});

// The Expo web export is minutes per runner; the release pays it once in `ui`.
test("desktop runners reuse the shared web export instead of rebuilding it", () => {
  const desktop = jobs.get("desktop");
  assert.match(
    desktop,
    /name: \$\{\{ needs\.meta\.outputs\.brand_channel == 'beta' && 'ui-dist-beta' \|\| 'ui-dist' \}\}\n\s+path: apps\/ui\/dist/,
  );
  assert.match(desktop, /build:desktop -- --target \$\{\{ matrix.target \}\} --skip-export/);
  assert.equal(ancestors("desktop").has("ui"), true);
});

// Stable tags ship the classic app, -beta.N frogg beta, -next.N Frogg Next; the daemon ships on all.
test("each release builds and requires only its own client", () => {
  // The brand channel only reaches the classic client jobs; the daemon keeps the stable identity.
  for (const name of ["daemon", "daemon-reuse", "docker", "meta", "updater-manifest"])
    assert.doesNotMatch(jobs.get(name), /FROGG_BRAND_CHANNEL:/, name);
  for (const [name, section] of daemonJobs)
    assert.doesNotMatch(section, /FROGG_BRAND_CHANNEL:/, name);
  for (const name of ["desktop", "android", "ui"]) {
    assert.match(
      jobs.get(name),
      /client == 'classic' \|\| needs\.meta\.outputs\.client == 'classic-beta'/,
      name,
    );
  }
  for (const name of ["desktop", "android"])
    assert.match(
      jobs.get(name),
      /FROGG_BRAND_CHANNEL: \$\{\{ needs\.meta\.outputs\.brand_channel \}\}/,
      name,
    );
  assert.match(jobs.get("ui"), /FROGG_BRAND_CHANNEL: \$\{\{ matrix\.brand_channel \}\}/);
  assert.match(jobs.get("next-rs"), /if: .*needs\.meta\.outputs\.client == 'frogg-next'/);
  // The Rust client also runs on Android-only runs: it carries Frogg Next's APK.
  assert.doesNotMatch(jobs.get("next-rs"), /inputs\.only != 'android'/);
  // `only: mac-daemon` adds bundles to an existing release: it builds no client.
  assert.match(jobs.get("next-rs"), /if: inputs\.only != 'mac-daemon' &&/);
  assert.match(jobs.get("android"), /inputs\.only != 'mac-daemon' &&/);
  assert.doesNotMatch(jobs.get("daemon"), /mac-daemon/);
  for (const name of ["next-desktop", "next-android"])
    assert.equal(jobs.get(name), undefined, name);
  for (const name of ["daemon", "daemon-reuse"])
    assert.doesNotMatch(jobs.get(name), /outputs\.client/, name);
  const publish = jobs.get("publish");
  assert.match(
    publish,
    /client == 'classic-beta'\) &&\s+needs\.desktop\.result == 'success' && needs\.android\.result == 'success'/,
  );
  // A staged -next.N publishes on its core (next-core); next-late attaches the rest.
  assert.match(
    publish,
    /client == 'frogg-next' &&\s+\(needs\.next-rs\.result == 'success' \|\| needs\.next-core\.result == 'success'\)/,
  );
  assert.match(
    publish,
    /\(needs\.daemon\.result == 'success' \|\| needs\.daemon-reuse\.result == 'success'\)/,
  );
  assert.match(jobs.get("updater-manifest"), /--client "\$CLIENT"/);
  assert.match(jobs.get("meta"), /for workflow in ci\.yml frogg-next\.yml/);
});

// A -next.N release attaches what its CI run built, and only after resolve-ci-artifacts vetted it.
test("a Frogg Next release reuses its CI run's bundles only when vetted", () => {
  const meta = jobs.get("meta");
  assert.match(meta, /resolve-ci-artifacts\.mjs/);
  assert.match(meta, /reuse: \$\{\{ steps\.reuse\.outputs\.reuse \}\}/);
  assert.match(jobs.get("daemon"), /needs\.meta\.outputs\.reuse != 'true'/);
  assert.match(jobs.get("daemon-reuse"), /needs\.meta\.outputs\.reuse == 'true'/);
  assert.match(jobs.get("daemon-reuse"), /run-id: \$\{\{ inputs\.ci-run \}\}/);
  assert.match(
    jobs.get("next-rs"),
    /ci-run: \$\{\{ needs\.meta\.outputs\.reuse == 'true' && inputs\.ci-run \|\| '' \}\}/,
  );
  // A manual run must start from the tag's stream branch, so a feature branch cannot publish.
  assert.match(meta, /Require the run to start from the tag's stream branch/);
});

test("frogg-next CI gates the cut on its core builds and hands its run to the release", () => {
  const cut = froggJobs.get("next");
  // Node checks and daemon tests gate through needs; the Rust client and daemon bundles gate
  // through wait-core, so the cut starts once the core passes and late platforms attach later.
  for (const gate of ["ci", "rust-daemon"])
    assert.match(cut, new RegExp(`needs\\.${gate}\\.result == 'success'`), gate);
  assert.match(cut, /next-run-jobs\.mjs wait-core/);
  for (const job of [
    "rust client / check",
    "rust client / Browser smoke",
    "rust client / desktop linux-x64",
    "daemon / daemon bundle linux-x64",
  ])
    assert.ok(cut.includes(job), job);
  assert.match(
    cut,
    /github\.event_name != 'pull_request' && github\.ref == 'refs\/heads\/frogg-next'/,
  );
  assert.match(cut, /-f ci-run="\$GITHUB_RUN_ID"/);
  assert.match(froggJobs.get("plan"), /name: stamp-\$\{\{ steps\.version\.outputs\.version \}\}/);
  for (const name of ["rust-client", "daemon"])
    assert.match(froggJobs.get(name), /version: \$\{\{ needs\.plan\.outputs\.version \}\}/, name);
  // Non-blocking builds stay out of the entry workflow.
  assert.doesNotMatch(frogg, /uses: \.\/\.github\/workflows\/(?:ui-next-|electron-)/);
});

const selectedWorkflow = readWorkflow("build-selected.yml");

test("selected builds cannot publish releases, tags, containers, or load signing secrets", () => {
  assert.match(selectedWorkflow, /permissions:\n  contents: read\n/);
  assert.doesNotMatch(
    selectedWorkflow,
    /contents: write|secrets\.|gh (?:release|api)|git push|docker\/build-push-action/,
  );
  assert.doesNotMatch(selectedWorkflow, /^  (?:push|pull_request):/m);
  assert.match(selectedWorkflow, /workflow_dispatch:/);
  assert.equal((selectedWorkflow.match(/uses: actions\/upload-artifact@/g) ?? []).length, 3);
  assert.equal((selectedWorkflow.match(/if-no-files-found: error/g) ?? []).length, 3);
});

test("selected builds use one immutable source and only the requested independent targets", () => {
  assert.equal((selectedWorkflow.match(/ref: \$\{\{ github.sha \}\}/g) ?? []).length, 3);
  assert.equal((selectedWorkflow.match(/persist-credentials: false/g) ?? []).length, 3);
  assert.match(selectedWorkflow, /npm run build:desktop -- --target win-x64/);
  assert.match(selectedWorkflow, /npm run build:daemon-bundle -- --target linux-x64/);
  assert.match(selectedWorkflow, /build-android-apk.mjs --abi arm64-v8a \$GRADLE_WORKER_ARGS/);
  // Hosted runners stay at one worker; only the self-hosted runner gets more.
  assert.match(selectedWorkflow, /GRADLE_WORKER_ARGS: .*\|\| '--serial' \}\}/);
  assert.doesNotMatch(selectedWorkflow, /darwin|macos|linux-arm64|win-arm64|needs:/);
});

test("main CI cuts betas instead of building, and desktop PRs package Windows only", () => {
  const ci = readFileSync(new URL("../../.github/workflows/ci.yml", import.meta.url), "utf8");
  const desktop = readFileSync(
    new URL("../../.github/workflows/electron-desktop.yml", import.meta.url),
    "utf8",
  );
  assert.doesNotMatch(ci, /build-selected\.yml/);
  assert.match(ci, /streams\.mjs beta --skip-check/);
  assert.match(ci, /gh workflow run release\.yml/);
  assert.doesNotMatch(ci, /build:desktop|build-android-apk/);
  assert.deepEqual(
    [...desktop.matchAll(/target: ([\w-]+)/g)].map((match) => match[1]),
    ["win-x64"],
  );
});

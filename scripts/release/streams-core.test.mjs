import assert from "node:assert/strict";
import test from "node:test";
import {
  branchForVersion,
  channelForBranch,
  lineForBranch,
  resolveStreamsConfig,
  upstreamFollowRef,
} from "./streams-config.mjs";
import {
  assertStablePatch,
  forkPromotionVersion,
  nextForkBetaVersion,
  nextForkPatchVersion,
  isReleaseCutSubject,
  isVersionOwnedFile,
  nextBetaVersion,
  nextFroggNextVersion,
  planNextCut,
  promotionVersion,
} from "./streams-core.mjs";

test("the first beta opens the next patch above stable", () => {
  assert.equal(
    nextBetaVersion({ developmentVersion: "1.5.52", stableVersion: "1.5.52" }),
    "1.5.53-beta.1",
  );
  assert.equal(
    nextBetaVersion({ developmentVersion: "1.5.52", stableVersion: null }),
    "1.5.53-beta.1",
  );
});

test("--minor opens the next minor above stable", () => {
  assert.equal(
    nextBetaVersion({ developmentVersion: "1.5.52", stableVersion: "1.5.52", minor: true }),
    "1.6.0-beta.1",
  );
});

test("an open beta line continues", () => {
  assert.equal(
    nextBetaVersion({ developmentVersion: "1.6.0-beta.3", stableVersion: "1.5.60" }),
    "1.6.0-beta.4",
  );
});

test("after a promotion or a stable patch the next beta opens the following patch", () => {
  assert.equal(
    nextBetaVersion({ developmentVersion: "1.6.0-beta.4", stableVersion: "1.6.0" }),
    "1.6.1-beta.1",
  );
  assert.equal(
    nextBetaVersion({ developmentVersion: "1.6.2-beta.1", stableVersion: "1.6.4" }),
    "1.6.5-beta.1",
  );
});

test("--major opens or continues the next major line", () => {
  assert.equal(
    nextBetaVersion({ developmentVersion: "1.6.0-beta.4", stableVersion: "1.5.9", major: true }),
    "2.0.0-beta.1",
  );
  assert.equal(
    nextBetaVersion({ developmentVersion: "2.0.0-beta.1", stableVersion: "1.5.9", major: true }),
    "2.0.0-beta.2",
  );
});

test("a fork starts the upstream line it merged, so its releases carry upstream versions", () => {
  assert.equal(
    nextBetaVersion({
      developmentVersion: "1.6.2",
      stableVersion: "1.6.2",
      upstreamVersion: "1.7.0",
    }),
    "1.7.0-beta.1",
  );
  // Its own open line wins once it has caught up.
  assert.equal(
    nextBetaVersion({
      developmentVersion: "1.7.0-beta.2",
      stableVersion: "1.6.2",
      upstreamVersion: "1.7.0",
    }),
    "1.7.0-beta.3",
  );
  // Upstream behind the fork's stable changes nothing.
  assert.equal(
    nextBetaVersion({
      developmentVersion: "1.7.1",
      stableVersion: "1.7.1",
      upstreamVersion: "1.7.0",
    }),
    "1.7.2-beta.1",
  );
});

test("promotion ships the beta line's version and refuses stale lines", () => {
  assert.equal(
    promotionVersion({ developmentVersion: "1.6.0-beta.4", stableVersion: "1.5.9" }),
    "1.6.0",
  );
  assert.throws(
    () => promotionVersion({ developmentVersion: "1.6.0", stableVersion: "1.5.9" }),
    /not a beta/,
  );
  assert.throws(
    () => promotionVersion({ developmentVersion: "1.6.0-beta.4", stableVersion: "1.6.0" }),
    /nothing to promote/,
  );
});

test("a stable patch stays below the beta line", () => {
  assert.doesNotThrow(() =>
    assertStablePatch({ nextStable: "1.5.10", developmentVersion: "1.6.0-beta.1" }),
  );
  assert.doesNotThrow(() =>
    assertStablePatch({ nextStable: "1.6.0", developmentVersion: "1.6.0-beta.1" }),
  );
  assert.throws(
    () => assertStablePatch({ nextStable: "1.6.1", developmentVersion: "1.6.0-beta.1" }),
    /Promote it instead/,
  );
});

test("version-owned files and release cuts are recognised", () => {
  for (const file of [
    "package.json",
    "apps/ui/package.json",
    "packages/server/package.json",
    "package-lock.json",
    "apps/daemon-rs/Cargo.toml",
    "apps/daemon-rs/Cargo.lock",
    "apps/client/Cargo.toml",
    "apps/client/Cargo.lock",
    "deploy/nix/npm-deps.hash",
  ]) {
    assert.equal(isVersionOwnedFile(file), true, file);
  }
  assert.equal(isVersionOwnedFile("apps/ui/src/package.json"), false);
  assert.equal(isVersionOwnedFile("brands/frogg/brand.json"), false);
  assert.equal(isReleaseCutSubject("chore(release): cut 1.6.0"), true);
  assert.equal(isReleaseCutSubject("chore(release): promote main 1.6.0-beta.2 to stable"), true);
  assert.equal(isReleaseCutSubject("fix(release): cut fewer assets"), false);
});

test("streams config defaults, fork upstream, and validation", () => {
  const defaults = resolveStreamsConfig(undefined);
  assert.deepEqual(defaults, {
    development: "main",
    stable: "stable",
    next: "frogg-next",
    upstream: null,
  });
  assert.equal(lineForBranch(defaults, "frogg-next"), "next");
  assert.equal(lineForBranch(defaults, "main"), "beta");
  assert.equal(lineForBranch(defaults, "stable"), "stable");
  assert.equal(branchForVersion(defaults, "v1.6.0-next.2"), "frogg-next");
  assert.throws(() => resolveStreamsConfig({ next: "main" }), /streams\.next must differ/);
  assert.equal(channelForBranch(defaults, "stable"), "stable");
  assert.equal(channelForBranch(defaults, "main"), "beta");
  assert.equal(channelForBranch(defaults, "feat/x"), "beta");
  assert.equal(branchForVersion(defaults, "v1.6.0-beta.1"), "main");
  assert.equal(branchForVersion(defaults, "v1.6.0"), "stable");

  const fork = resolveStreamsConfig({
    development: "develop",
    stable: "release",
    upstream: { repository: "frogg-app/frogg" },
  });
  assert.deepEqual(fork.upstream, {
    remote: "upstream",
    suffix: null,
    repository: "frogg-app/frogg",
    development: "main",
    stable: "stable",
    follow: "stable",
  });
  assert.equal(upstreamFollowRef(fork), "upstream/stable");
  assert.equal(
    upstreamFollowRef(resolveStreamsConfig({ upstream: { follow: "development" } })),
    "upstream/main",
  );
  assert.throws(() => resolveStreamsConfig({ development: "x", stable: "x" }), /different/);
  assert.throws(() => resolveStreamsConfig({ stable: "--force" }), /branch name/);
  assert.throws(() => resolveStreamsConfig({ upstream: { follow: "nightly" } }), /follow/);
});

test("a fork keeps upstream's numbers and counts its own builds after them", () => {
  // Following upstream's releases: a candidate of upstream 1.9.0 before rollout.
  assert.equal(
    nextForkBetaVersion({
      developmentVersion: "1.8.0-acme.2",
      upstreamVersion: "1.9.0",
      suffix: "acme",
    }),
    "1.9.0-rc.1.acme.1",
  );
  assert.equal(
    nextForkBetaVersion({
      developmentVersion: "1.9.0-rc.1.acme.1",
      upstreamVersion: "1.9.0",
      suffix: "acme",
    }),
    "1.9.0-rc.1.acme.2",
  );
  // Following upstream's betas.
  assert.equal(
    nextForkBetaVersion({
      developmentVersion: "1.9.0-rc.1.acme.2",
      upstreamVersion: "1.10.0-beta.3",
      suffix: "acme",
    }),
    "1.10.0-beta.3.acme.1",
  );
  assert.equal(
    forkPromotionVersion({
      developmentVersion: "1.9.0-rc.1.acme.2",
      stableVersion: "1.8.0-acme.2",
      suffix: "acme",
    }),
    "1.9.0-acme.1",
  );
  // Fork-only work on an upstream version already shipped continues its build counter.
  assert.equal(
    forkPromotionVersion({
      developmentVersion: "1.9.0-rc.1.acme.4",
      stableVersion: "1.9.0-acme.1",
      suffix: "acme",
    }),
    "1.9.0-acme.2",
  );
  assert.throws(
    () =>
      forkPromotionVersion({
        developmentVersion: "1.9.0-acme.1",
        stableVersion: null,
        suffix: "acme",
      }),
    /not a beta/,
  );
  assert.equal(
    nextForkPatchVersion({ stableVersion: "1.9.0-acme.2", suffix: "acme" }),
    "1.9.0-acme.3",
  );
  assert.equal(nextForkPatchVersion({ stableVersion: "1.9.0", suffix: "acme" }), "1.9.0-acme.1");
  assert.throws(() => resolveStreamsConfig({ upstream: { suffix: "beta" } }), /not a channel name/);
});

test("Frogg Next prereleases follow the development line's core", () => {
  assert.equal(
    nextFroggNextVersion({ nextVersion: "1.6.14-beta.3", developmentVersion: "1.6.14-beta.4" }),
    "1.6.14-next.1",
  );
  assert.equal(
    nextFroggNextVersion({ nextVersion: "1.6.14-next.1", developmentVersion: "1.6.14-beta.6" }),
    "1.6.14-next.2",
  );
  assert.equal(
    nextFroggNextVersion({ nextVersion: "1.6.14-next.4", developmentVersion: "1.6.15-beta.1" }),
    "1.6.15-next.1",
  );
  assert.throws(
    () =>
      nextFroggNextVersion({ nextVersion: "1.6.16-next.1", developmentVersion: "1.6.15-beta.1" }),
    /ahead of the development line/,
  );
  // A minor or major lead is Frogg Next's own line (1.8 while main is on 1.7).
  assert.equal(
    nextFroggNextVersion({ nextVersion: "1.8.0-next.0", developmentVersion: "1.7.3-beta.3" }),
    "1.8.0-next.1",
  );
  assert.equal(
    nextFroggNextVersion({ nextVersion: "2.0.0-next.3", developmentVersion: "1.7.3-beta.3" }),
    "2.0.0-next.4",
  );
});

test("a green run cuts the commit it tested, wherever the branch is", () => {
  const base = { tested: "a".repeat(40), testedOnBranch: true, testedIsReleaseCut: false };
  assert.deepEqual(planNextCut({ ...base, tip: "a".repeat(40), coveringTags: [] }), {
    action: "fast-forward",
  });
  assert.deepEqual(planNextCut({ ...base, tip: "b".repeat(40), coveringTags: [] }), {
    action: "merge",
  });
  assert.match(
    planNextCut({ ...base, tip: "b".repeat(40), coveringTags: ["v1.6.14-next.3"] }).reason,
    /already ships in v1\.6\.14-next\.3/,
  );
  assert.equal(
    planNextCut({ ...base, testedIsReleaseCut: true, tip: "a".repeat(40), coveringTags: [] })
      .action,
    "skip",
  );
  assert.match(
    planNextCut({ ...base, testedOnBranch: false, tip: "b".repeat(40), coveringTags: [] }).reason,
    /no longer on the branch/,
  );
});

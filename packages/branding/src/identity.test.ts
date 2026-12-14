import assert from "node:assert/strict";
import { test } from "node:test";
import { releasesToken } from "./identity.js";
import { resolveBrandManifest } from "./schema.js";

const manifest = {
  schemaVersion: 1,
  id: "acme",
  name: "Acme Studio",
  applicationId: "com.acme.studio",
  daemonPort: 10099,
  envPrefix: "ACME",
  assets: { icon: "icon.png" },
};

test("the release token is read under the build's own prefix", () => {
  const stable = resolveBrandManifest(manifest);
  assert.equal(releasesToken(stable, { ACME_RELEASES_TOKEN: " t " }), "t");
  assert.equal(releasesToken(stable, { ACME_BETA_RELEASES_TOKEN: "t" }), undefined);
});

test("a beta build falls back to the stable channel's token", () => {
  const beta = resolveBrandManifest(manifest, { channel: "beta" });
  assert.equal(beta.channels.stable.envPrefix, "ACME");
  assert.equal(beta.channels.beta.envPrefix, "ACME_BETA");
  assert.equal(releasesToken(beta, { ACME_RELEASES_TOKEN: "stable" }), "stable");
  assert.equal(
    releasesToken(beta, { ACME_RELEASES_TOKEN: "stable", ACME_BETA_RELEASES_TOKEN: "own" }),
    "own",
  );
  assert.equal(releasesToken(beta, {}), undefined);
});

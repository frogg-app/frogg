import assert from "node:assert/strict";
import { test } from "node:test";
import { listReleases, retryTransientMissing } from "./verify-release-assets.mjs";

test("release discovery preserves draft and published entries across paginated output", () => {
  const draft = { id: 1, tag_name: "v0.6.13", draft: true, assets: [] };
  const published = { id: 2, tag_name: "v0.6.7", draft: false, assets: [] };
  const result = listReleases((args) => {
    assert.ok(args.includes("--paginate"));
    assert.ok(!args.includes("--slurp"));
    return `${JSON.stringify(draft)}\n${JSON.stringify(published)}\n`;
  }, "frogg-app/frogg");
  assert.deepEqual(result, [draft, published]);
});

test("empty release discovery does not manufacture a release", () => {
  assert.deepEqual(
    listReleases(() => "", "frogg-app/frogg"),
    [],
  );
});

test("a momentarily missing feed is re-read, other failures are not", async () => {
  let calls = 0;
  const result = await retryTransientMissing(
    async () => {
      calls += 1;
      if (calls < 3) throw new Error("Frogg Next RS asset is not uploaded: frogg-next-latest.json");
      return "ok";
    },
    { sleep: async () => {} },
  );
  assert.equal(result, "ok");
  assert.equal(calls, 3);

  let mismatches = 0;
  await assert.rejects(
    retryTransientMissing(
      async () => {
        mismatches += 1;
        throw new Error("Release identity mismatch");
      },
      { sleep: async () => {} },
    ),
    /identity mismatch/,
  );
  assert.equal(mismatches, 1);

  let gone = 0;
  await assert.rejects(
    retryTransientMissing(
      async () => {
        gone += 1;
        throw new Error("No Frogg Next feed is uploaded: x");
      },
      { attempts: 4, sleep: async () => {} },
    ),
    /No Frogg Next feed/,
  );
  assert.equal(gone, 4);
});

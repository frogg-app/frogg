import assert from "node:assert/strict";
import { tsImport } from "tsx/esm/api";
import test from "node:test";

const { selectBrandDirectory } = await tsImport("./branding/resolve.mts", import.meta.url);

test("development builds without a selection fall back to stock Frogg", () => {
  assert.equal(selectBrandDirectory(undefined, {}), "brands/frogg");
  assert.equal(selectBrandDirectory(undefined, { FROGG_BRAND_DIR: "brands/acme" }), "brands/acme");
  assert.equal(
    selectBrandDirectory("brands/cli", { FROGG_BRAND_DIR: "brands/acme" }),
    "brands/cli",
  );
});

test("release builds refuse to fall back to stock Frogg", () => {
  for (const FROGG_BRAND_REQUIRED of ["1", "true"]) {
    for (const FROGG_BRAND_DIR of [undefined, "", "  "]) {
      assert.throws(
        () => selectBrandDirectory(undefined, { FROGG_BRAND_REQUIRED, FROGG_BRAND_DIR }),
        /FROGG_BRAND_REQUIRED is set but no brand was selected/,
      );
    }
  }
  const env = { FROGG_BRAND_REQUIRED: "1", FROGG_BRAND_DIR: "brands/acme" };
  assert.equal(selectBrandDirectory(undefined, env), "brands/acme");
  assert.equal(selectBrandDirectory("brands/acme", { FROGG_BRAND_REQUIRED: "1" }), "brands/acme");
});

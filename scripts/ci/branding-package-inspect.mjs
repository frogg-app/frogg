// Inspect actual Electron package identity and app-only resources.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile, readdir } from "node:fs/promises";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { loadBrand } from "../dev/branding/load.cjs";
const brand = loadBrand();
const root = path.resolve("apps/desktop/release");
const version = JSON.parse(await readFile("package.json", "utf8")).version;
// Normally the package under test was built for the machine running this check.
// A cross-build (Windows under wine on a Linux runner) breaks that assumption:
// electron-builder writes win-unpacked/ while process.platform says "linux".
// BRANDING_INSPECT_PLATFORM names the target explicitly for those jobs.
const platform =
  process.env.BRANDING_INSPECT_PLATFORM ||
  (process.platform === "win32" ? "win" : process.platform);
let folder = platform === "win" ? "win-unpacked" : "linux-unpacked";
if (platform === "darwin") folder = process.arch === "arm64" ? "mac-arm64" : "mac";
let application = path.join(root, folder);
if (platform === "darwin") {
  const bundles = (await readdir(application)).filter((name) => name.endsWith(".app"));
  assert.equal(bundles.length, 1, "exactly one desktop application bundle was produced");
  application = path.join(application, bundles[0], "Contents");
}
const resources = path.join(application, platform === "darwin" ? "Resources" : "resources");
const plist = path.join(application, "Info.plist");
const executableName =
  platform === "darwin"
    ? execFileSync("plutil", ["-extract", "CFBundleExecutable", "raw", "-o", "-", plist], {
        encoding: "utf8",
      }).trim()
    : brand.id;
assert.ok(
  executableName && path.basename(executableName) === executableName,
  "selected desktop executable name is a basename",
);
const binary =
  platform === "darwin"
    ? path.join(application, "MacOS", executableName)
    : path.join(application, `${brand.id}${platform === "win" ? ".exe" : ""}`);
assert.ok(existsSync(binary), "selected desktop executable was produced");
assert.ok(existsSync(path.join(resources, "app.asar")));
assert.ok(existsSync(path.join(resources, "app-dist")));
assert.equal(existsSync(path.join(resources, "daemon-bundle")), false);
const packaged = JSON.parse(await readFile(path.join(resources, "brand.json"), "utf8"));
assert.equal(packaged.id, brand.id);
assert.equal(packaged.applicationId, brand.applicationId);
// loadBrand() re-prepares from the ambient environment, so a step that lost FROGG_BRAND_DIR
// compares a stock Frogg package against a stock Frogg brand and passes. Release builds know
// the identity they expect (FROGG_EXPECTED_BRAND_ID) and must not ship Frogg.
if (process.env.FROGG_EXPECTED_BRAND_ID) {
  assert.equal(
    packaged.id,
    process.env.FROGG_EXPECTED_BRAND_ID,
    "packaged brand is the release's brand",
  );
}
if (["1", "true"].includes(process.env.FROGG_BRAND_REQUIRED ?? "")) {
  assert.notEqual(packaged.id, "frogg", "a release build must not package stock Frogg");
}
const artifacts = await readdir(root);
assert.ok(artifacts.some((name) => name.startsWith(`${brand.artifactPrefix}-${version}-`)));
if (platform === "darwin") {
  const id = execFileSync("plutil", ["-extract", "CFBundleIdentifier", "raw", "-o", "-", plist], {
    encoding: "utf8",
  }).trim();
  assert.equal(id, brand.applicationId);
}
console.log(`${brand.name}: Electron package identity and app-only resources verified`);

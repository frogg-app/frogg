// Stamps a release version into the working tree without committing: the root package.json,
// every workspace package.json and the versioned Cargo manifests and lockfiles
// (sync-workspace-versions.mjs). Frogg Next CI builds a push's artifacts at the version the cut
// will give it (`streams.mjs next --print`), so the release run attaches those artifacts instead
// of building them again (resolve-ci-artifacts.mjs checks the versions agree).
//
//   node scripts/ci/stamp-version.mjs <version>
import { execFileSync } from "node:child_process";
import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseChannelVersion } from "../release/release-channel.mjs";

const rootDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

const requested = process.argv[2] ?? "";
const parsed = parseChannelVersion(requested);
if (!parsed) {
  process.stderr.write(`usage: stamp-version.mjs <version>; "${requested}" is not a version\n`);
  process.exit(1);
}

const file = path.join(rootDir, "package.json");
const pkg = JSON.parse(readFileSync(file, "utf8"));
if (pkg.version === parsed.version) {
  process.stdout.write(`Already at ${parsed.version}\n`);
} else {
  process.stdout.write(`Stamping ${parsed.version} over ${pkg.version}\n`);
  pkg.version = parsed.version;
  writeFileSync(file, `${JSON.stringify(pkg, null, 2)}\n`);
}
execFileSync(
  process.execPath,
  [path.join(rootDir, "scripts/release/sync-workspace-versions.mjs")],
  {
    cwd: rootDir,
    stdio: "inherit",
  },
);

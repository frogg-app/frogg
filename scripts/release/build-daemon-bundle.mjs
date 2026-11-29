#!/usr/bin/env node
// Builds a self-contained daemon bundle for one platform/arch:
//
//   dist/bundles/Frogg-<version>-<platform>-<arch>-daemon.tar.gz  (Linux, macOS)
//   dist/bundles/Frogg-<version>-win-<arch>-daemon.zip            (Windows)
//
// Layout inside the archive (one stable internal top-level directory):
//   node/      official Node.js runtime from nodejs.org (verified, trimmed);
//              node/bin/node on unix, node/node.exe on Windows
//   daemon/    packages/server, apps/cli and the workspace libraries they need,
//              plus a production node_modules resolved for the target platform
//   bin/frogg    launcher: exec node/bin/node daemon/apps/cli/dist/index.js "$@"
//   bin/frogg  same launcher under the upstream name
//              (bin/frogg.cmd and bin/frogg.cmd on Windows; the zip holds no symlinks)
//   bin/frogg-daemond  only with --rust-front (Frogg Next bundles; .exe on Windows): the
//              Rust daemon (apps/daemon-rs). On the Frogg Next line the CLI starts it instead
//              of the Node supervisor (<PREFIX>_RS_FRONT=0 opts out).
//   manifest.json
//
// The launcher runs the CLI, and the CLI starts the daemon through
// packages/server/dist/scripts/supervisor-entrypoint.js — the same launch
// contract the Nix package and Docker image follow (see
// scripts/ci/daemon-launch-contract.test.mjs). Nothing here starts
// daemon-worker directly.
//
// Prerequisites: `npm run build:server && npm run build:daemon-web-ui`.
// Usage: node scripts/release/build-daemon-bundle.mjs [--target linux-x64]
//        [--node-version 22.x.y] [--out-dir dist/bundles] [--keep-staging]
//        [--rust-front apps/daemon-rs/target/<triple>/release/frogg-daemond]
// Targets: linux-x64, linux-arm64, darwin-x64, darwin-arm64, win-x64, win-arm64.
// Every target cross-builds from Linux: the runtime and platform packages are
// downloaded, nothing is compiled.

import { daemonArtifactName } from "../../packages/branding/src/artifact-contract.mjs";
import { parseChannelVersion } from "./release-channel.mjs";
import { existsSync } from "node:fs";
import { loadBrand } from "../dev/branding/load.cjs";
import {
  chmod,
  copyFile,
  lstat,
  mkdir,
  readdir,
  readFile,
  readlink,
  rename,
  rm,
  writeFile,
} from "node:fs/promises";
import path from "node:path";
import { parseArgs } from "node:util";

import {
  DEFAULT_NODE_VERSION,
  fetchNodeRuntime,
  installNodeRuntime,
} from "./daemon-bundle-node-runtime.mjs";
import {
  installPlatformPackages,
  prunePlatformPackages,
} from "./daemon-bundle-platform-packages.mjs";
import {
  copyTree,
  directorySize,
  findNodeModulesDirs,
  formatMiB,
  run,
  sha256File,
} from "./daemon-bundle-utils.mjs";
import { createZipFromDirectory } from "./daemon-bundle-zip.mjs";

const brand = loadBrand();
const REPO_ROOT = path.resolve(import.meta.dirname, "../..");
export const SUPPORTED_TARGETS = [
  "linux-x64",
  "linux-arm64",
  "darwin-x64",
  "darwin-arm64",
  "win-x64",
  "win-arm64",
];

// Workspaces that make up the daemon. Order does not matter for the copy;
// npm resolves them from the narrowed root package.json written below.
export const DAEMON_WORKSPACES = [
  "packages/branding",
  "packages/protocol",
  "packages/client",
  "packages/relay",
  "packages/highlight",
  "packages/server",
  "apps/cli",
];

// Files inside a workspace that are needed at runtime.
const WORKSPACE_KEEP = [
  "package.json",
  "dist",
  "bin",
  ".env.example",
  "README.md",
  "LICENSE",
  "NOTICE",
];

const LAUNCHER = `#!/bin/sh
# Frogg daemon bundle launcher. Resolves its own location through symlinks so
# ~/.local/bin/frogg -> .../current/bin/frogg keeps working after upgrades.
self="$0"
while [ -L "$self" ]; do
  link="$(readlink "$self")"
  case "$link" in
    /*) self="$link" ;;
    *) self="$(dirname "$self")/$link" ;;
  esac
done
root="$(cd "$(dirname "$self")/.." && pwd)"
FROGG_NODE_ENV="\${FROGG_NODE_ENV:-production}"
export FROGG_NODE_ENV
exec "$root/node/bin/node" --disable-warning=DEP0040 "$root/daemon/apps/cli/dist/index.js" "$@"
`;

// Windows launcher. %~dp0 is the directory of the script with a trailing
// backslash. The desktop app does not go through this file (it runs node.exe
// directly); it exists for humans and for FROGG_CLI.
export const WINDOWS_LAUNCHER = [
  "@echo off",
  "setlocal",
  'set "FROGG_ROOT=%~dp0.."',
  'if not defined FROGG_NODE_ENV set "FROGG_NODE_ENV=production"',
  '"%FROGG_ROOT%\\node\\node.exe" --disable-warning=DEP0040 "%FROGG_ROOT%\\daemon\\apps\\cli\\dist\\index.js" %*',
  "",
].join("\r\n");

/**
 * Resolves a `<platform>-<arch>` target to the names each tool uses for it.
 * `platform` is the bundle/nodejs.org name ("win"); npm and node-pty say "win32".
 */
export function parseTarget(value) {
  const [platform, arch] = value.split("-");
  if (!SUPPORTED_TARGETS.includes(value)) {
    throw new Error(
      `Unsupported target "${value}". Expected one of: ${SUPPORTED_TARGETS.join(", ")}`,
    );
  }
  const npmPlatform = platform === "win" ? "win32" : platform;
  return { platform, arch, npmPlatform, isWindows: platform === "win" };
}

function parseCli() {
  const { values } = parseArgs({
    options: {
      target: {
        type: "string",
        default: `${process.platform}-${process.arch}`,
      },
      "node-version": { type: "string", default: DEFAULT_NODE_VERSION },
      "out-dir": {
        type: "string",
        default: path.join(REPO_ROOT, "dist", "bundles"),
      },
      "keep-staging": { type: "boolean", default: false },
      // The version recorded in manifest.json, which is what install.sh uses for
      // its `versions/<v>` directory. Defaults to package.json. A downstream
      // rebuild of the same upstream release (`vX.Y.Z-gl.N`) must pass the full
      // tag here, or every rebuild installs over the same directory and looks
      // already-current to anything comparing installed versions. Artifact
      // *filenames* deliberately keep the bare upstream version.
      "release-version": { type: "string", default: "" },
      // A prebuilt apps/daemon-rs binary for this target, packaged as bin/frogg-daemond.
      "rust-front": { type: "string", default: "" },
    },
  });
  return {
    ...parseTarget(values.target),
    nodeVersion: values["node-version"],
    outDir: path.resolve(values["out-dir"]),
    keepStaging: values["keep-staging"],
    releaseVersion: values["release-version"] || process.env.FROGG_RELEASE_VERSION || "",
    rustFront: values["rust-front"] ? path.resolve(values["rust-front"]) : "",
  };
}

function assertBuilt() {
  const required = [
    "packages/server/dist/scripts/supervisor-entrypoint.js",
    "packages/server/dist/server/server/execution-service/worker.js",
    "apps/cli/dist/index.js",
    "packages/protocol/dist",
    "packages/client/dist",
  ];
  for (const relativePath of required) {
    if (!existsSync(path.join(REPO_ROOT, relativePath))) {
      throw new Error(`Missing ${relativePath}. Run \`npm run build:server\` first.`);
    }
  }
  if (!existsSync(path.join(REPO_ROOT, "packages/server/dist/server/web-ui/index.html"))) {
    console.warn(
      "warning: web UI not built (npm run build:daemon-web-ui); bundle will not serve it",
    );
  }
}

function excludeBuildArtifacts(relativePath) {
  return (
    relativePath.endsWith(".map") ||
    relativePath.endsWith(".tsbuildinfo") ||
    relativePath.endsWith(".d.ts") ||
    relativePath.endsWith(".d.mts") ||
    relativePath.endsWith(".test.js") ||
    relativePath.endsWith(".e2e.test.js")
  );
}

async function stageWorkspaces(daemonDir, rootPackage) {
  for (const notice of ["LICENSE", "NOTICE", "licenses/speech-model-notices.md"]) {
    await copyFile(path.join(REPO_ROOT, notice), path.join(daemonDir, path.basename(notice)));
  }
  for (const workspace of DAEMON_WORKSPACES) {
    const source = path.join(REPO_ROOT, workspace);
    const target = path.join(daemonDir, workspace);
    await mkdir(target, { recursive: true });
    for (const entry of WORKSPACE_KEEP) {
      const entrySource = path.join(source, entry);
      if (!existsSync(entrySource)) continue;
      await copyTree(entrySource, path.join(target, entry), excludeBuildArtifacts);
    }
    const pkgPath = path.join(target, "package.json");
    const pkg = JSON.parse(await readFile(pkgPath, "utf8"));
    delete pkg.scripts;
    delete pkg.devDependencies;
    await writeFile(pkgPath, `${JSON.stringify(pkg, null, 2)}\n`);
  }

  const narrowed = {
    name: rootPackage.name,
    version: rootPackage.version,
    private: true,
    workspaces: DAEMON_WORKSPACES,
    overrides: rootPackage.overrides,
    engines: rootPackage.engines,
  };
  await writeFile(path.join(daemonDir, "package.json"), `${JSON.stringify(narrowed, null, 2)}\n`);
  await copyTree(
    path.join(REPO_ROOT, "package-lock.json"),
    path.join(daemonDir, "package-lock.json"),
    () => false,
  );
}

async function installProductionDependencies(daemonDir, platform, arch) {
  console.log(`Installing production dependencies for ${platform}-${arch}...`);
  await run(
    "npm",
    [
      "install",
      "--omit=dev",
      "--ignore-scripts",
      "--no-audit",
      "--no-fund",
      "--os",
      platform,
      "--cpu",
      arch,
      "--workspace=@frogg/server",
      "--workspace=@frogg/cli",
    ],
    {
      cwd: daemonDir,
      env: { ...process.env, ONNXRUNTIME_NODE_INSTALL: "skip" },
    },
  );
  await rm(path.join(daemonDir, "package-lock.json"), { force: true });
}

// Re-applies the repo's patch-package patches that touch daemon dependencies.
// `npm install --ignore-scripts` skips the root postinstall that normally does this.
async function applyDependencyPatches(daemonDir) {
  const patchesDir = path.join(REPO_ROOT, "patches");
  const patchBin = path.join(REPO_ROOT, "node_modules", ".bin", "patch-package");
  const sdkDir = path.join(daemonDir, "node_modules", "@opencode-ai", "sdk");
  if (!existsSync(patchBin) || !existsSync(sdkDir)) return;
  const tempPatchDir = path.join(daemonDir, ".bundle-patches");
  await mkdir(tempPatchDir, { recursive: true });
  for (const file of await readdir(patchesDir)) {
    if (file.startsWith("@opencode-ai+sdk+")) {
      await copyFile(path.join(patchesDir, file), path.join(tempPatchDir, file));
    }
  }
  try {
    await run(patchBin, ["--patch-dir", ".bundle-patches"], { cwd: daemonDir });
  } finally {
    await rm(tempPatchDir, { recursive: true, force: true });
  }
}

export const RUST_FRONT_BINARY = "frogg-daemond";

/**
 * Packages the Rust daemon as bin/frogg-daemond (bin/frogg-daemond.exe on Windows, where it
 * supervises the worker over a named pipe). It runs the bundle's node/ runtime and worker.
 */
async function stageRustFront(stagingDir, binary, isWindows) {
  if (!binary) return null;
  if (!existsSync(binary)) throw new Error(`--rust-front binary not found: ${binary}`);
  const name = isWindows ? `${RUST_FRONT_BINARY}.exe` : RUST_FRONT_BINARY;
  const target = path.join(stagingDir, "bin", name);
  await copyFile(binary, target);
  if (!isWindows) await chmod(target, 0o755);
  return { binary: `bin/${name}`, flag: `${brand.envPrefix}_RS_FRONT` };
}

async function writeLaunchers(stagingDir, isWindows) {
  const binDir = path.join(stagingDir, "bin");
  await mkdir(binDir, { recursive: true });
  for (const name of brand.legacyFrogg ? [brand.cliName, "frogg"] : [brand.cliName]) {
    if (isWindows) {
      await writeFile(path.join(binDir, `${name}.cmd`), WINDOWS_LAUNCHER);
      continue;
    }
    const launcherPath = path.join(binDir, name);
    await writeFile(launcherPath, LAUNCHER);
    await chmod(launcherPath, 0o755);
  }
}

// npm creates node_modules/.bin as symlinks on the build host. They are not
// used at runtime (the CLI resolves bins through require.resolve) and a zip
// must not carry symlinks, so the Windows bundle drops them.
async function removeBinLinkDirs(daemonDir) {
  for (const nodeModulesDir of await findNodeModulesDirs(daemonDir)) {
    await rm(path.join(nodeModulesDir, ".bin"), {
      recursive: true,
      force: true,
    });
  }
}

// npm links workspaces as daemon/node_modules/@frogg/<name> -> ../../packages/<name>.
// The Windows zip cannot carry symlinks, so the library workspaces move into
// node_modules for real (nothing references daemon/packages by path) and the
// CLI, whose dist/index.js is the launch entry, is copied so both paths exist.
async function materializeWorkspaceLinks(daemonDir) {
  const scopeDir = path.join(daemonDir, "node_modules", "@frogg");
  if (!existsSync(scopeDir)) return;
  for (const entry of await readdir(scopeDir)) {
    const linkPath = path.join(scopeDir, entry);
    if (!(await lstat(linkPath)).isSymbolicLink()) continue;
    const target = path.resolve(scopeDir, await readlink(linkPath));
    await rm(linkPath, { force: true });
    if (path.relative(daemonDir, target).startsWith("apps")) {
      await copyTree(target, linkPath, () => false);
    } else {
      await rename(target, linkPath);
    }
  }
  await rm(path.join(daemonDir, "packages"), { recursive: true, force: true });
}

export async function packBundle({ stagingDir, bundleName, archiveName, outDir, isWindows }) {
  const archivePath = path.join(outDir, archiveName);
  console.log(`Packing ${path.relative(REPO_ROOT, archivePath)}...`);
  await rm(archivePath, { force: true });
  if (isWindows) {
    await createZipFromDirectory(stagingDir, bundleName, archivePath);
  } else {
    await run("tar", ["-czf", archivePath, "-C", path.dirname(stagingDir), bundleName]);
  }
  const digest = await sha256File(archivePath);
  await writeFile(`${archivePath}.sha256`, `${digest}  ${path.basename(archivePath)}\n`);
  const legacyPath = path.join(outDir, `${bundleName}.${isWindows ? "zip" : "tar.gz"}`);
  if (brand.legacyFrogg && legacyPath !== archivePath) {
    await copyFile(archivePath, legacyPath);
    await writeFile(`${legacyPath}.sha256`, `${digest}  ${path.basename(legacyPath)}\n`);
  }
  return { archivePath, digest };
}

/**
 * Bundle filenames carry the release's upstream version: a fork build `1.8.0-acme.2` ships
 * `...-1.8.0-<platform>-<arch>`, and a beta keeps its channel part (`1.8.0-rc.1`). The CLI
 * updater and install.sh look the bundle up by the same rule (`artifactVersion`).
 */
export function daemonAssetName(version, platform, arch) {
  return daemonArtifactName(brand, bundleArtifactVersion(version), platform, arch);
}

function bundleArtifactVersion(version) {
  const parsed = parseChannelVersion(version);
  if (!parsed) return version;
  return parsed.upstream ? `${parsed.core}-${parsed.upstream}` : parsed.core;
}

async function main() {
  const {
    platform,
    arch,
    npmPlatform,
    isWindows,
    nodeVersion,
    outDir,
    keepStaging,
    releaseVersion,
    rustFront,
  } = parseCli();
  const rootPackage = JSON.parse(await readFile(path.join(REPO_ROOT, "package.json"), "utf8"));
  const version = rootPackage.version;
  // Guard the two apart: the manifest version may add a downstream suffix, but it
  // must still describe this build, so it has to start with the workspace version.
  if (releaseVersion && releaseVersion !== version && !releaseVersion.startsWith(`${version}-`)) {
    throw new Error(
      `--release-version ${releaseVersion} does not match package.json ${version}; expected ${version} or ${version}-<suffix>`,
    );
  }
  const manifestVersion = releaseVersion || version;
  const bundleName = `${brand.daemonArtifactPrefix}-${version}-${platform}-${arch}`;
  const archiveName = daemonAssetName(version, platform, arch);
  const stagingDir = path.join(outDir, "staging", bundleName);
  const daemonDir = path.join(stagingDir, "daemon");

  assertBuilt();
  const webStamp = JSON.parse(
    await readFile(
      path.join(REPO_ROOT, "packages/server/dist/server/web-ui/brand-build.json"),
      "utf8",
    ),
  );
  const provenance = JSON.parse(
    await readFile(path.join(REPO_ROOT, ".generated/branding/provenance.json"), "utf8"),
  );
  if (webStamp.configFingerprint !== provenance.configFingerprint)
    throw new Error(
      "Daemon web UI has stale branding; run npm run build:daemon-web-ui with the selected brand",
    );
  await rm(stagingDir, { recursive: true, force: true });
  await mkdir(daemonDir, { recursive: true });

  const nodeArchive = await fetchNodeRuntime({
    version: nodeVersion,
    platform,
    arch,
    cacheDir: path.join(outDir, "cache"),
  });
  await installNodeRuntime(nodeArchive, path.join(stagingDir, "node"), platform);

  await stageWorkspaces(daemonDir, rootPackage);
  await installProductionDependencies(daemonDir, npmPlatform, arch);
  await installPlatformPackages(daemonDir, npmPlatform, arch);
  await prunePlatformPackages(daemonDir, npmPlatform, arch);
  await applyDependencyPatches(daemonDir);
  if (isWindows) {
    await removeBinLinkDirs(daemonDir);
    await materializeWorkspaceLinks(daemonDir);
  }
  await writeLaunchers(stagingDir, isWindows);
  const rustFrontManifest = await stageRustFront(stagingDir, rustFront, isWindows);

  const manifest = {
    ...JSON.parse(
      await readFile(path.join(REPO_ROOT, ".generated/branding/provenance.json"), "utf8"),
    ),
    name: brand.daemonArtifactPrefix,
    version: manifestVersion,
    platform,
    arch,
    node: nodeVersion,
    ...(rustFrontManifest ? { rustFront: rustFrontManifest } : {}),
    builtAt: new Date().toISOString(),
  };
  await writeFile(path.join(stagingDir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`);

  const { archivePath, digest } = await packBundle({
    stagingDir,
    bundleName,
    archiveName,
    outDir,
    isWindows,
  });

  const unpacked = await directorySize(stagingDir);
  const packed = (await readFile(archivePath)).byteLength;
  console.log(`Bundle: ${archivePath}`);
  console.log(
    `  unpacked: ${formatMiB(unpacked)}  archive: ${formatMiB(packed)}  sha256: ${digest}`,
  );

  if (!keepStaging) {
    await rm(stagingDir, { recursive: true, force: true });
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === path.resolve(import.meta.filename)) {
  main().catch((error) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  });
}

// Release assets of Frogg Next, the Rust client (apps/client, .github/workflows/rust-client.yml).
//
// Renames the Tauri bundles of every platform to Frogg-Next-<version>-<platform>-<arch>.<ext>,
// writes Frogg-Next-<version>-SHA256SUMS and:
// - frogg-next-latest.json, Tauri v2's static updater manifest, when the bundles carry updater
//   signatures (built with the updater key). The app's updater (apps/client/src-tauri/src/updates.rs)
//   picks the newest release of its channel that carries that feed.
// - frogg-next-latest.yml, frogg-next-latest-linux.yml and frogg-next-latest-mac.yml: the
//   electron-updater feeds the retired Electron Frogg Next reads (apps/ui-next/desktop, up to
//   1.6.14-next.27). They point at the Tauri NSIS installer and AppImage, so an Electron install
//   updates itself onto the Rust build; the Mac feed only marks the release, since the Electron
//   Mac build offers the dmg (Frogg-Next-<v>-mac-<arch>.dmg) for download. The deb keeps the
//   Electron name (Frogg-Next-<v>-linux-x86_64.deb) and the same package name, so it upgrades.
//   The Expo Android app updates to Frogg-Next-<v>-android-universal.apk by name too.
//
//   node scripts/release/rust-client-assets.mjs --in <bundles> --out <dir> --version <v>
//     [--repo owner/name] [--tag vX.Y.Z-next.N] [--pub-date <iso>]
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { pathToFileURL } from "node:url";

export const RUST_CLIENT_PREFIX = "Frogg-Next";
export const RUST_CLIENT_FEED = "frogg-next-latest.json";
/** electron-updater feeds of the retired Electron build, by the bundle kind each points at. */
export const ELECTRON_MIGRATION_FEEDS = Object.freeze({
  "frogg-next-latest.yml": "windows-x64.exe",
  "frogg-next-latest-linux.yml": "linux-x64.AppImage",
  "frogg-next-latest-mac.yml": "mac-arm64.dmg",
});

export const rustClientChecksumsName = (version) => `${RUST_CLIENT_PREFIX}-${version}-SHA256SUMS`;

/**
 * Bundle kinds by file suffix: the release name's `<platform>-<arch>.<ext>` and, for the bundles
 * the updater installs, the Tauri platform keys of the feed (`<os>-<arch>` and the installer form).
 */
const KINDS = [
  { suffix: ".deb", name: "linux-x86_64.deb", feed: ["linux-x86_64-deb"] },
  {
    suffix: ".AppImage",
    name: "linux-x64.AppImage",
    feed: ["linux-x86_64", "linux-x86_64-appimage"],
  },
  { suffix: ".exe", name: "windows-x64.exe", feed: ["windows-x86_64", "windows-x86_64-nsis"] },
  { suffix: ".dmg", name: "mac-arm64.dmg" },
  {
    suffix: ".app.tar.gz",
    name: "macos-arm64.app.tar.gz",
    feed: ["darwin-aarch64", "darwin-aarch64-app"],
  },
  { suffix: ".apk", name: "android-universal.apk" },
];

const kindOf = (file) => KINDS.find(({ suffix }) => file.endsWith(suffix));

/**
 * Maps bundle paths to release asset names. Signatures (`<bundle>.sig`) follow their bundle; a
 * second bundle of the same kind is an error, since both would claim one release name.
 * @param {string[]} files
 * @param {string} version
 * @returns {{ source: string, name: string }[]}
 */
export function planRustClientAssets(files, version) {
  const plan = [];
  const taken = new Map();
  for (const source of files) {
    const base = path.basename(source);
    const signature = base.endsWith(".sig");
    const kind = kindOf(signature ? base.slice(0, -4) : base);
    if (!kind) continue;
    const name = `${RUST_CLIENT_PREFIX}-${version}-${kind.name}${signature ? ".sig" : ""}`;
    if (taken.has(name))
      throw new Error(`Two bundles for ${name}: ${taken.get(name)} and ${source}`);
    taken.set(name, source);
    plan.push({ source, name });
  }
  return plan.sort((a, b) => a.name.localeCompare(b.name));
}

/**
 * Tauri v2's static updater JSON for the signed bundles among `names`, or null when none is signed.
 * @param {{ version: string, names: string[], signatures: Record<string, string>,
 *   repo: string, tag: string, pubDate: string }} options
 */
export function buildRustClientFeed({ version, names, signatures, repo, tag, pubDate }) {
  const platforms = {};
  for (const kind of KINDS.filter(({ feed }) => feed)) {
    const name = `${RUST_CLIENT_PREFIX}-${version}-${kind.name}`;
    const signature = signatures[`${name}.sig`];
    if (!names.includes(name) || !signature) continue;
    const url = `https://github.com/${repo}/releases/download/${tag}/${name}`;
    for (const key of kind.feed) platforms[key] = { signature: signature.trim(), url };
  }
  if (!Object.keys(platforms).length) return null;
  return {
    version,
    notes: `Frogg Next ${version}: https://github.com/${repo}/releases/tag/${tag}`,
    pub_date: pubDate,
    platforms,
  };
}

/**
 * An electron-updater feed (latest.yml) for one installer: the Electron build checks `version`,
 * downloads `path` from the release and verifies its base64 sha512 and size.
 * @param {{ version: string, name: string, bytes: Buffer, releaseDate: string }} options
 */
export function buildElectronMigrationFeed({ version, name, bytes, releaseDate }) {
  const sha512 = createHash("sha512").update(bytes).digest("base64");
  return [
    `version: ${version}`,
    "files:",
    `  - url: ${name}`,
    `    sha512: ${sha512}`,
    `    size: ${bytes.length}`,
    `path: ${name}`,
    `sha512: ${sha512}`,
    `releaseDate: '${releaseDate}'`,
    "",
  ].join("\n");
}

function walk(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const full = path.join(directory, entry.name);
    return entry.isDirectory() ? walk(full) : [full];
  });
}

function main() {
  const { values } = parseArgs({
    options: {
      in: { type: "string" },
      out: { type: "string" },
      version: { type: "string" },
      repo: { type: "string", default: "frogg-app/frogg" },
      tag: { type: "string" },
      "pub-date": { type: "string" },
    },
  });
  if (!values.in || !values.out || !values.version)
    throw new Error("Usage: --in <bundles> --out <dir> --version <version>");
  const { version } = values;
  const tag = values.tag ?? `v${version}`;
  const plan = planRustClientAssets(walk(values.in), version);
  if (!plan.some(({ name }) => !name.endsWith(".sig")))
    throw new Error(`No Frogg Next bundles under ${values.in}`);
  mkdirSync(values.out, { recursive: true });
  const signatures = {};
  for (const { source, name } of plan) {
    copyFileSync(source, path.join(values.out, name));
    if (name.endsWith(".sig")) signatures[name] = readFileSync(source, "utf8");
  }
  const names = plan.map(({ name }) => name);
  const sums = names
    .map((name) => {
      const digest = createHash("sha256").update(readFileSync(path.join(values.out, name)));
      return `${digest.digest("hex")}  ${name}\n`;
    })
    .join("");
  writeFileSync(path.join(values.out, rustClientChecksumsName(version)), sums);
  const feed = buildRustClientFeed({
    version,
    names,
    signatures,
    repo: values.repo,
    tag,
    pubDate: values["pub-date"] ?? new Date().toISOString(),
  });
  if (feed) {
    writeFileSync(path.join(values.out, RUST_CLIENT_FEED), `${JSON.stringify(feed, null, 2)}\n`);
    console.log(`${RUST_CLIENT_FEED}: ${Object.keys(feed.platforms).join(", ")}`);
  } else {
    console.log(`No updater signatures: no ${RUST_CLIENT_FEED}.`);
  }
  const releaseDate = values["pub-date"] ?? new Date().toISOString();
  for (const [feedName, kind] of Object.entries(ELECTRON_MIGRATION_FEEDS)) {
    const name = `${RUST_CLIENT_PREFIX}-${version}-${kind}`;
    if (!names.includes(name)) continue;
    const bytes = readFileSync(path.join(values.out, name));
    writeFileSync(
      path.join(values.out, feedName),
      buildElectronMigrationFeed({ version, name, bytes, releaseDate }),
    );
    console.log(`${feedName}: ${name}`);
  }
  for (const name of names) console.log(name);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) main();

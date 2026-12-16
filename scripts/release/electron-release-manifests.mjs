import { channelOfVersion } from "./release-channel.mjs";
import { createHash } from "node:crypto";
import { createReadStream } from "node:fs";
import { mkdir, readdir, stat, writeFile } from "node:fs/promises";
import path from "node:path";
import { parseArgs } from "node:util";
import { pathToFileURL } from "node:url";
import { valid, lte } from "semver";

function resolvePlatformVersions(version, platformVersions) {
  for (const [platform, retainedVersion] of Object.entries(platformVersions)) {
    if (
      !["-win", "-linux", "-mac"].includes(platform) ||
      !valid(retainedVersion) ||
      !lte(retainedVersion, version)
    )
      throw new Error("Invalid retained platform version");
  }
  const windowsVersion = platformVersions["-win"] ?? version;
  const linuxVersion = platformVersions["-linux"] ?? version;
  const macVersion = platformVersions["-mac"] ?? version;
  return { windowsVersion, linuxVersion, macVersion };
}

const PLATFORM_KEYS = { win: "", linux: "-linux", mac: "-mac" };

/** `win,linux` -> the manifest groups to build. Every platform unless a build ships fewer. */
function selectedPlatforms(platforms) {
  const names = platforms
    ? String(platforms)
        .split(",")
        .map((name) => name.trim())
    : [];
  const selected = names.length ? names : Object.keys(PLATFORM_KEYS);
  for (const name of selected) {
    if (!(name in PLATFORM_KEYS)) throw new Error(`Unknown desktop platform: ${name}`);
  }
  return new Set(selected.map((name) => PLATFORM_KEYS[name]));
}

export async function buildElectronReleaseManifests({
  version,
  assets,
  out,
  platformVersions = {},
  platforms: platformList,
  signMacUpdate = null,
}) {
  if (!/^\d+\.\d+\.\d+(?:-[\w.-]+)?$/.test(version)) throw new Error("Invalid release version");
  const { windowsVersion, linuxVersion, macVersion } = resolvePlatformVersions(
    version,
    platformVersions,
  );
  const names = (await readdir(assets)).sort();
  const wanted = selectedPlatforms(platformList);
  const allGroups = {
    "": names.filter((name) => name.endsWith(`-${windowsVersion}-win-x64.exe`)),
    "-linux": names.filter((name) => name.endsWith(`-${linuxVersion}-linux-x86_64.AppImage`)),
    "-mac": names.filter((name) =>
      new RegExp(`-${macVersion.replaceAll(".", "\\.")}-mac-(x64|arm64)\\.zip$`).test(name),
    ),
  };
  const groups = Object.fromEntries(
    Object.entries(allGroups).filter(([platform]) => wanted.has(platform)),
  );
  for (const [platform, files] of Object.entries(groups)) {
    const expected = platform === "-mac" ? 2 : 1;
    if (files.length !== expected)
      throw new Error(
        `Expected ${expected} Electron update assets for ${platform || "Windows"}, found ${files.length}`,
      );
  }
  if (
    groups["-mac"] &&
    (!groups["-mac"].some((name) => name.endsWith("-mac-x64.zip")) ||
      !groups["-mac"].some((name) => name.endsWith("-mac-arm64.zip")))
  ) {
    throw new Error("Electron Mac updates require one x64 and one arm64 payload");
  }
  await mkdir(out, { recursive: true });
  const channel = channelOfVersion(version) === "beta" ? "electron-beta" : "electron-latest";
  const releaseDate = new Date().toISOString();
  const platforms = {};
  for (const [platform, groupNames] of Object.entries(groups)) {
    const files = [];
    for (const url of groupNames) {
      const file = path.join(assets, url);
      const hash = createHash("sha512");
      const sha256 = createHash("sha256");
      for await (const chunk of createReadStream(file)) {
        hash.update(chunk);
        sha256.update(chunk);
      }
      const sha512 = hash.digest("base64");
      files.push({
        url,
        sha256: sha256.digest("hex"),
        sha512,
        size: (await stat(file)).size,
        ...(platform === "-mac" && signMacUpdate
          ? { signature: signMacUpdate({ version: macVersion, file: url, sha512 }) }
          : {}),
      });
    }
    const manifestName = `${channel}${platform}.yml`;
    const platformVersion = platformVersions[platform || "-win"] ?? version;
    platforms[platform || "-win"] = {
      manifest: manifestName,
      files,
      ...(platformVersion !== version ? { version: platformVersion } : {}),
    };
    // JSON is valid YAML; the generic Electron provider reads these channel files.
    const manifest = {
      version: platformVersion,
      files,
      path: files[0].url,
      sha512: files[0].sha512,
      releaseDate,
    };
    await writeFile(
      path.join(out, `${channel}${platform}.yml`),
      `${JSON.stringify(manifest, null, 2)}\n`,
    );
  }
  const sums = [];
  for (const name of names) {
    const file = path.join(assets, name);
    if (!(await stat(file)).isFile()) continue;
    const hash = createHash("sha256");
    for await (const chunk of createReadStream(file)) hash.update(chunk);
    sums.push(`${hash.digest("hex")}  ${name}`);
  }
  await writeFile(path.join(out, "SHA256SUMS-desktop"), `${sums.join("\n")}\n`);
  return { mode: "automatic", minimumClientVersion: "0.6.0", channel, platforms };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { values } = parseArgs({
    options: {
      version: { type: "string" },
      assets: { type: "string" },
      out: { type: "string" },
      platforms: { type: "string" },
    },
  });
  if (!values.version || !values.assets || !values.out)
    throw new Error("Required: --version --assets --out");
  await buildElectronReleaseManifests(values);
}

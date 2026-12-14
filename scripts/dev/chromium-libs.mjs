// Playwright's Chromium needs libnspr4, libnss3 and libasound2, which a sudo-less sandbox VM may
// lack. chromiumLaunchEnv() finds what is missing with ldd, unpacks the Ubuntu packages into
// ~/.cache/frogg-chromium-libs with apt-get download + dpkg -x (no root), and returns an env
// with LD_LIBRARY_PATH pointing there. It returns undefined when nothing is missing or off Linux.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";

const PACKAGE_BY_LIB = [
  [/^libnspr4\.so/, "libnspr4"],
  [/^libplc4\.so/, "libnspr4"],
  [/^libplds4\.so/, "libnspr4"],
  [/^libnss3\.so/, "libnss3"],
  [/^libnssutil3\.so/, "libnss3"],
  [/^libsmime3\.so/, "libnss3"],
  [/^libasound\.so\.2/, "libasound2t64"],
];

export function parseMissingLibs(lddOutput) {
  const missing = new Set();
  for (const line of lddOutput.split("\n")) {
    const match = line.match(/^\s*(\S+)\s+=>\s+not found/);
    if (match) missing.add(match[1]);
  }
  return [...missing];
}

export function packagesForLibs(libs) {
  const packages = new Set();
  const unknown = [];
  for (const lib of libs) {
    const entry = PACKAGE_BY_LIB.find(([pattern]) => pattern.test(lib));
    if (entry) packages.add(entry[1]);
    else unknown.push(lib);
  }
  return { packages: [...packages], unknown };
}

export function cacheDir(env = process.env) {
  const base = env.XDG_CACHE_HOME || path.join(os.homedir(), ".cache");
  return path.join(base, "frogg-chromium-libs");
}

export function libDir(cache) {
  return path.join(cache, "usr", "lib", "x86_64-linux-gnu");
}

export function withLibraryPath(env, dir) {
  const current = env.LD_LIBRARY_PATH;
  return { ...env, LD_LIBRARY_PATH: current ? `${dir}:${current}` : dir };
}

function lddMissing(executable, env) {
  const output = execFileSync("ldd", [executable], { encoding: "utf8", env });
  return parseMissingLibs(output);
}

function unpackPackages(packages, cache) {
  const debs = path.join(cache, "debs");
  mkdirSync(debs, { recursive: true });
  execFileSync("apt-get", ["download", ...packages], { cwd: debs, stdio: "inherit" });
  for (const deb of readdirSync(debs).filter((name) => name.endsWith(".deb"))) {
    execFileSync("dpkg", ["-x", path.join(debs, deb), cache]);
  }
  rmSync(debs, { recursive: true, force: true });
}

export function chromiumLaunchEnv(executable, env = process.env) {
  if (process.platform !== "linux" || !existsSync(executable)) return undefined;
  const missing = lddMissing(executable, env);
  if (missing.length === 0) return undefined;
  const cache = cacheDir(env);
  const patched = withLibraryPath(env, libDir(cache));
  const stillMissing = lddMissing(executable, patched);
  if (stillMissing.length === 0) return patched;
  const { packages, unknown } = packagesForLibs(stillMissing);
  if (unknown.length > 0 || packages.length === 0) {
    throw new Error(`Chromium is missing system libraries with no known fallback: ${unknown}`);
  }
  console.error(`Chromium lacks ${stillMissing.join(", ")}; unpacking ${packages} into ${cache}`);
  unpackPackages(packages, cache);
  const remaining = lddMissing(executable, patched);
  if (remaining.length > 0) {
    throw new Error(`Chromium still lacks ${remaining.join(", ")} after unpacking into ${cache}`);
  }
  return patched;
}

// Writes Frogg Worker's feed, frogg-worker.json, for the packages in a folder. worker-release.yml
// signs and publishes it; workers, the desktop app and the Frogg Workers plugin read it.
// Usage: node worker-feed.mjs <version> <folder with Frogg-Worker-<version>-<os>-<arch>.zip{,.sig}> <owner/repo>
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export function feed(version, dir, repo) {
  if (!/^\d+\.\d+\.\d+$/.test(version)) throw new Error(`not a worker version: ${version}`);
  const packages = {};
  for (const file of readdirSync(dir).sort()) {
    if (file.endsWith(".sig")) continue;
    const platform = file.match(/^Frogg-Worker-(.+)-([a-z]+-[a-z0-9]+)\.zip$/);
    if (platform?.[1] !== version) throw new Error(`${file} isn't a package of ${version}`);
    const at = path.join(dir, file);
    packages[platform[2]] = {
      file,
      url: `https://github.com/${repo}/releases/download/worker-v${version}/${file}`,
      sha256: createHash("sha256").update(readFileSync(at)).digest("hex"),
      bytes: statSync(at).size,
      // Throws when a package has none: nothing installs an unsigned worker.
      signature: readFileSync(`${at}.sig`, "utf8").trim(),
    };
  }
  if (Object.keys(packages).length === 0) throw new Error(`no packages in ${dir}`);
  return { version, packages };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [version, dir, repo] = process.argv.slice(2);
  process.stdout.write(`${JSON.stringify(feed(version, dir, repo), null, 2)}\n`);
}

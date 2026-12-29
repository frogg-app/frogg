// Makes tool packs for sandboxes by hand, from the catalogue that Frogg Workers' Build tools page
// uses: plugins/workers/src/catalogue.ts. Rust comes from make-toolchain.mjs.
// Usage: node make-tools.mjs <name>... [--os windows|linux] [--accept-android-licence]
//   [--accept-dotnet-licence] [--hub path/to/frogg-workers-hub] [--downloads <folder to keep them in>]
//
// `linux` is for tests: only github-runner and node have it.
import { existsSync, mkdirSync } from "node:fs";
import path from "node:path";
import { CATALOGUE } from "../../../plugins/workers/src/catalogue.ts";
import { makePack } from "../../../plugins/workers/src/toolbox.ts";

const here = import.meta.dirname;
const options = { os: "windows", hub: "", downloads: "" };
const names = [];
const accepted = new Set();
for (let i = 2; i < process.argv.length; i++) {
  const a = process.argv[i];
  const licence = /^--accept-(\w+)-licence$/.exec(a);
  if (licence) accepted.add(licence[1]);
  else if (a.startsWith("--") && a.slice(2) in options) options[a.slice(2)] = process.argv[++i];
  else names.push(a);
}
const tools = CATALOGUE[options.os] ?? {};
const unknown = names.filter((n) => !Object.hasOwn(tools, n));
if (names.length === 0 || unknown.length > 0)
  throw new Error(`choose from: ${Object.keys(tools).join(", ")} (${options.os})`);
for (const n of names) {
  const { terms } = tools[n];
  if (terms && !accepted.has(n))
    throw new Error(`${n}: read ${terms.url}, then add --accept-${n}-licence if you accept it`);
}
const hub =
  options.hub ||
  ["target/release", "target/dev/release", "../../plugins/workers/bin/linux-x64"]
    .map((d) => path.join(here, "..", d, "frogg-workers-hub"))
    .find(existsSync);
if (!hub) throw new Error("build frogg-workers-hub first, or give --hub");
const dir = process.env.FROGG_WORKERS_DIR ?? path.join(process.env.HOME, ".frogg-workers");
const downloads = options.downloads ? path.resolve(options.downloads) : undefined;
if (downloads) mkdirSync(downloads, { recursive: true });
for (const name of names) {
  await makePack({
    name,
    tool: tools[name],
    os: options.os,
    dir,
    hub: path.resolve(hub),
    downloads,
  });
  console.log(`${name}: ${tools[name].version}`);
}

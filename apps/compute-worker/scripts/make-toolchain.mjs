// Makes a toolchain pack for build jobs: Rust for the worker's system, from static.rust-lang.org,
// checked against the hashes in Rust's own release manifest. Nothing downloaded is run here.
// Usage: node make-toolchain.mjs [--rust 1.97.1] [--os windows|linux] [--name <name>]
//   [--target wasm32-unknown-unknown]... [--hub path/to/frogg-workers-hub]
//
// Windows gets the `windows-gnu` toolchain: with rust-mingw it brings its own linker, so proc macros
// and build scripts link without Visual Studio. Its `dlltool`, which crates such as windows-sys need,
// lacks an assembler. LLVM's needs none: it is `llvm-ar` under another name, from Rust's llvm-tools.
// GNU's `ld` mixes up the import tables of the libraries that one makes, and programs then crash
// before `main`. So `ld` is LLVM's linker here, `rust-lld` under another name.
// Crates that compile C need more than this has.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";

const here = import.meta.dirname;
const options = { rust: "", os: "windows", name: "", hub: "", target: [] };
for (let i = 2; i < process.argv.length; i += 2) {
  const key = process.argv[i].slice(2);
  const value = process.argv[i + 1];
  if (!(key in options) || !value) throw new Error(`unknown option ${process.argv[i]}`);
  if (key === "target") options.target.push(value);
  else options[key] = value;
}
const host = {
  windows: "x86_64-pc-windows-gnu",
  linux: "x86_64-unknown-linux-gnu",
}[options.os];
if (!host) throw new Error("--os is windows or linux");
const version = options.rust || execFileSync("rustc", ["-V"], { encoding: "utf8" }).split(" ")[1];
const extra = options.target.length > 0 ? options.target : ["wasm32-unknown-unknown"];
const name = options.name || `rust-${options.os}`;
const hub =
  options.hub ||
  ["target/release", "target/dev/debug", "../../plugins/workers/bin/linux-x64"]
    .map((d) => path.join(here, "..", d, "frogg-workers-hub"))
    .find(existsSync);
if (!hub) throw new Error("build frogg-workers-hub first, or give --hub");

async function get(url) {
  const r = await fetch(url);
  if (!r.ok) throw new Error(`${url}: ${r.status}`);
  return Buffer.from(await r.arrayBuffer());
}

const manifest = String(
  await get(`https://static.rust-lang.org/dist/channel-rust-${version}.toml`),
);
function part(pkg, target) {
  const from = manifest.indexOf(`[pkg.${pkg}.target.${target}]\n`);
  if (from < 0) throw new Error(`Rust ${version} has no ${pkg} for ${target}`);
  const text = manifest.slice(from).split("\n\n")[0];
  const field = (k) => text.match(new RegExp(`^${k} = "(.+)"$`, "m"))?.[1];
  return { url: field("xz_url"), hash: field("xz_hash") };
}

const parts = [
  part("rustc", host),
  part("cargo", host),
  part("clippy-preview", host),
  part("rust-std", host),
  ...(options.os === "windows" ? [part("rust-mingw", host), part("llvm-tools-preview", host)] : []),
  ...extra.map((t) => part("rust-std", t)),
];
const work = mkdtempSync(path.join(os.tmpdir(), "frogg-toolchain-"));
try {
  const root = path.join(work, "root");
  mkdirSync(root);
  for (const { url, hash } of parts) {
    const data = await get(url);
    if (createHash("sha256").update(data).digest("hex") !== hash)
      throw new Error(`${url} is damaged`);
    console.log(`${path.basename(url)}: ${(data.length / 1e6).toFixed(0)} MB`);
    const file = path.join(work, "part.tar.xz");
    const out = path.join(work, "part");
    writeFileSync(file, data);
    mkdirSync(out);
    execFileSync("tar", ["-xJf", file, "-C", out, "--strip-components=1"]);
    // Each component is a folder laid out like the finished toolchain.
    for (const c of readdirSync(out, { withFileTypes: true })) {
      if (c.isDirectory()) cpSync(path.join(out, c.name), root, { recursive: true });
    }
    rmSync(out, { recursive: true });
  }
  if (options.os === "windows") {
    const bin = path.join(root, "lib", "rustlib", host, "bin");
    renameSync(path.join(bin, "llvm-ar.exe"), path.join(bin, "self-contained", "dlltool.exe"));
    cpSync(path.join(bin, "rust-lld.exe"), path.join(bin, "self-contained", "ld.exe"));
    for (const f of readdirSync(bin))
      if (/^(llvm-.*|llc|opt)\.exe$/.test(f)) rmSync(path.join(bin, f));
  }
  for (const f of readdirSync(root))
    if (!["bin", "lib", "libexec"].includes(f)) rmSync(path.join(root, f), { recursive: true });
  execFileSync(hub, ["toolchain", "add", name, root, options.os, [host, ...extra].join(",")], {
    stdio: "inherit",
  });
} finally {
  rmSync(work, { recursive: true, force: true });
}

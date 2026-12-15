// rustfmt every Rust crate in the repo (apps/*/Cargo.toml). `--check` reports instead of
// writing. Pass file paths after the flags to limit it to the crates that own them.
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const args = process.argv.slice(2);
const check = args.includes("--check");
const files = args.filter((arg) => !arg.startsWith("--"));

let crates = readdirSync(path.join(root, "apps"))
  .map((name) => path.join("apps", name))
  .filter((dir) => existsSync(path.join(root, dir, "Cargo.toml")));
if (files.length > 0) {
  crates = crates.filter((dir) => files.some((file) => file.startsWith(`${dir}/`)));
}
if (crates.length === 0) process.exit(0);

if (spawnSync("cargo", ["fmt", "--version"], { stdio: "ignore" }).status !== 0) {
  console.error("rust-fmt: cargo fmt is unavailable; run `rustup component add rustfmt`");
  process.exit(1);
}

let failed = false;
for (const crate of crates) {
  const result = spawnSync("cargo", ["fmt", "--all", ...(check ? ["--", "--check"] : [])], {
    cwd: path.join(root, crate),
    stdio: "inherit",
  });
  if (result.status !== 0) {
    console.error(`rust-fmt: ${crate} ${check ? "is not formatted" : "failed"}`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);

// Run a pinned formatter/linter (oxfmt, oxlint) at exactly the version in the root
// package.json. Uses the installed binary when it matches; otherwise fetches that exact
// version with npx, so a worktree whose `npm ci` failed or never ran still checks with the
// same rules CI does. A bare `npx oxfmt` would pull the latest release instead, which
// formats differently (and the newest oxfmt builds crash on CPUs without AVX2).
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const [tool, ...args] = process.argv.slice(2);
if (!tool) {
  console.error("usage: node scripts/ci/run-tool.mjs <oxfmt|oxlint> [args...]");
  process.exit(2);
}

const manifest = JSON.parse(readFileSync(path.join(root, "package.json"), "utf8"));
const pinned = manifest.devDependencies?.[tool] ?? manifest.dependencies?.[tool];
if (!pinned || !/^\d+\.\d+\.\d+$/u.test(pinned)) {
  console.error(`run-tool: ${tool} must be pinned to an exact version in package.json`);
  process.exit(2);
}

function installedVersion() {
  try {
    const pkg = path.join(root, "node_modules", tool, "package.json");
    return JSON.parse(readFileSync(pkg, "utf8")).version;
  } catch {
    return null;
  }
}

const bin = path.join(root, "node_modules", ".bin", tool);
const installed = installedVersion();
const result =
  installed === pinned && existsSync(bin)
    ? spawnSync(bin, args, { stdio: "inherit", cwd: process.cwd() })
    : (console.error(
        `run-tool: ${tool}@${pinned} not installed (found ${installed ?? "none"}); using npx`,
      ),
      spawnSync("npx", ["--yes", `${tool}@${pinned}`, ...args], {
        stdio: "inherit",
        cwd: process.cwd(),
      }));

if (result.error) {
  console.error(`run-tool: ${result.error.message}`);
  process.exit(1);
}
process.exit(result.status ?? 1);

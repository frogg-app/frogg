import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, test } from "vitest";
import { versionRoot } from "./layout.js";
import { resolveSupervisorEntry } from "./run.js";

const dirs: string[] = [];
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function install(versions: string[]): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-supervisor-entry-"));
  dirs.push(dir);
  for (const version of versions) {
    const root = versionRoot(dir, version);
    mkdirSync(path.join(root, "lib"), { recursive: true });
    mkdirSync(path.join(root, "node"), { recursive: true });
    writeFileSync(path.join(root, "lib", "cli.js"), "");
    writeFileSync(path.join(root, "node", "node"), "");
  }
  return dir;
}

describe("the CLI that drives --apply (#241)", () => {
  test("the target version's CLI and bundled node run the apply step", () => {
    const dir = install(["1.0.0", "1.1.0"]);
    const from = versionRoot(dir, "1.0.0");
    const entry = resolveSupervisorEntry(
      {
        execPath: path.join(from, "node", "node"),
        cliEntry: path.join(from, "lib", "cli.js"),
      },
      dir,
      "1.0.0",
      "1.1.0",
    );
    const to = versionRoot(dir, "1.1.0");
    expect(entry).toEqual({
      execPath: path.join(to, "node", "node"),
      cliEntry: path.join(to, "lib", "cli.js"),
    });
  });

  test("follows the current symlink to the running version", () => {
    const dir = install(["1.0.0", "1.1.0"]);
    symlinkSync(versionRoot(dir, "1.0.0"), path.join(dir, "current-link"));
    const entry = resolveSupervisorEntry(
      {
        execPath: "/usr/bin/node",
        cliEntry: path.join(dir, "current-link", "lib", "cli.js"),
      },
      dir,
      "1.0.0",
      "1.1.0",
    );
    expect(entry.cliEntry).toBe(path.join(versionRoot(dir, "1.1.0"), "lib", "cli.js"));
    // A system node stays.
    expect(entry.execPath).toBe("/usr/bin/node");
  });

  test("falls back to the running CLI when the target lacks it or runs from elsewhere", () => {
    const dir = install(["1.0.0", "1.1.0"]);
    const from = versionRoot(dir, "1.0.0");
    const runtime = {
      execPath: path.join(from, "node", "node"),
      cliEntry: path.join(from, "lib", "cli.js"),
    };
    expect(resolveSupervisorEntry(runtime, dir, "1.0.0", "1.1.0", () => false)).toEqual(runtime);
    const dev = {
      execPath: "/usr/bin/node",
      cliEntry: "/src/apps/cli/dist/index.js",
    };
    expect(resolveSupervisorEntry(dev, dir, "1.0.0", "1.1.0")).toEqual(dev);
  });
});

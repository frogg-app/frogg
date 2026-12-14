import { chmodSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { brand } from "@frogg/branding";
import { afterEach, describe, expect, test } from "vitest";

import { findExecutable } from "./executable-resolution.js";
import {
  findManagedProviderExecutable,
  installManagedProviderPath,
  managedProviderBinDir,
  managedProviderPathOverlay,
  pathEnvKey,
  resolveBundledNpmCli,
  resolveManagedProviderPrefix,
  withManagedProviderPath,
} from "./managed-providers.js";
import { isPlatform } from "../test-utils/platform.js";

const HOME_VAR = `${brand.envPrefix.replace(/_+$/, "")}_HOME`;
const originalHome = process.env[HOME_VAR];
const originalPath = process.env.PATH;
const tempDirs: string[] = [];

function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "frogg-managed-providers-test-"));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  if (originalHome === undefined) delete process.env[HOME_VAR];
  else process.env[HOME_VAR] = originalHome;
  process.env.PATH = originalPath;
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("managed provider prefix", () => {
  test("lives under the daemon home", () => {
    expect(resolveManagedProviderPrefix({ [HOME_VAR]: "/srv/daemon-home" })).toBe(
      path.resolve("/srv/daemon-home", "providers"),
    );
  });

  test("npm shims go in bin/, except on Windows", () => {
    expect(managedProviderBinDir("/p", "linux")).toBe(path.join("/p", "bin"));
    expect(managedProviderBinDir("/p", "darwin")).toBe(path.join("/p", "bin"));
    expect(managedProviderBinDir("C:\\p", "win32")).toBe("C:\\p");
  });

  test("finds an installed binary by absolute path and reports a missing one as null", () => {
    const env = { [HOME_VAR]: "/h" };
    const expected = path.join(path.resolve("/h"), "providers", "bin", "claude");
    expect(
      findManagedProviderExecutable("claude", {
        env,
        platform: "linux",
        exists: (p) => p === expected,
      }),
    ).toBe(expected);
    expect(
      findManagedProviderExecutable("claude", { env, platform: "linux", exists: () => false }),
    ).toBeNull();
  });

  test("prefers the .cmd shim on Windows", () => {
    const found = findManagedProviderExecutable("claude", {
      env: { [HOME_VAR]: "/h" },
      platform: "win32",
      exists: (p) => p.endsWith("claude.cmd"),
    });
    expect(found?.endsWith("claude.cmd")).toBe(true);
  });
});

describe("resolveBundledNpmCli", () => {
  test("finds npm next to a Unix Node runtime (bin/node + lib/node_modules/npm)", () => {
    const execPath = path.join("/opt/daemon/node", "bin", "node");
    const expected = path.resolve("/opt/daemon/node/lib/node_modules/npm/bin/npm-cli.js");
    expect(resolveBundledNpmCli(execPath, (p) => path.resolve(p) === expected)).toBe(expected);
  });

  test("finds npm next to a Windows Node runtime (node.exe + node_modules/npm)", () => {
    const execPath = path.join("/opt/daemon/node", "node.exe");
    const expected = path.resolve("/opt/daemon/node/node_modules/npm/bin/npm-cli.js");
    expect(resolveBundledNpmCli(execPath, (p) => path.resolve(p) === expected)).toBe(expected);
  });

  test("returns null when the runtime has no npm", () => {
    expect(resolveBundledNpmCli("/x/bin/node", () => false)).toBeNull();
  });
});

describe("withManagedProviderPath", () => {
  const env = { [HOME_VAR]: "/h" };
  const binDir = path.join(path.resolve("/h"), "providers", "bin");

  test("puts the managed bin dir first and the daemon's Node dir last", () => {
    const result = withManagedProviderPath("/usr/bin:/bin", {
      env,
      platform: "linux",
      execPath: "/opt/node/bin/node",
      delimiter: ":",
    });
    expect(result).toBe(`${binDir}:/usr/bin:/bin:/opt/node/bin`);
  });

  test("is idempotent and handles an empty PATH", () => {
    const options = {
      env,
      platform: "linux" as const,
      execPath: "/opt/node/bin/node",
      delimiter: ":",
    };
    const once = withManagedProviderPath(undefined, options);
    expect(once).toBe(`${binDir}:/opt/node/bin`);
    expect(withManagedProviderPath(once, options)).toBe(once);
  });
});

describe.skipIf(isPlatform("win32"))("findExecutable with a managed install", () => {
  test("resolves a provider installed in the managed prefix even when PATH lacks it", async () => {
    const home = makeTempDir();
    process.env[HOME_VAR] = home;
    const binDir = path.join(home, "providers", "bin");
    mkdirSync(binDir, { recursive: true });
    const binary = path.join(binDir, "frogg-managed-fixture-cli");
    writeFileSync(binary, "#!/bin/sh\necho 1.2.3\n");
    chmodSync(binary, 0o755);
    process.env.PATH = "/usr/bin:/bin";

    await expect(findExecutable("frogg-managed-fixture-cli")).resolves.toBe(binary);
  });

  test("prefers the managed copy over one on PATH", async () => {
    const home = makeTempDir();
    process.env[HOME_VAR] = home;
    const binDir = path.join(home, "providers", "bin");
    const pathDir = makeTempDir();
    mkdirSync(binDir, { recursive: true });
    for (const dir of [binDir, pathDir]) {
      const file = path.join(dir, "frogg-managed-fixture-cli");
      writeFileSync(file, "#!/bin/sh\necho ok\n");
      chmodSync(file, 0o755);
    }
    process.env.PATH = [pathDir, "/usr/bin", "/bin"].join(path.delimiter);

    await expect(findExecutable("frogg-managed-fixture-cli")).resolves.toBe(
      path.join(binDir, "frogg-managed-fixture-cli"),
    );
  });
});

describe("PATH key handling", () => {
  test("uses the existing Windows key instead of adding a second PATH", () => {
    const env: NodeJS.ProcessEnv = { [HOME_VAR]: "C:\\h", Path: "C:\\Windows" };
    expect(pathEnvKey(env, "win32")).toBe("Path");
    const overlay = managedProviderPathOverlay(env, "win32");
    expect(Object.keys(overlay)).toEqual(["Path"]);
    expect(overlay.Path).toContain("C:\\Windows");
    expect(overlay.Path).toContain("providers");
  });

  test("defaults to Path on Windows when no key exists, and PATH elsewhere", () => {
    expect(pathEnvKey({}, "win32")).toBe("Path");
    expect(pathEnvKey({ Path: "x" }, "linux")).toBe("PATH");
  });

  test("installManagedProviderPath edits the Windows Path in place and adds no PATH", () => {
    const env: NodeJS.ProcessEnv = { Path: "C:\\Windows" };
    installManagedProviderPath(env, { home: "C:\\h", platform: "win32" });
    expect(Object.keys(env)).toEqual(["Path"]);
    expect(env.Path).toContain("providers");
  });

  test("installManagedProviderPath uses the daemon home it is given", () => {
    const env: NodeJS.ProcessEnv = { PATH: "/usr/bin" };
    installManagedProviderPath(env, { home: "/srv/home", platform: "linux" });
    expect(env.PATH?.split(path.delimiter)[0]).toBe(path.join("/srv/home", "providers", "bin"));
  });
});

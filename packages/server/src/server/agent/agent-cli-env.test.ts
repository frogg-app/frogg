import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";

import { brand } from "@frogg/branding";

import { resolveAgentCliEnv } from "./agent-cli-env.js";

const cliVar = `${brand.envPrefix}_CLI`;

describe("resolveAgentCliEnv", () => {
  it("puts the CLI directory first on PATH and exports the CLI path", () => {
    const dir = mkdtempSync(path.join(tmpdir(), "cli-env-"));
    const cli = path.join(dir, "tool");
    writeFileSync(cli, "");
    const env = resolveAgentCliEnv({}, { [cliVar]: cli, PATH: "/usr/bin" }, "linux");
    expect(env?.PATH).toBe(`${dir}:/usr/bin`);
    expect(env?.[cliVar]).toBe(cli);
    expect(env?.FROGG_CLI).toBe(cli);
  });

  it("uses the Windows delimiter and the existing Path key", () => {
    const dir = mkdtempSync(path.join(tmpdir(), "cli-env-"));
    const cli = path.join(dir, "tool.cmd");
    writeFileSync(cli, "");
    const env = resolveAgentCliEnv({}, { [cliVar]: cli, Path: "C:\\Windows" }, "win32");
    expect(env?.Path).toBe(`${dir};C:\\Windows`);
  });

  it("returns null when the daemon was not told where the CLI is", () => {
    expect(resolveAgentCliEnv({}, { PATH: "/usr/bin" })).toBeNull();
  });

  it("throws when the configured CLI does not exist", () => {
    expect(() => resolveAgentCliEnv({}, { [cliVar]: "/nonexistent/tool" })).toThrow(
      /does not exist/,
    );
  });
});

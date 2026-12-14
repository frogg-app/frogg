import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { brandEnvPrefixes, checkoutCli, withoutCallerAgentEnv } from "./live-env.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

/** A checkout whose brands/ holds Frogg and one custom brand, `ACME`. */
function fixtureRoot() {
  const dir = mkdtempSync(path.join(os.tmpdir(), "live-env-"));
  for (const [id, envPrefix] of [
    ["frogg", "FROGG"],
    ["acme", "ACME"],
  ]) {
    mkdirSync(path.join(dir, "brands", id), { recursive: true });
    writeFileSync(path.join(dir, "brands", id, "brand.json"), JSON.stringify({ id, envPrefix }));
  }
  return dir;
}

test("brand prefixes cover Frogg, every brand and their beta channels", () => {
  const prefixes = brandEnvPrefixes(fixtureRoot());
  for (const prefix of ["FROGG", "FROGG_BETA", "ACME", "ACME_BETA"]) {
    assert.ok(prefixes.includes(prefix), prefix);
  }
});

test("the caller's agent and daemon variables are cleared under every prefix", () => {
  const env = withoutCallerAgentEnv(
    {
      PATH: "/usr/bin",
      HOME: "/home/me",
      ANTHROPIC_API_KEY: "kept",
      FROGG_AGENT_ID: "a",
      ACME_BETA_AGENT_ID: "b",
      ACME_LISTEN: "127.0.0.1:9999",
      ACME_BETA_SESSION_ID: "s",
      FROGG_WORKSPACE_ID: "w",
      ACME_TERMINAL_ID: "t",
      ACME_BETA_CLI: "/opt/acme-beta/bin/acme",
      FROGG_HOOK_CLI: "/opt/frogg/bin/frogg",
      ACME_URL: "ws://127.0.0.1:9999",
    },
    brandEnvPrefixes(fixtureRoot()),
  );
  assert.deepEqual(env, { PATH: "/usr/bin", HOME: "/home/me", ANTHROPIC_API_KEY: "kept" });
});

test("the CLI handed to agents is this checkout's launcher", () => {
  const cli = checkoutCli(root);
  assert.ok(cli.startsWith(root));
  assert.ok(existsSync(cli));
});

test("dev:live builds its children's env from the cleared caller env and sets the CLI", async () => {
  const { readFile } = await import("node:fs/promises");
  const source = await readFile(path.join(root, "scripts/dev/preview.mts"), "utf8");
  assert.match(source, /withoutCallerAgentEnv\(process\.env, brandEnvPrefixes\(root\)\)/);
  assert.match(source, /env: \{ \.\.\.callerEnv, \.\.\.env \}/);
  assert.match(source, /FROGG_CLI: cliPath/);
});

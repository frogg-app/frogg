import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { createInitialMutableDaemonConfig } from "./bootstrap.js";
import { resolveConfigFromPersisted } from "./config.js";
import { DaemonConfigStore } from "./daemon-config-store.js";
import type { PersistedConfig } from "./persisted-config.js";

// The Rust daemon answers get/set_daemon_config itself when no worker runs
// (apps/daemon-rs/src/daemon_config_store.rs). Both sides check the same fixture,
// so the two resolvers and patch merges agree value by value. Regenerate the
// expected values from this implementation with FROGG_WRITE_DAEMON_CONFIG_FIXTURE=1.

const fixturePath = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../apps/daemon-rs/tests/fixtures/daemon-config/cases.json",
);

interface ResolveCase {
  name: string;
  persisted: PersistedConfig;
  expected?: unknown;
}
interface PatchCase extends ResolveCase {
  patch: Record<string, unknown>;
  expected?: { config: unknown; persisted: unknown };
}

const fixture = JSON.parse(readFileSync(fixturePath, "utf8")) as {
  resolve: ResolveCase[];
  patch: PatchCase[];
};
const write = process.env.FROGG_WRITE_DAEMON_CONFIG_FIXTURE === "1";

function resolveMutable(home: string, persisted: PersistedConfig): unknown {
  return createInitialMutableDaemonConfig(resolveConfigFromPersisted(home, persisted, { env: {} }));
}

function json(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value));
}

describe("daemon config parity fixture", () => {
  for (const testCase of fixture.resolve) {
    it(`resolves: ${testCase.name}`, () => {
      const home = mkdtempSync(path.join(tmpdir(), "daemon-config-parity-"));
      try {
        const got = json(resolveMutable(home, testCase.persisted));
        if (write) testCase.expected = got;
        else expect(got).toEqual(testCase.expected);
      } finally {
        rmSync(home, { recursive: true, force: true });
      }
    });
  }

  for (const testCase of fixture.patch) {
    it(`patches: ${testCase.name}`, () => {
      const home = mkdtempSync(path.join(tmpdir(), "daemon-config-parity-"));
      try {
        writeFileSync(path.join(home, "config.json"), JSON.stringify(testCase.persisted));
        const store = new DaemonConfigStore(
          home,
          resolveMutable(home, testCase.persisted) as never,
          undefined,
          { startupPersisted: testCase.persisted },
        );
        const config = json(store.patch(testCase.patch as never));
        const persisted = JSON.parse(readFileSync(path.join(home, "config.json"), "utf8"));
        if (write) testCase.expected = { config, persisted };
        else expect({ config, persisted }).toEqual(testCase.expected);
      } finally {
        rmSync(home, { recursive: true, force: true });
      }
    });
  }

  it.runIf(write)("writes the fixture", () => {
    writeFileSync(fixturePath, `${JSON.stringify(fixture, null, 2)}\n`);
  });
});

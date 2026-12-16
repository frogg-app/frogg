import { readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";

import { createTestLogger } from "../../test-utils/test-logger.js";
import { CompanionDeferredJobs } from "./deferred-jobs.js";
import { CompanionNotebookStore } from "./store.js";
import { createCompanionTools } from "./tools/index.js";

/**
 * Under FROGG_RS_NATIVE_AGENTS the Rust front runs the Companion and declares its tools from
 * `apps/daemon-rs/src/companion/tools.json` (names, descriptions, deferral and the JSON Schema
 * the backends see, in catalog order). This test builds the catalog the way bootstrap does and
 * checks the fixture matches. `FROGG_UPDATE_COMPANION_FIXTURE=1` rewrites it.
 */
const FIXTURE = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../../../../../apps/daemon-rs/src/companion/tools.json",
);

function buildCatalog() {
  const logger = createTestLogger();
  const deferredJobs = new CompanionDeferredJobs({ run: async () => "", logger });
  const tools = createCompanionTools({
    readTimeline: () => [],
    agentManager: {} as never,
    agentStorage: {} as never,
    workspaceRegistry: { list: async () => [], get: async () => null },
    deferredJobs,
    endConversation: () => {},
    notebook: new CompanionNotebookStore({ filePath: "/nonexistent/notebook.json" }),
    logger,
    createWorktreeWorkspace: async () => ({ workspaceId: "w", title: null }),
  });
  return tools.map((tool) => ({
    name: tool.name,
    description: tool.description,
    deferred: tool.deferred,
    inputSchema: tool.inputSchema,
  }));
}

describe("Companion tools fixture for the Rust front", () => {
  it("matches the catalog bootstrap builds", () => {
    const catalog = buildCatalog();
    if (process.env.FROGG_UPDATE_COMPANION_FIXTURE === "1") {
      writeFileSync(FIXTURE, `${JSON.stringify(catalog, null, 2)}\n`);
    }
    expect(JSON.parse(readFileSync(FIXTURE, "utf8"))).toEqual(catalog);
  });
});

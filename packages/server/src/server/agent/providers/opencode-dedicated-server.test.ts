import { describe, expect, test } from "vitest";

import { openCodeSessionEnvKeys, requiresDedicatedOpenCodeServer } from "./opencode-agent.js";

const shared = { PATH: "/cli:/usr/bin", FROGG_CLI: "/cli/tool", ACME_CLI: "/cli/tool" };

describe("openCodeSessionEnvKeys", () => {
  test("stock brand: the FROGG names only", () => {
    expect([...openCodeSessionEnvKeys("FROGG")].sort()).toEqual([
      "FROGG_AGENT_CWD",
      "FROGG_AGENT_ID",
      "FROGG_SESSION_ID",
    ]);
  });

  test("custom brand: its own prefix plus the FROGG names the daemon also sets", () => {
    expect([...openCodeSessionEnvKeys("ACME_")].sort()).toEqual([
      "ACME_AGENT_CWD",
      "ACME_AGENT_ID",
      "ACME_SESSION_ID",
      "FROGG_AGENT_CWD",
      "FROGG_AGENT_ID",
      "FROGG_SESSION_ID",
    ]);
  });
});

describe("requiresDedicatedOpenCodeServer", () => {
  const stockKeys = openCodeSessionEnvKeys("FROGG");
  const acmeKeys = openCodeSessionEnvKeys("ACME");

  test("a plain agent with the CLI env shares the server (stock)", () => {
    const env = {
      FROGG_AGENT_ID: "a",
      FROGG_AGENT_CWD: "/c",
      PATH: shared.PATH,
      FROGG_CLI: shared.FROGG_CLI,
    };
    expect(requiresDedicatedOpenCodeServer({}, { env }, shared, stockKeys)).toBe(false);
  });

  test("a plain agent with the CLI env shares the server (acme)", () => {
    const env = {
      FROGG_AGENT_ID: "a",
      FROGG_AGENT_CWD: "/c",
      ACME_AGENT_ID: "a",
      ACME_AGENT_CWD: "/c",
      PATH: shared.PATH,
      FROGG_CLI: shared.FROGG_CLI,
      ACME_CLI: shared.ACME_CLI,
    };
    expect(requiresDedicatedOpenCodeServer({}, { env }, shared, acmeKeys)).toBe(false);
  });

  test("the old brand-blind allow-list would have dedicated a acme agent", () => {
    const env = { FROGG_AGENT_ID: "a", ACME_AGENT_ID: "a" };
    expect(requiresDedicatedOpenCodeServer({}, { env }, {}, stockKeys)).toBe(true);
    expect(requiresDedicatedOpenCodeServer({}, { env }, {}, acmeKeys)).toBe(false);
  });

  test("an env value that differs from the shared server's needs a dedicated server", () => {
    const env = { FROGG_AGENT_ID: "a", PATH: "/other:/usr/bin" };
    expect(requiresDedicatedOpenCodeServer({}, { env }, shared, stockKeys)).toBe(true);
  });

  test("an unrelated per-launch key (e.g. a provider account's config dir) needs one", () => {
    const env = { FROGG_AGENT_ID: "a", OPENCODE_CONFIG_DIR: "/acct" };
    expect(requiresDedicatedOpenCodeServer({}, { env }, shared, stockKeys)).toBe(true);
  });

  test("an agent with its own MCP servers needs one", () => {
    const mcpServers = { x: { type: "stdio", command: "x" } } as never;
    expect(requiresDedicatedOpenCodeServer({ mcpServers }, { env: {} }, shared, stockKeys)).toBe(
      true,
    );
  });

  test("no launch context shares the server", () => {
    expect(requiresDedicatedOpenCodeServer({}, undefined, shared, stockKeys)).toBe(false);
  });
});

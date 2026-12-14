import { chmod, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";

import { createOpencodeClient } from "@opencode-ai/sdk/v2/client";
import { brand } from "@frogg/branding";
import { afterEach, expect, test, vi } from "vitest";

import { createTestLogger } from "../../../test-utils/test-logger.js";
import { resolveAgentCliEnv } from "../agent-cli-env.js";
import { OpenCodeAgentClient, resolveSharedOpenCodeServerEnv } from "./opencode-agent.js";
import { OpenCodeBridge } from "./opencode/bridge.js";
import { OpenCodeServerManager } from "./opencode/server-manager.js";

const cliVar = `${brand.envPrefix}_CLI`;
const savedCli = { [cliVar]: process.env[cliVar], FROGG_CLI: process.env.FROGG_CLI };

afterEach(() => {
  for (const [key, value] of Object.entries(savedCli)) {
    if (value === undefined) delete process.env[key];
    else process.env[key] = value;
  }
});

// Needs the opencode binary but no model credentials: only the shell route runs.
test("agents sharing one real OpenCode server get the CLI on PATH and the password scrubbed", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "frogg-opencode-cli-"));
  const cliDir = path.join(root, "clibin");
  const cli = path.join(cliDir, "toolcli");
  await mkdir(cliDir, { recursive: true });
  await writeFile(cli, "#!/bin/sh\necho cli-ran\n");
  await chmod(cli, 0o755);
  process.env[cliVar] = cli;
  process.env.FROGG_CLI = cli;

  const cwd = path.join(root, "workspace");
  await mkdir(cwd, { recursive: true });
  const logger = createTestLogger();
  const bridge = new OpenCodeBridge({ froggHome: root, logger });
  await bridge.start();
  const manager = new OpenCodeServerManager({
    logger,
    resolveHomeDir: () => root,
    decorateServerEnv: (env) => bridge.decorateServerEnv(env),
    resolveServerEnv: resolveSharedOpenCodeServerEnv,
  });
  const dedicated = vi.spyOn(manager, "acquireDedicated");
  const client = new OpenCodeAgentClient(logger, undefined, { serverManager: manager, bridge });
  const sessions: Array<Awaited<ReturnType<OpenCodeAgentClient["createSession"]>>> = [];

  try {
    // What AgentManager hands a plain agent: its own ids plus the daemon-wide CLI env.
    const cliEnv = resolveAgentCliEnv({}) ?? {};
    const agentEnv = (id: string) => ({
      ...cliEnv,
      FROGG_AGENT_ID: id,
      FROGG_AGENT_CWD: cwd,
      [`${brand.envPrefix}_AGENT_ID`]: id,
      [`${brand.envPrefix}_AGENT_CWD`]: cwd,
    });
    for (const id of ["cli-agent-1", "cli-agent-2"]) {
      sessions.push(
        await client.createSession(
          { provider: "opencode", cwd },
          { agentId: id, env: agentEnv(id) },
          { persistSession: false },
        ),
      );
    }
    // Only the per-session ids: the CLI must then come from the shared server's own env.
    sessions.push(
      await client.createSession(
        { provider: "opencode", cwd },
        { agentId: "bare", env: { FROGG_AGENT_ID: "bare" } },
        { persistSession: false },
      ),
    );
    expect(dedicated).not.toHaveBeenCalled();

    const inspection = await manager.acquireCurrent();
    try {
      const { url, authorization } = inspection.server;
      const sdk = createOpencodeClient({
        baseUrl: url,
        directory: cwd,
        headers: { Authorization: authorization },
      });
      for (const session of [sessions[0]!, sessions[2]!]) {
        const shell = await sdk.session.shell({
          sessionID: session.id!,
          directory: cwd,
          agent: "build",
          model: { providerID: "opencode", modelID: "unused" },
          command: `printf "cli=%s found=%s password=%s" "$${cliVar}" "$(command -v toolcli)" "\${OPENCODE_SERVER_PASSWORD:-unset}"`,
        });
        expect(shell.error).toBeUndefined();
        const output = JSON.stringify(shell.data);
        expect(output).toContain(`cli=${cli}`);
        expect(output).toContain(`found=${cli}`);
        expect(output).toContain("password=unset");
      }
    } finally {
      await inspection.release();
    }
  } finally {
    for (const session of sessions) await session.close();
    await manager.shutdown();
    await bridge.close();
    await rm(root, { recursive: true, force: true });
  }
}, 180_000);

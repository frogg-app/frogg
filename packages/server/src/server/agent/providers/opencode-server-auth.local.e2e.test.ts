import { mkdir, mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";

import { createOpencodeClient } from "@opencode-ai/sdk/v2/client";
import { expect, test } from "vitest";

import { createTestLogger } from "../../../test-utils/test-logger.js";
import { OpenCodeAgentClient } from "./opencode-agent.js";
import { OpenCodeBridge } from "./opencode/bridge.js";
import { OpenCodeServerManager } from "./opencode/server-manager.js";

// Needs the opencode binary but no model credentials: nothing here runs a prompt.
test("real OpenCode server rejects unauthenticated requests and keeps its password from shells", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "frogg-opencode-auth-"));
  const cwd = path.join(root, "workspace");
  const logger = createTestLogger();
  const bridge = new OpenCodeBridge({ froggHome: root, logger });
  await bridge.start();
  const manager = new OpenCodeServerManager({
    logger,
    resolveHomeDir: () => root,
    decorateServerEnv: (env) => bridge.decorateServerEnv(env),
  });
  const client = new OpenCodeAgentClient(logger, undefined, { serverManager: manager, bridge });
  let session: Awaited<ReturnType<OpenCodeAgentClient["createSession"]>> | undefined;
  let inspection: Awaited<ReturnType<OpenCodeServerManager["acquireCurrent"]>> | undefined;

  try {
    await mkdir(cwd, { recursive: true });
    // The daemon's own path: acquire, authenticate, create a session.
    session = await client.createSession(
      { provider: "opencode", cwd },
      { agentId: "auth-agent", env: { FROGG_AGENT_ID: "auth-agent" } },
      { persistSession: false },
    );
    const sessionId = session.id;
    if (!sessionId) throw new Error("OpenCode session has no id");

    inspection = await manager.acquireCurrent();
    const { url, authorization } = inspection.server;
    const query = `directory=${encodeURIComponent(cwd)}`;
    const unauthenticated = [
      ["GET", `/session?${query}`],
      ["GET", `/global/health`],
      ["GET", `/event?${query}`],
      ["GET", `/permission?${query}`],
      ["POST", `/session/${sessionId}/prompt_async?${query}`],
      ["POST", `/permission/per_unknown/reply?${query}`],
    ] as const;
    for (const [method, route] of unauthenticated) {
      const response = await fetch(`${url}${route}`, {
        method,
        headers: { "content-type": "application/json" },
        ...(method === "POST" ? { body: JSON.stringify({}) } : {}),
      });
      await response.body?.cancel();
      expect({ method, route, status: response.status }).toEqual({ method, route, status: 401 });
    }
    const wrongPassword = await fetch(`${url}/session?${query}`, {
      headers: { Authorization: `Basic ${Buffer.from("opencode:wrong").toString("base64")}` },
    });
    await wrongPassword.body?.cancel();
    expect(wrongPassword.status).toBe(401);

    const sdk = createOpencodeClient({
      baseUrl: url,
      directory: cwd,
      headers: { Authorization: authorization },
    });
    const listed = await sdk.session.list({ directory: cwd });
    expect(listed.error).toBeUndefined();
    expect(listed.data?.map((entry) => entry.id)).toContain(sessionId);

    const shell = await sdk.session.shell({
      sessionID: sessionId,
      directory: cwd,
      agent: "build",
      // The shell route never calls the model; naming one skips default-model lookup.
      model: { providerID: "opencode", modelID: "unused" },
      command:
        'printf "agent=%s password=%s" "$FROGG_AGENT_ID" "${OPENCODE_SERVER_PASSWORD:-unset}"',
    });
    expect(shell.error).toBeUndefined();
    const output = JSON.stringify(shell.data);
    expect(output).toContain("agent=auth-agent");
    expect(output).toContain("password=unset");
  } finally {
    await inspection?.release();
    await session?.close();
    await manager.shutdown();
    await bridge.close();
    await rm(root, { recursive: true, force: true });
  }
}, 180_000);

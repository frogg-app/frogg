// A dev-linked plugin using the host services: workspaces.read, agent.read and agent.manage.
// The same contract holds with Node's in-process bridges and with the Rust front's plugin host
// serving them (`FROGG_RS_NATIVE_PLUGINS=1` with native agents, parity mode `rust:plugins`).
import { promises as fs } from "node:fs";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import { tempDir, writeFixturePlugin } from "../plugins/test-fixtures.js";

const CODE = `export default function activate(ctx) {
  ctx.rpc.handle("fx.state", async () => ({
    projects: await ctx.workspaces.listProjects(),
    workspaces: await ctx.workspaces.list(),
    agents: await ctx.agents.list(),
  }));
  ctx.rpc.handle("fx.spawn", async (p) =>
    ctx.agents.create({
      workspaceId: p.workspaceId,
      provider: "claude",
      model: "claude-test-model",
      title: "From a plugin",
      prompt: "hello",
      actor: "test:1",
    }),
  );
  ctx.rpc.handle("fx.timeline", async (p) => ctx.agents.getTimeline(p.agentId, { limit: 20 }));
}
`;

interface StateReply {
  projects: Array<{ id: string; rootPath: string }>;
  workspaces: Array<{ id: string; projectId: string; cwd: string }>;
  agents: Array<{ id: string; labels: Record<string, string>; title?: string }>;
}

describe("plugin host services over the wire", () => {
  let daemon: TestFroggDaemon;
  let root: string;
  let projectDir: string;
  let client: DaemonClient;

  beforeAll(async () => {
    daemon = await createTestFroggDaemon({ agentClients: createTestAgentClients() });
    root = await tempDir("frogg-plugin-bridges-");
    projectDir = await tempDir("frogg-plugin-project-");
    client = new DaemonClient({
      url: `ws://127.0.0.1:${daemon.port}/ws`,
      messageQueueLimit: null,
    });
    await client.connect();
  }, 60_000);

  afterAll(async () => {
    await client?.close().catch(() => undefined);
    await daemon?.close();
    for (const dir of [root, projectDir])
      if (dir) await fs.rm(dir, { recursive: true, force: true });
  });

  const call = async <T>(method: string, params: unknown = {}): Promise<T> =>
    (await client.pluginsRpcCall({ pluginId: "fx.bridges", method, params })).result as T;

  test("workspaces, agent create and list through the plugin", async () => {
    await client.ensureProjectRegistered(projectDir);
    // A plain directory gets its workspace with its first agent.
    await client.createAgent({
      provider: "claude",
      model: "claude-test-model",
      cwd: projectDir,
      title: "Seed",
    });
    const dir = await writeFixturePlugin(root, {
      id: "fx.bridges",
      version: "0.1.0",
      apiVersion: 2,
      code: CODE,
      capabilities: ["rpc", "workspaces.read", "agent.read", "agent.manage"],
    });
    await client.pluginsDevLink(dir);
    await client.pluginsSetRemoteControl("fx.bridges", true);

    const before = await call<StateReply>("fx.state");
    const workspace = before.workspaces.find((w) => w.cwd === projectDir);
    expect(workspace).toBeDefined();
    expect(before.projects.some((p) => p.id === workspace!.projectId)).toBe(true);

    const created = await call<{ id: string; labels: Record<string, string> }>("fx.spawn", {
      workspaceId: workspace!.id,
    });
    expect(created.labels["frogg.createdBy"]).toBe("plugin:fx.bridges");

    const after = await call<StateReply>("fx.state");
    expect(after.agents.find((a) => a.id === created.id)).toMatchObject({ title: "From a plugin" });

    await expect
      .poll(
        async () =>
          (await call<{ entries: unknown[] }>("fx.timeline", { agentId: created.id })).entries
            .length,
        { timeout: 20_000 },
      )
      .toBeGreaterThan(0);

    await expect(call("fx.timeline", { agentId: "missing" })).rejects.toThrow();
  }, 90_000);
});

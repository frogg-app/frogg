// plugins.* over the wire with a dev-linked local plugin. The same contract holds whether Node's
// PluginService runs the plugin in-process or the Rust front runs it in its plugin host
// (`FROGG_RS_NATIVE_PLUGINS=1`, parity mode `rust:plugins`).
import { promises as fs } from "node:fs";
import path from "node:path";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";
import { tempDir, writeFixturePlugin } from "../plugins/test-fixtures.js";

const CODE = `export default function activate(ctx) {
  ctx.rpc.handle("fx.probe", async (params) => ({
    params,
    heading: (await ctx.settings.get("heading")) ?? null,
  }));
  ctx.ui.setBadge("notes", "7");
}
export function deactivate() {}
`;

describe("plugins over the wire", () => {
  let daemon: TestFroggDaemon;
  let root: string;
  let client: DaemonClient;

  beforeAll(async () => {
    daemon = await createTestFroggDaemon({ agentClients: createTestAgentClients() });
    root = await tempDir("frogg-plugin-wire-");
    client = new DaemonClient({
      url: `ws://127.0.0.1:${daemon.port}/ws`,
      messageQueueLimit: null,
    });
    await client.connect();
  }, 60_000);

  afterAll(async () => {
    await client?.close().catch(() => undefined);
    await daemon?.close();
    if (root) await fs.rm(root, { recursive: true, force: true });
  });

  test("link, call, settings, contributions and unlink", async () => {
    expect(client.supportsPlugins()).toBe(true);
    const listed = await client.pluginsList();
    expect(listed.policy.enabled).toBe(true);
    expect(listed.plugins).toEqual([]);

    const changed: Array<{ pluginId: string | null; reason: string }> = [];
    const off = client.onPluginsChanged((event) => changed.push(event));

    const dir = await writeFixturePlugin(root, {
      id: "fx.wire",
      version: "0.1.0",
      code: CODE,
      capabilities: ["rpc", "ui.contribute", "settings.store"],
      contributes: {
        panels: [{ id: "notes", title: "Notes", kind: "markdown" }],
        settings: [{ key: "heading", title: "Heading", type: "string" }],
      },
    });

    await expect(client.pluginsDevLink("relative/path")).rejects.toThrow(/absolute/);

    const linked = await client.pluginsDevLink(dir);
    expect(linked.plugin).toMatchObject({ id: "fx.wire", source: "dev", status: "active" });
    const installed = (e: { pluginId: string | null; reason: string }) =>
      e.pluginId === "fx.wire" && e.reason === "installed";
    await expect.poll(() => changed.some(installed)).toBe(true);

    await client.pluginsSettingsSet("fx.wire", { heading: "Pinned" });
    expect((await client.pluginsSettingsGet("fx.wire")).values).toMatchObject({
      heading: "Pinned",
    });
    const settingsFile = JSON.parse(
      await fs.readFile(
        path.join(daemon.froggHome, "plugins", "data", "fx.wire", "settings.json"),
        "utf8",
      ),
    ) as Record<string, unknown>;
    expect(settingsFile).toEqual({ heading: "Pinned" });

    const called = await client.pluginsRpcCall({
      pluginId: "fx.wire",
      method: "fx.probe",
      params: { n: 1 },
    });
    expect(called.result).toEqual({ params: { n: 1 }, heading: "Pinned" });

    await expect(
      client.pluginsRpcCall({ pluginId: "fx.none", method: "fx.probe", params: null }),
    ).rejects.toThrow();

    const { contributions } = await client.pluginsGetContributions();
    expect(contributions).toEqual([
      expect.objectContaining({
        pluginId: "fx.wire",
        panels: [expect.objectContaining({ id: "notes" })],
        badges: { notes: "7" },
      }),
    ]);

    const state = JSON.parse(
      await fs.readFile(path.join(daemon.froggHome, "plugins", "state.json"), "utf8"),
    ) as { devLinks: Array<{ path: string }> };
    expect(state.devLinks).toEqual([{ path: dir }]);

    await client.pluginsDevUnlink("fx.wire");
    expect((await client.pluginsList()).plugins).toEqual([]);
    off();
  }, 60_000);
});

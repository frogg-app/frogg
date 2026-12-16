import { describe, expect, it } from "vitest";
import type { WorkspaceScriptPayload } from "@frogg/protocol/messages";

import {
  createFrontWorkspaceScripts,
  mergeFrontScriptPayloads,
} from "./front-workspace-scripts.js";

function script(scriptName: string, lifecycle: "running" | "stopped"): WorkspaceScriptPayload {
  return {
    scriptName,
    type: "script",
    hostname: scriptName,
    port: null,
    proxyUrl: null,
    lifecycle,
    health: null,
    exitCode: null,
    terminalId: lifecycle === "running" ? `t-${scriptName}` : null,
  };
}

describe("front workspace scripts", () => {
  it("runs calls through the front's poll and acknowledgement", async () => {
    const front = createFrontWorkspaceScripts();
    const call = front.call<{ scripts: unknown[] }>({
      op: "list",
      workspaceId: "w1",
    });
    const ops = await front.take(0, 0);
    expect(ops).toEqual([{ op: "list", workspaceId: "w1", seq: 1 }]);
    front.ack(1, { scripts: [] }, null);
    await expect(call).resolves.toEqual({ scripts: [] });

    const failing = front.call({
      op: "stop",
      workspaceId: "w1",
      scriptName: "web",
    });
    front.ack(2, null, "Script 'web' is not running");
    await expect(failing).rejects.toThrow("Script 'web' is not running");
  });

  it("retires notifications once the front polls past them", async () => {
    const front = createFrontWorkspaceScripts();
    front.setCached("w1", [script("web", "running")]);
    front.notify({ op: "stop-workspace", workspaceId: "w1" });
    expect(front.cached("w1")).toBeNull();
    expect(await front.take(0, 0)).toHaveLength(1);
    expect(await front.take(1, 0)).toEqual([]);
  });

  it("times out when the front never answers", async () => {
    const front = createFrontWorkspaceScripts({ callTimeoutMs: 10 });
    await expect(front.call({ op: "list", workspaceId: "w1" })).rejects.toThrow(/timed out/);
  });

  it("lays the front's payload over the configured scripts", () => {
    const base = [script("lint", "stopped"), script("web", "stopped")];
    expect(mergeFrontScriptPayloads(base, null)).toBe(base);
    const merged = mergeFrontScriptPayloads(base, [
      script("web", "running"),
      script("gone", "running"),
      script("old", "stopped"),
    ]);
    expect(merged.map((s) => [s.scriptName, s.lifecycle])).toEqual([
      ["gone", "running"],
      ["lint", "stopped"],
      ["web", "running"],
    ]);
  });
});

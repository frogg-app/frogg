import { beforeEach, describe, expect, it, vi } from "vitest";

import { runReloadCommand, summarizeReloadWhenIdle } from "./reload.js";

const reloadAgentsWhenIdle = vi.fn(async () => ({
  results: [
    { agentId: "a", status: "reloaded" },
    { agentId: "b", status: "queued" },
  ],
  error: null,
  requestId: "r",
}));
const refreshAgent = vi.fn();
const close = vi.fn(async () => undefined);
let features: Record<string, boolean> = { reloadWhenIdle: true };

vi.mock("../../utils/client.js", () => ({
  connectToDaemon: vi.fn(async () => ({
    getLastServerInfoMessage: () => ({ features }),
    fetchAgents: vi.fn(async () => ({ entries: [] })),
    reloadAgentsWhenIdle,
    refreshAgent,
    close,
  })),
  getDaemonHost: vi.fn(() => "ws://127.0.0.1:9999"),
  resolveAgentId: vi.fn(() => null),
}));

describe("agent reload --all --when-idle", () => {
  beforeEach(() => {
    features = { reloadWhenIdle: true };
    reloadAgentsWhenIdle.mockClear();
    refreshAgent.mockClear();
  });

  it("asks the daemon to reload every agent when idle and never force-reloads", async () => {
    const result = await runReloadCommand(
      undefined,
      { all: true, whenIdle: true, wait: true, timeout: "30", json: true },
      {} as never,
    );
    expect(reloadAgentsWhenIdle).toHaveBeenCalledWith({
      wait: true,
      timeoutMs: 30_000,
    });
    expect(refreshAgent).not.toHaveBeenCalled();
    expect(result.data).toEqual([
      { agentId: "a", status: "reloaded", error: "" },
      { agentId: "b", status: "queued", error: "" },
    ]);
  });

  it("refuses --all without --when-idle", async () => {
    await expect(runReloadCommand(undefined, { all: true }, {} as never)).rejects.toMatchObject({
      code: "INVALID_OPTIONS",
    });
  });

  it("refuses an old daemon without the capability", async () => {
    features = {};
    await expect(
      runReloadCommand(undefined, { all: true, whenIdle: true }, {} as never),
    ).rejects.toMatchObject({ code: "UNSUPPORTED" });
    expect(reloadAgentsWhenIdle).not.toHaveBeenCalled();
  });

  it("summarizes counts", () => {
    expect(summarizeReloadWhenIdle([{ status: "reloaded" }, { status: "queued" }])).toBe(
      "1 reloaded now, 1 queued until idle",
    );
  });
});

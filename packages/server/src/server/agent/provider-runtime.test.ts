import { afterEach, describe, expect, test, vi } from "vitest";

import { createTestLogger } from "../../test-utils/test-logger.js";
import { createAgentProviderRuntime, watchAccountCredentials } from "./provider-runtime.js";
import type { ProviderAccountStore } from "../provider-accounts/provider-account-store.js";
import { OpenCodeBridge } from "./providers/opencode/bridge.js";
import type { FroggToolCatalog } from "./tools/types.js";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("agent provider runtime", () => {
  test("owns bridge injection, catalog forwarding, and idempotent shutdown", async () => {
    vi.spyOn(OpenCodeBridge.prototype, "start").mockResolvedValue();
    const setManifestCatalog = vi
      .spyOn(OpenCodeBridge.prototype, "setManifestCatalog")
      .mockImplementation(() => undefined);
    const close = vi.spyOn(OpenCodeBridge.prototype, "close").mockResolvedValue();
    const runtime = await createAgentProviderRuntime({
      froggHome: "/tmp/frogg-provider-runtime-test",
      logger: createTestLogger(),
      snapshotManager: {},
    });
    const catalog = emptyCatalog();

    expect(
      runtime.snapshotManager.getAgentManagerProviderState().clients.opencode?.capabilities
        .supportsNativeFroggTools,
    ).toBe(true);
    runtime.setFroggToolCatalog(catalog);
    await Promise.all([runtime.shutdown(), runtime.shutdown()]);

    expect(setManifestCatalog).toHaveBeenCalledOnce();
    expect(setManifestCatalog).toHaveBeenCalledWith(catalog);
    expect(close).toHaveBeenCalledOnce();
  });

  test("closes the bridge when startup fails", async () => {
    vi.spyOn(OpenCodeBridge.prototype, "start").mockRejectedValue(new Error("startup failed"));
    const close = vi.spyOn(OpenCodeBridge.prototype, "close").mockResolvedValue();

    await expect(
      createAgentProviderRuntime({
        froggHome: "/tmp/frogg-provider-runtime-test",
        logger: createTestLogger(),
        snapshotManager: {},
      }),
    ).rejects.toThrow("startup failed");
    expect(close).toHaveBeenCalledOnce();
  });
});

function emptyCatalog(): FroggToolCatalog {
  return {
    tools: new Map(),
    getTool: () => undefined,
    executeTool: async () => {
      throw new Error("Unknown tool");
    },
  };
}

describe("watchAccountCredentials", () => {
  test("calls onChange only when an account's authenticated flag flips", () => {
    vi.useFakeTimers();
    try {
      let authenticated = true;
      const store = {
        list: () => [{ id: "claude:default", authenticated }],
      } as unknown as Pick<ProviderAccountStore, "list">;
      const onChange = vi.fn();
      const stop = watchAccountCredentials(store, onChange, createTestLogger(), 1_000);

      vi.advanceTimersByTime(3_000);
      expect(onChange).not.toHaveBeenCalled();

      authenticated = false;
      vi.advanceTimersByTime(1_000);
      expect(onChange).toHaveBeenCalledTimes(1);

      authenticated = true;
      vi.advanceTimersByTime(1_000);
      expect(onChange).toHaveBeenCalledTimes(2);

      stop();
      authenticated = false;
      vi.advanceTimersByTime(5_000);
      expect(onChange).toHaveBeenCalledTimes(2);
    } finally {
      vi.useRealTimers();
    }
  });
});

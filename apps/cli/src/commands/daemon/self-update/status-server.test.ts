import { describe, expect, it } from "vitest";
import { startStatusServer, statusAddress } from "./status-server.js";

describe("update watchdog status", () => {
  it("listens one port above the daemon, or on the override", () => {
    expect(statusAddress("0.0.0.0:6767", {})).toEqual({ host: "0.0.0.0", port: 6768 });
    expect(statusAddress("127.0.0.1:6767", { FROGG_UPDATE_STATUS_PORT: "7000" })).toEqual({
      host: "127.0.0.1",
      port: 7000,
    });
    expect(statusAddress("/tmp/frogg.sock", {})).toBeNull();
    expect(statusAddress(null, {})).toBeNull();
  });

  it("serves the latest phase with CORS", async () => {
    const server = await startStatusServer({ host: "127.0.0.1", port: 47_311 }, () => {});
    server.set({ phase: "health_check", from: "1.0.0", to: "1.1.0", message: null, at: "t" });
    const res = await fetch("http://127.0.0.1:47311/update-status");
    expect(res.headers.get("access-control-allow-origin")).toBe("*");
    expect(await res.json()).toMatchObject({ phase: "health_check", to: "1.1.0" });
    await server.close();
  });
});

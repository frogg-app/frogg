import { describe, expect, it } from "vitest";
import { createNativeRelayDesire } from "./native-relay-desire.js";

describe("native relay desire", () => {
  it("answers at once for a stale version and wakes waiters on change", async () => {
    const desire = createNativeRelayDesire();
    expect(await desire.wait(-1, 10)).toEqual({ version: 0, relay: null });
    const pending = desire.wait(0, 5_000);
    const relay = { endpoint: "relay.test:443", useTls: true, serverId: "srv_x" };
    desire.set(relay);
    expect(await pending).toEqual({ version: 1, relay });
    expect(await desire.wait(1, 10)).toEqual({ version: 1, relay });
  });
});

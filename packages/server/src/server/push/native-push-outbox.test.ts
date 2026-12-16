import { describe, expect, it } from "vitest";
import { createNativePushOutbox } from "./native-push-outbox.js";

describe("native push outbox", () => {
  it("hands queued deliveries to the poller and drops acknowledged ones", async () => {
    const outbox = createNativePushOutbox();
    const waiting = outbox.take(0, 5_000);
    await outbox.deliver({ title: "a", body: "b" });
    expect(await waiting).toEqual([{ seq: 1, payload: { title: "a", body: "b" } }]);
    const attention = {
      focusTarget: { kind: "agent" as const, id: "x" },
      pushEligible: true,
    };
    await outbox.deliver({ title: "c", body: "d" }, attention);
    expect(await outbox.take(1, 10)).toEqual([
      { seq: 2, payload: { title: "c", body: "d" }, attention },
    ]);
    expect(await outbox.take(2, 10)).toEqual([]);
  });
});

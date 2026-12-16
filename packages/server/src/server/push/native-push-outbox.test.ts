import { describe, expect, it } from "vitest";
import { createNativePushOutbox } from "./native-push-outbox.js";

describe("native push outbox", () => {
  it("hands queued deliveries to the poller and drops acknowledged ones", async () => {
    const outbox = createNativePushOutbox();
    const waiting = outbox.take(0, 5_000);
    await outbox.deliver(["t1"], { title: "a", body: "b" });
    expect(await waiting).toEqual([{ seq: 1, tokens: ["t1"], payload: { title: "a", body: "b" } }]);
    await outbox.deliver(["t2"], { title: "c", body: "d" });
    expect((await outbox.take(1, 10)).map((d) => d.seq)).toEqual([2]);
    expect(await outbox.take(2, 10)).toEqual([]);
  });
});

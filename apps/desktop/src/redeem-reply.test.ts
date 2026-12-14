import { describe, expect, it } from "vitest";
import { createReplyPipePath, isReplyPipePath, listenForReply, sendReply } from "./redeem-reply.js";

describe("redeem reply pipe", () => {
  it("names pipes it will accept, and nothing else", () => {
    expect(isReplyPipePath(createReplyPipePath("win32"))).toBe(true);
    expect(isReplyPipePath(createReplyPipePath("linux", "/tmp"))).toBe(true);
    expect(isReplyPipePath("/tmp/other.sock")).toBe(false);
    expect(isReplyPipePath("frogg-redeem-1-0123456789abcdef.sock")).toBe(false);
    expect(isReplyPipePath(42)).toBe(false);
  });

  it.skipIf(process.platform === "win32")("carries a result between instances", async () => {
    const listener = await listenForReply();
    const result = {
      ok: true as const,
      serverId: "srv_1",
      hostname: null,
      endpoint: "e",
      role: null,
    };
    await sendReply(listener.path, result);
    await expect(listener.wait(5_000)).resolves.toEqual(result);
    listener.close();
  });

  it.skipIf(process.platform === "win32")("times out to null", async () => {
    const listener = await listenForReply();
    await expect(listener.wait(10)).resolves.toBeNull();
    listener.close();
  });

  it("does not throw when nobody is listening", async () => {
    await expect(
      sendReply(createReplyPipePath(), { ok: false, code: "x", message: "y" }),
    ).resolves.toBeUndefined();
  });
});

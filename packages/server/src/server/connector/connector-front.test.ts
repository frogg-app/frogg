import { afterEach, describe, expect, it, vi } from "vitest";

import type { RelayHttpRequestFrame } from "../relay-transport.js";
import { forwardRelayFrameToFront, rustFrontOwnsConnector } from "./connector-front.js";

const FRAME: RelayHttpRequestFrame = {
  type: "http_request",
  id: "req-1",
  method: "GET",
  path: "/.well-known/oauth-protected-resource",
  baseUrl: "https://relay.test/d/srv",
  headers: {},
  bodyBase64: null,
};

afterEach(() => {
  vi.restoreAllMocks();
});

describe("connector-front", () => {
  it("follows the native agents flag", () => {
    expect(rustFrontOwnsConnector({ FROGG_RS_NATIVE_AGENTS: "1" })).toBe(true);
    expect(rustFrontOwnsConnector({})).toBe(false);
  });

  it("posts relay frames to the front with the channel secret", async () => {
    const reply = {
      type: "http_response",
      id: "req-1",
      status: 200,
      headers: {},
      bodyBase64: null,
    };
    const fetchImpl = vi.fn(async () => new Response(JSON.stringify(reply), { status: 200 }));
    const out = await forwardRelayFrameToFront(
      FRAME,
      { publicListen: "0.0.0.0:6767", frontSecret: "s".repeat(32) },
      fetchImpl as unknown as typeof fetch,
    );
    expect(out).toEqual(reply);
    const [url, init] = fetchImpl.mock.calls[0] as unknown as [string, RequestInit];
    expect(url).toBe("http://127.0.0.1:6767/internal/front/connector-relay");
    expect((init.headers as Record<string, string>)["x-frogg-front-secret"]).toBe("s".repeat(32));
  });

  it("answers 502 without a reachable front", async () => {
    const failing = vi.fn(async () => {
      throw new Error("down");
    });
    const down = await forwardRelayFrameToFront(
      FRAME,
      { publicListen: "127.0.0.1:1", frontSecret: "x" },
      failing as unknown as typeof fetch,
    );
    expect(down).toMatchObject({ id: "req-1", status: 502 });
    const unix = await forwardRelayFrameToFront(FRAME, {
      publicListen: "/tmp/sock",
      frontSecret: "x",
    });
    expect(unix.status).toBe(502);
  });
});

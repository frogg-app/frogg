import { describe, expect, it } from "vitest";
import { resolveTunnelTarget } from "./http-tunnel.js";

describe("resolveTunnelTarget", () => {
  it("maps direct connector paths", () => {
    expect(resolveTunnelTarget(new URL("https://r.test/d/srv_1/mcp"))).toEqual({
      serverId: "srv_1",
      path: "/mcp",
      baseUrl: "https://r.test/d/srv_1",
    });
    expect(
      resolveTunnelTarget(new URL("https://r.test/d/srv_1/oauth/authorize/status"))?.path,
    ).toBe("/oauth/authorize/status");
  });

  it("maps RFC 8414 / 9728 inserted well-known paths", () => {
    expect(
      resolveTunnelTarget(new URL("https://r.test/.well-known/oauth-authorization-server/d/srv_1")),
    ).toMatchObject({
      serverId: "srv_1",
      path: "/.well-known/oauth-authorization-server",
    });
    expect(
      resolveTunnelTarget(
        new URL("https://r.test/.well-known/oauth-protected-resource/d/srv_1/mcp"),
      ),
    ).toMatchObject({ path: "/.well-known/oauth-protected-resource/mcp" });
  });

  it("rejects anything outside the connector surface", () => {
    expect(resolveTunnelTarget(new URL("https://r.test/d/srv_1/api/status"))).toBeNull();
    expect(resolveTunnelTarget(new URL("https://r.test/d/srv_1/../ws"))).toBeNull();
    expect(resolveTunnelTarget(new URL("https://r.test/ws"))).toBeNull();
    expect(resolveTunnelTarget(new URL("https://r.test/d/bad%20id/mcp"))).toBeNull();
  });
});

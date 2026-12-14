import { describe, expect, it } from "vitest";
import { loopbackProbeTargets } from "./localhost";
import { formatProbeHost } from "./probe";

describe("loopback probe targets", () => {
  it("covers both address families on the given port, IPv4 first", () => {
    expect(loopbackProbeTargets(8080)).toEqual([
      { ip: "127.0.0.1", port: 8080 },
      { ip: "::1", port: 8080 },
    ]);
  });

  it("brackets an IPv6 literal for use in a URL or a stored endpoint", () => {
    expect(formatProbeHost("::1")).toBe("[::1]");
    expect(formatProbeHost("[::1]")).toBe("[::1]");
    expect(formatProbeHost("127.0.0.1")).toBe("127.0.0.1");
  });
});

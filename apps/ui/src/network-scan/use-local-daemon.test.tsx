// @vitest-environment jsdom
import { renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { DiscoveredServer, ProbeTarget } from "./types";

const mocks = vi.hoisted(() => ({ probe: vi.fn() }));
vi.mock("./probe", () => ({ probeDaemon: mocks.probe }));
vi.mock("./local-addresses", () => ({ readShellProbe: () => undefined }));
vi.mock("@/constants/daemon-port", () => ({ DEFAULT_DAEMON_PORT: 4321 }));

const { useLocalDaemon } = await import("./use-local-daemon");

function answer(target: ProbeTarget): DiscoveredServer {
  const host = target.ip.includes(":") ? `[${target.ip}]` : target.ip;
  return {
    ip: target.ip,
    port: target.port,
    endpoint: `${host}:${target.port}`,
    hostname: "this-machine",
    version: "1.4.1",
    serverId: "srv_local",
    source: "identity",
    pairingRequired: false,
    originAllowed: null,
  };
}

beforeEach(() => {
  mocks.probe.mockReset();
});

describe("useLocalDaemon", () => {
  it("offers the daemon bound to IPv4 loopback, on the brand's default port", async () => {
    mocks.probe.mockImplementation(async (target: ProbeTarget) =>
      target.ip === "127.0.0.1" ? answer(target) : null,
    );
    const { result } = renderHook(() => useLocalDaemon());
    expect(result.current.status).toBe("checking");
    await waitFor(() => expect(result.current.status).toBe("found"));
    expect(result.current.server).toMatchObject({ endpoint: "127.0.0.1:4321" });
    expect(mocks.probe).toHaveBeenCalledTimes(1);
    expect(mocks.probe.mock.calls[0][0]).toEqual({
      ip: "127.0.0.1",
      port: 4321,
    });
  });

  it("finds a daemon on the IPv6 wildcard bind, which only answers on [::1]", async () => {
    // A daemon bound to `::` accepts on every interface but `::` itself is not
    // a destination; the matching loopback address is what reaches it.
    mocks.probe.mockImplementation(async (target: ProbeTarget) =>
      target.ip === "::1" ? answer(target) : null,
    );
    const { result } = renderHook(() => useLocalDaemon());
    await waitFor(() => expect(result.current.status).toBe("found"));
    expect(result.current.server).toMatchObject({
      endpoint: "[::1]:4321",
      ip: "::1",
    });
    expect(mocks.probe.mock.calls.map((call) => call[0].ip)).toEqual(["127.0.0.1", "::1"]);
  });

  it("reports absent, without an error, when no daemon runs here", async () => {
    mocks.probe.mockResolvedValue(null);
    const { result } = renderHook(() => useLocalDaemon());
    await waitFor(() => expect(result.current.status).toBe("absent"));
    expect(result.current.server).toBeNull();
  });

  it("reports absent when the probe itself fails", async () => {
    mocks.probe.mockRejectedValue(new Error("network unreachable"));
    const { result } = renderHook(() => useLocalDaemon());
    await waitFor(() => expect(result.current.status).toBe("absent"));
  });
});

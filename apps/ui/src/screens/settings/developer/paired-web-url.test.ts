import { describe, expect, it, vi } from "vitest";
import { brand } from "@frogg/branding";
import { parseDirectPairingDeepLink } from "@frogg/protocol/device-access";
import type { HostProfile } from "@/types/host-connection";
import {
  WEB_PAIRING_CODE_TTL_SECONDS,
  buildPairedWebUrl,
  choosePairingMinter,
  findPairingSourceServerId,
  hostDirectTcpPort,
  resolvePairedWebUrl,
} from "./paired-web-url";

const FINGERPRINT = "sha256:abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG";

function codePayload(overrides: Record<string, unknown> = {}) {
  return {
    requestId: "r1",
    code: "ABCD-2345",
    expiresAt: "2026-09-30T00:02:00Z",
    role: "owner" as const,
    serverId: "srv_beta",
    fingerprint: FINGERPRINT,
    endpoints: [],
    error: null,
    ...overrides,
  };
}

function host(serverId: string, endpoint: string | null): HostProfile {
  return {
    serverId,
    label: serverId,
    appearance: {} as HostProfile["appearance"],
    lifecycle: {},
    connections: endpoint ? [{ id: "c1", type: "directTcp", endpoint } as never] : [],
    preferredConnectionId: endpoint ? "c1" : null,
    createdAt: "",
    updatedAt: "",
  };
}

function fragmentLink(url: string) {
  const fragment = url.slice(url.indexOf("#pair/direct?") + "#pair/direct?".length);
  return parseDirectPairingDeepLink(`${brand.scheme}://pair/direct?${fragment}`, brand.scheme);
}

describe("buildPairedWebUrl", () => {
  it("attaches a direct pairing fragment naming the daemon at the web client's host", () => {
    const url = buildPairedWebUrl("http://localhost:9988", 9989, {
      code: "ABCD-2345",
      fingerprint: FINGERPRINT,
      serverId: "srv_beta",
      role: "owner",
    });
    expect(url?.startsWith("http://localhost:9988#pair/direct?")).toBe(true);
    const link = fragmentLink(url ?? "");
    expect(link).toMatchObject({
      host: "localhost",
      port: 9989,
      fingerprint: FINGERPRINT,
      serverId: "srv_beta",
      role: "owner",
    });
    expect(link?.pairingCode).toBeTruthy();
  });

  it("keeps the code out of the query so it never reaches the web server", () => {
    const url = buildPairedWebUrl("http://127.0.0.1:9988/", 9989, {
      code: "ABCD-2345",
      fingerprint: FINGERPRINT,
      serverId: "srv",
      role: null,
    });
    expect(url?.split("#")[0]).toBe("http://127.0.0.1:9988/");
  });

  it("unwraps an IPv6 host", () => {
    const url = buildPairedWebUrl("http://[::1]:9988", 9989, {
      code: "ABCD-2345",
      fingerprint: FINGERPRINT,
      serverId: "srv",
      role: null,
    });
    expect(fragmentLink(url ?? "")?.host).toBe("::1");
  });

  it("is null for an unparseable URL", () => {
    expect(
      buildPairedWebUrl("not a url", 9989, {
        code: "ABCD-2345",
        fingerprint: FINGERPRINT,
        serverId: "srv",
        role: null,
      }),
    ).toBeNull();
  });
});

describe("resolvePairedWebUrl", () => {
  it("mints a short-lived owner code and opens the paired URL", async () => {
    const createPairingCode = vi.fn().mockResolvedValue(codePayload());
    const url = await resolvePairedWebUrl({
      webUrl: "http://localhost:9988",
      daemonPort: 9989,
      client: { createPairingCode },
    });
    expect(createPairingCode).toHaveBeenCalledWith({
      role: "owner",
      ttlSeconds: WEB_PAIRING_CODE_TTL_SECONDS,
    });
    expect(url).toContain("#pair/direct?");
  });

  it("falls back to the default role when an owner code is refused", async () => {
    const createPairingCode = vi
      .fn()
      .mockResolvedValueOnce(codePayload({ code: null, error: "owner required" }))
      .mockResolvedValueOnce(codePayload({ role: "operator" }));
    const url = await resolvePairedWebUrl({
      webUrl: "http://localhost:9988",
      daemonPort: 9989,
      client: { createPairingCode },
    });
    expect(createPairingCode).toHaveBeenLastCalledWith({
      ttlSeconds: WEB_PAIRING_CODE_TTL_SECONDS,
    });
    expect(fragmentLink(url)?.role).toBe("operator");
  });

  it("opens the plain URL when every request fails", async () => {
    const createPairingCode = vi.fn().mockRejectedValue(new Error("rpc failed"));
    await expect(
      resolvePairedWebUrl({
        webUrl: "http://localhost:9988",
        daemonPort: 9989,
        client: { createPairingCode },
      }),
    ).resolves.toBe("http://localhost:9988");
    expect(createPairingCode).toHaveBeenCalledTimes(2);
  });

  it("opens the plain URL without a second try when the daemon does not answer", async () => {
    const createPairingCode = vi.fn().mockReturnValue(new Promise(() => {}));
    await expect(
      resolvePairedWebUrl({
        webUrl: "http://localhost:9988",
        daemonPort: 9989,
        client: { createPairingCode },
        timeoutMs: 10,
      }),
    ).resolves.toBe("http://localhost:9988");
    expect(createPairingCode).toHaveBeenCalledTimes(1);
  });

  it("opens the plain URL when there is no session to mint from", async () => {
    await expect(
      resolvePairedWebUrl({
        webUrl: "http://localhost:9988",
        daemonPort: 9989,
        client: null,
      }),
    ).resolves.toBe("http://localhost:9988");
  });
});

describe("findPairingSourceServerId", () => {
  const stable = host("stable", "127.0.0.1:9987");
  const beta = host("beta", "localhost:9989");
  const remoteBeta = host("remote", "192.168.1.5:9989");
  const all = [stable, beta, remoteBeta];

  it("uses the host that is itself the target", () => {
    expect(
      findPairingSourceServerId({
        anchor: beta,
        daemonPort: 9989,
        anchorIsTarget: true,
        hosts: all,
        isConnected: () => true,
      }),
    ).toBe("beta");
  });

  it("finds a connected host for the sibling daemon on the same machine", () => {
    expect(
      findPairingSourceServerId({
        anchor: stable,
        daemonPort: 9989,
        hosts: all,
        isConnected: () => true,
      }),
    ).toBe("beta");
  });

  it("ignores disconnected hosts and other machines", () => {
    expect(
      findPairingSourceServerId({
        anchor: stable,
        daemonPort: 9989,
        hosts: all,
        isConnected: (id) => id !== "beta",
      }),
    ).toBeNull();
  });

  it("is null when the target host is offline", () => {
    expect(
      findPairingSourceServerId({
        anchor: beta,
        daemonPort: 9989,
        anchorIsTarget: true,
        hosts: all,
        isConnected: () => false,
      }),
    ).toBeNull();
  });
});

describe("hostDirectTcpPort", () => {
  it("reads the preferred direct connection's port", () => {
    expect(hostDirectTcpPort(host("a", "127.0.0.1:9987"))).toBe(9987);
    expect(hostDirectTcpPort(host("b", null))).toBeNull();
  });
});

describe("choosePairingMinter", () => {
  const anchorPayload = {
    code: "WXYZ-6789",
    fingerprint: FINGERPRINT,
    serverId: "srv_dev",
    role: "owner" as const,
    error: null,
  };

  it("prefers a live session to the target daemon", () => {
    const direct = { createPairingCode: vi.fn() };
    const anchor = { createDevDaemonPairingCode: vi.fn() };
    expect(
      choosePairingMinter({
        sourceClient: direct,
        viaDevDaemonAnchor: true,
        anchorClient: anchor,
      }),
    ).toBe(direct);
  });

  it("asks the launching daemon for a dev daemon row with no direct session", async () => {
    const anchor = {
      createDevDaemonPairingCode: vi.fn(async () => anchorPayload),
    };
    const minter = choosePairingMinter({
      sourceClient: null,
      viaDevDaemonAnchor: true,
      anchorClient: anchor,
    });
    const url = await resolvePairedWebUrl({
      webUrl: "http://127.0.0.1:9898/",
      daemonPort: 9899,
      client: minter,
    });
    expect(anchor.createDevDaemonPairingCode).toHaveBeenCalledTimes(1);
    expect(url.startsWith("http://127.0.0.1:9898/#pair/direct?")).toBe(true);
    const link = fragmentLink(url);
    expect(link).toMatchObject({
      port: 9899,
      pairingCode: "WXYZ6789",
      serverId: "srv_dev",
    });
  });

  it("falls back to the plain URL when the launching daemon refuses", async () => {
    const anchor = {
      createDevDaemonPairingCode: vi.fn(async () => ({
        code: null,
        fingerprint: null,
        serverId: null,
        role: null,
        error: "The development daemon's launcher is not running.",
      })),
    };
    const url = await resolvePairedWebUrl({
      webUrl: "http://127.0.0.1:9898/",
      daemonPort: 9899,
      client: choosePairingMinter({
        sourceClient: null,
        viaDevDaemonAnchor: true,
        anchorClient: anchor,
      }),
    });
    expect(url).toBe("http://127.0.0.1:9898/");
  });

  it("opens unpaired without an anchor or outside a dev daemon row", () => {
    const anchor = { createDevDaemonPairingCode: vi.fn() };
    expect(
      choosePairingMinter({
        sourceClient: null,
        viaDevDaemonAnchor: true,
        anchorClient: null,
      }),
    ).toBeNull();
    expect(choosePairingMinter({ sourceClient: null, anchorClient: anchor })).toBeNull();
  });
});

import { describe, expect, it, vi } from "vitest";
import { brand } from "@frogg/branding";
import { DaemonIdentityError } from "@frogg/client/internal/device-identity";
import { redeemPairingLinkInBackground, type BackgroundRedeemDeps } from "./background-redeem";

vi.mock("@/runtime/host-runtime", () => ({ getHostRuntimeStore: () => ({}) }));
vi.mock("./known-daemon-keys", () => ({
  readKnownDaemonFingerprint: vi.fn(),
  rememberDaemonFingerprint: vi.fn(),
}));

const LINK = `${brand.scheme}://pair/direct?v=1&host=127.0.0.1&port=9999&fp=sha256%3Aabc&pairingCode=ABCD-2345&sid=srv_1&role=owner`;

function deps(overrides: Partial<BackgroundRedeemDeps> = {}): BackgroundRedeemDeps {
  return {
    boot: vi.fn().mockResolvedValue(undefined),
    verify: vi.fn().mockResolvedValue({ serverId: "srv_1", fingerprint: "sha256:abc" }),
    readKnownFingerprint: vi.fn().mockResolvedValue(null),
    claim: vi.fn().mockResolvedValue({
      serverId: "srv_1",
      hostname: "sandbox",
      endpoint: "127.0.0.1:9999",
      role: "owner",
    }),
    rememberFingerprint: vi.fn().mockResolvedValue(undefined),
    flush: vi.fn().mockResolvedValue(undefined),
    ...overrides,
  };
}

describe("redeemPairingLinkInBackground", () => {
  it("verifies, claims, pins and flushes, in that order", async () => {
    const order: string[] = [];
    const d = deps({
      boot: vi.fn(async () => void order.push("boot")),
      verify: vi.fn(async () => {
        order.push("verify");
        return { serverId: "srv_1", fingerprint: "sha256:abc", daemonPublicKeyB64: "k" };
      }),
      claim: vi.fn(async () => {
        order.push("claim");
        return { serverId: "srv_1", hostname: "sandbox", endpoint: "127.0.0.1:9999" };
      }),
      rememberFingerprint: vi.fn(async () => void order.push("pin")),
      flush: vi.fn(async () => void order.push("flush")),
    });
    await expect(redeemPairingLinkInBackground(LINK, d)).resolves.toEqual({
      ok: true,
      serverId: "srv_1",
      hostname: "sandbox",
      endpoint: "127.0.0.1:9999",
      role: null,
    });
    expect(order).toEqual(["boot", "verify", "claim", "pin", "flush"]);
    expect(d.rememberFingerprint).toHaveBeenCalledWith("srv_1", "sha256:abc");
  });

  it("passes the pinned fingerprint to verification", async () => {
    const d = deps({ readKnownFingerprint: vi.fn().mockResolvedValue("sha256:old") });
    await redeemPairingLinkInBackground(LINK, d);
    expect(d.verify).toHaveBeenCalledWith(expect.anything(), { knownFingerprint: "sha256:old" });
  });

  it("refuses links without a pairing code (claim links) and other links", async () => {
    const d = deps();
    const claim = LINK.replace("pairingCode=ABCD-2345", "claim=1");
    await expect(redeemPairingLinkInBackground(claim, d)).resolves.toMatchObject({
      ok: false,
      code: "usage",
    });
    await expect(redeemPairingLinkInBackground("https://example.com", d)).resolves.toMatchObject({
      ok: false,
      code: "usage",
    });
    expect(d.claim).not.toHaveBeenCalled();
  });

  it("reports identity failures with their code and never claims", async () => {
    const d = deps({
      verify: vi.fn().mockRejectedValue(new DaemonIdentityError("fingerprint_mismatch", "bad key")),
    });
    await expect(redeemPairingLinkInBackground(LINK, d)).resolves.toEqual({
      ok: false,
      code: "fingerprint_mismatch",
      message: "bad key",
    });
    expect(d.claim).not.toHaveBeenCalled();
  });

  it("reports a failed claim as pair_failed", async () => {
    const d = deps({ claim: vi.fn().mockRejectedValue(new Error("code expired")) });
    await expect(redeemPairingLinkInBackground(LINK, d)).resolves.toEqual({
      ok: false,
      code: "pair_failed",
      message: "code expired",
    });
    expect(d.flush).not.toHaveBeenCalled();
  });
});

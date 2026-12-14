import { brand } from "@frogg/branding";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  BackgroundPairingBroker,
  formatRedeemOutput,
  parseRedeemArgv,
  REDEEM_EXIT,
  redeemExitCode,
} from "./background-pairing.js";

const LINK = `${brand.scheme}://pair/direct?v=1&host=127.0.0.1&port=9999&fp=sha256%3Aabc&pairingCode=ABCD-2345&sid=srv_1&role=owner`;
const EXE = "C:\\Program Files\\Acme\\Acme.exe";

describe("parseRedeemArgv", () => {
  it("is null without --redeem, even with a pairing link", () => {
    expect(parseRedeemArgv([EXE])).toBeNull();
    expect(parseRedeemArgv([EXE, LINK])).toBeNull();
  });

  it("takes the link after --redeem or inline", () => {
    expect(parseRedeemArgv([EXE, "--redeem", LINK])).toEqual({ kind: "redeem", link: LINK });
    expect(parseRedeemArgv([EXE, `--redeem=${LINK}`])).toEqual({ kind: "redeem", link: LINK });
  });

  it("finds the link when Chromium reorders switches", () => {
    expect(parseRedeemArgv([EXE, "--redeem", "--allow-file-access-from-files", LINK])).toEqual({
      kind: "redeem",
      link: LINK,
    });
    expect(parseRedeemArgv([EXE, LINK, "--redeem"])).toEqual({ kind: "redeem", link: LINK });
  });

  it("rejects a missing link and links without a pairing code", () => {
    expect(parseRedeemArgv([EXE, "--redeem"])?.kind).toBe("invalid");
    expect(parseRedeemArgv([EXE, `--redeem=https://example.com`])?.kind).toBe("invalid");
    const claim = LINK.replace("pairingCode=ABCD-2345", "claim=1");
    expect(parseRedeemArgv([EXE, "--redeem", claim])?.kind).toBe("invalid");
  });

  it("ignores anything after --", () => {
    expect(parseRedeemArgv([EXE, "--", "--redeem", LINK])).toBeNull();
  });
});

describe("redeem output", () => {
  it("maps results to exit codes", () => {
    expect(
      redeemExitCode({ ok: true, serverId: "s", hostname: null, endpoint: "e", role: null }),
    ).toBe(REDEEM_EXIT.ok);
    expect(redeemExitCode({ ok: false, code: "pair_failed", message: "m" })).toBe(1);
    expect(redeemExitCode({ ok: false, code: "unreachable", message: "m" })).toBe(1);
    expect(redeemExitCode({ ok: false, code: "usage", message: "m" })).toBe(2);
    expect(redeemExitCode({ ok: false, code: "timeout", message: "m" })).toBe(3);
  });

  it("prints JSON on success and one stderr line on failure", () => {
    const ok = { ok: true as const, serverId: "s", hostname: "h", endpoint: "e", role: "owner" };
    expect(formatRedeemOutput(ok)).toEqual({ stdout: `${JSON.stringify(ok)}\n`, stderr: "" });
    expect(formatRedeemOutput({ ok: false, code: "unreachable", message: "no daemon" })).toEqual({
      stdout: "",
      stderr: "error unreachable: no daemon\n",
    });
  });
});

describe("BackgroundPairingBroker", () => {
  afterEach(() => vi.useRealTimers());

  it("queues a link until a renderer is ready (cold start)", async () => {
    const broker = new BackgroundPairingBroker(60_000);
    const pending = broker.redeem(LINK);
    const send = vi.fn();
    const queued = broker.ready(7, send);
    expect(queued).toEqual([{ id: expect.any(String), url: LINK }]);
    expect(send).not.toHaveBeenCalled();
    broker.complete(queued[0]!.id, { ok: true, serverId: "srv_1", endpoint: "127.0.0.1:9999" });
    await expect(pending).resolves.toMatchObject({ ok: true, serverId: "srv_1" });
    expect(broker.isIdle()).toBe(true);
  });

  it("sends straight to the latest ready renderer", async () => {
    const broker = new BackgroundPairingBroker(60_000);
    const first = vi.fn();
    const second = vi.fn();
    broker.ready(1, first);
    broker.ready(2, second);
    const pending = broker.redeem(LINK);
    expect(first).not.toHaveBeenCalled();
    const request = second.mock.calls[0]![0] as { id: string };
    broker.complete(request.id, { ok: false, code: "unreachable", message: "down" });
    await expect(pending).resolves.toEqual({ ok: false, code: "unreachable", message: "down" });
  });

  it("fails a request whose renderer goes away, without resending it", async () => {
    const broker = new BackgroundPairingBroker(60_000);
    const first = vi.fn();
    broker.ready(1, first);
    const pending = broker.redeem(LINK);
    const later = vi.fn();
    broker.remove(1);
    broker.ready(2, later);
    await expect(pending).resolves.toMatchObject({ ok: false, code: "renderer_gone" });
    expect(later).not.toHaveBeenCalled();
  });

  it("times out and resolves whenIdle", async () => {
    vi.useFakeTimers();
    const broker = new BackgroundPairingBroker(1_000);
    const pending = broker.redeem(LINK);
    const idle = broker.whenIdle();
    vi.advanceTimersByTime(1_000);
    await expect(pending).resolves.toMatchObject({ ok: false, code: "timeout" });
    await expect(idle).resolves.toBeUndefined();
  });
});

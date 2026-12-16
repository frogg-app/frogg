import { describe, expect, it } from "vitest";

import type { DaemonAuthConfig } from "./auth.js";
import {
  FRONT_SECRET_HEADER,
  FRONT_VIA_HEADER,
  isFrontQuery,
  resolveFrontDecision,
  takeFrontChannelSecret,
} from "./front-channel.js";

const SECRET = "s".repeat(64);
const device = {
  id: "dev-1",
  name: "phone",
  role: "viewer",
  principalId: "p1",
  principalLabel: null,
  permissions: [],
};

function auth(overrides: Partial<DaemonAuthConfig> = {}): DaemonAuthConfig {
  const touched: string[] = [];
  return {
    frontSecret: SECRET,
    access: {
      findDevice: (token: string) => (token === "device-token" ? device : null),
      touchDevice: (id: string) => touched.push(id),
    } as unknown as DaemonAuthConfig["access"],
    ...overrides,
  };
}

function request(headers: Record<string, string>, remoteAddress = "127.0.0.1") {
  return { headers, socket: { remoteAddress } } as never;
}

const front = (via: string, secret = SECRET) => ({
  [FRONT_SECRET_HEADER]: secret,
  [FRONT_VIA_HEADER]: via,
});

describe("resolveFrontDecision", () => {
  it("leaves requests without the channel header to the normal checks", () => {
    expect(resolveFrontDecision(auth(), request({}), "x")).toBeNull();
  });

  it("trusts the front's password and local-token checks without rerunning them", () => {
    expect(resolveFrontDecision(auth(), request(front("password")), "anything")).toEqual({
      ok: true,
      principal: { kind: "password" },
    });
    expect(resolveFrontDecision(auth(), request(front("local_token")), "t")).toEqual({
      ok: true,
      principal: { kind: "local_token" },
    });
  });

  it("still resolves the device record the session acts as", () => {
    expect(resolveFrontDecision(auth(), request(front("device")), "device-token")).toEqual({
      ok: true,
      principal: { kind: "device", device },
    });
    // Revoked since the front looked: refused, never upgraded.
    expect(resolveFrontDecision(auth(), request(front("device")), "gone")).toEqual({
      ok: false,
      reason: "invalid_token",
    });
  });

  it("refuses a wrong secret, a non-loopback peer, an unknown via or a worker without a secret", () => {
    const refused = { ok: false, reason: "invalid_token" };
    expect(resolveFrontDecision(auth(), request(front("password", "x".repeat(64))), "t")).toEqual(
      refused,
    );
    expect(resolveFrontDecision(auth(), request(front("password"), "10.0.0.2"), "t")).toEqual(
      refused,
    );
    expect(resolveFrontDecision(auth(), request(front("owner")), "t")).toEqual(refused);
    expect(
      resolveFrontDecision(auth({ frontSecret: undefined }), request(front("password")), "t"),
    ).toEqual(refused);
  });

  it("accepts an IPv4-mapped loopback peer", () => {
    expect(
      resolveFrontDecision(auth(), request(front("password"), "::ffff:127.0.0.1"), "t"),
    ).toMatchObject({ ok: true });
  });
});

describe("takeFrontChannelSecret", () => {
  it("reads the secret once and removes it from the environment", () => {
    const env: Record<string, string | undefined> = { FROGG_RS_CHANNEL_SECRET: SECRET };
    expect(takeFrontChannelSecret(env)).toBe(SECRET);
    expect(env.FROGG_RS_CHANNEL_SECRET).toBeUndefined();
    expect(takeFrontChannelSecret(env)).toBeUndefined();
  });

  it("ignores a short secret", () => {
    expect(takeFrontChannelSecret({ FROGG_RS_CHANNEL_SECRET: "short" })).toBeUndefined();
  });
});

describe("isFrontQuery", () => {
  it("answers only the front's secret from loopback", () => {
    expect(isFrontQuery(auth(), request({ [FRONT_SECRET_HEADER]: SECRET }))).toBe(true);
    expect(isFrontQuery(auth(), request({}))).toBe(false);
    expect(isFrontQuery(auth(), request({ [FRONT_SECRET_HEADER]: "x".repeat(64) }))).toBe(false);
    expect(isFrontQuery(auth(), request({ [FRONT_SECRET_HEADER]: SECRET }, "10.1.1.1"))).toBe(
      false,
    );
    expect(
      isFrontQuery(auth({ frontSecret: undefined }), request({ [FRONT_SECRET_HEADER]: SECRET })),
    ).toBe(false);
  });
});

import { describe, expect, test } from "vitest";
import { isTrustedBridge } from "./websocket-server.js";

type Pending = Parameters<typeof isTrustedBridge>[0];

const bridge: Pending = {
  identity: { transport: "direct", peer: "loopback", browserOrigin: false },
  admission: {
    principalId: "prn_local",
    permissions: [],
    registerVia: "local",
    device: { id: "crd_l", name: "cli", role: "owner" },
  },
};

function variant(change: {
  identity?: Partial<Pending["identity"]>;
  admission?: Partial<Pending["admission"]>;
}): Pending {
  return {
    identity: { ...bridge.identity, ...change.identity },
    admission: { ...bridge.admission, ...change.admission },
  };
}

describe("isTrustedBridge", () => {
  test("the local token over loopback or local IPC, outside a browser, is a bridge", () => {
    expect(isTrustedBridge(bridge)).toBe(true);
    expect(isTrustedBridge(variant({ identity: { peer: "local_ipc" } }))).toBe(true);
  });

  test.each([
    ["the daemon password", { admission: { registerVia: "password" as const } }],
    [
      "a paired device credential",
      {
        admission: {
          registerVia: undefined,
          device: { id: "d", name: "p", role: "owner" as const },
        },
      },
    ],
    [
      "a non-owner role",
      { admission: { device: { id: "d", name: "p", role: "operator" as const } } },
    ],
    ["a remote peer", { identity: { peer: "external" as const } }],
    ["the relay", { identity: { transport: "relay" as const } }],
    ["a hub link", { identity: { transport: "hub" as const } }],
    ["a browser", { identity: { browserOrigin: true } }],
  ])("%s is not", (_label, change) => {
    expect(isTrustedBridge(variant(change))).toBe(false);
  });
});

import { describe, expect, it } from "vitest";
import { resolveConnectorChange, toConnectorRows } from "./connector.js";

const status = {
  enabled: true,
  url: "https://relay.test/d/srv_1/mcp",
  clients: [
    {
      grantId: "g1",
      clientId: "fcc_1",
      clientName: "Claude",
      scopes: ["read" as const],
      createdAt: 0,
      lastUsedAt: null,
    },
  ],
  pendingConsents: [
    {
      consentId: "c1",
      userCode: "ABCD-EFGH",
      clientName: "Claude",
      scopes: ["read" as const, "operate" as const],
      createdAt: 0,
      expiresAt: 1,
    },
  ],
};

describe("auth connector", () => {
  it("maps actions onto daemon changes", () => {
    expect(resolveConnectorChange("status", undefined, status, undefined)).toBeNull();
    expect(resolveConnectorChange("off", undefined, status, undefined)).toEqual({
      action: "set_enabled",
      enabled: false,
    });
    expect(resolveConnectorChange("approve", "abcdefgh", status, "read")).toEqual({
      action: "respond_consent",
      consentId: "c1",
      approve: true,
      scopes: ["read"],
    });
    expect(resolveConnectorChange("revoke", "g1", status, undefined)).toEqual({
      action: "revoke_client",
      grantId: "g1",
    });
    expect(() => resolveConnectorChange("deny", "ZZZZ-ZZZZ", status, undefined)).toThrow();
  });

  it("lists the connector, pending requests and clients", () => {
    expect(toConnectorRows(status).map((row) => `${row.kind}:${row.id}`)).toEqual([
      "connector:on",
      "pending:ABCD-EFGH",
      "client:g1",
    ]);
  });
});

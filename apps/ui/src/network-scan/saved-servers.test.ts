import { describe, expect, it } from "vitest";
import type { HostConnection } from "@/types/host-connection";
import { isSavedServer } from "./saved-servers";

const connection: HostConnection = {
  id: "direct:10.0.0.1:9999",
  type: "directTcp",
  endpoint: "10.0.0.1:9999",
};
const hosts = [{ serverId: "srv", connections: [connection] }];

describe("isSavedServer", () => {
  it("matches an online host at any address", () => {
    const online = new Map([["srv", "online" as const]]);
    expect(isSavedServer({ serverId: "srv", endpoint: "10.0.0.7:9999" }, hosts, online)).toBe(true);
  });

  it("keeps an offline host that answers at a new address", () => {
    const offline = new Map([["srv", "offline" as const]]);
    expect(isSavedServer({ serverId: "srv", endpoint: "10.0.0.7:9999" }, hosts, offline)).toBe(
      false,
    );
    expect(isSavedServer({ serverId: "srv", endpoint: "10.0.0.1:9999" }, hosts, offline)).toBe(
      true,
    );
  });

  it("falls back to the address only when the server does not say who it is", () => {
    const statuses = new Map([["srv", "online" as const]]);
    expect(isSavedServer({ serverId: null, endpoint: "10.0.0.1:9999" }, hosts, statuses)).toBe(
      true,
    );
    expect(isSavedServer({ serverId: "other", endpoint: "10.0.0.1:9999" }, hosts, statuses)).toBe(
      false,
    );
  });
});

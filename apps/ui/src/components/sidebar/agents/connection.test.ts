import { expect, it } from "vitest";
import { sidebarConnectionMessage } from "./connection";

it("says nothing during startup or reconnection", () => {
  for (const status of [undefined, "idle", "connecting", "online"] as const) {
    expect(sidebarConnectionMessage(status)).toBeNull();
  }
});

it("reports a confirmed disconnect as saved activity", () => {
  for (const status of ["offline", "error"] as const) {
    expect(sidebarConnectionMessage(status)).toBe("subagents.offline");
  }
});

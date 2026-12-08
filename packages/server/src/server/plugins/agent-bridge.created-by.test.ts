import { describe, expect, it } from "vitest";
import { CREATED_BY_LABEL, sanitizeLabels } from "./agent-bridge.js";

describe("plugin agent ownership label (#189)", () => {
  it("keeps ordinary labels", () => {
    expect(sanitizeLabels({ "discord.channel": "1" })).toEqual({ "discord.channel": "1" });
  });
  it("refuses the reserved host label so plugins cannot spoof ownership", () => {
    expect(() => sanitizeLabels({ [CREATED_BY_LABEL]: "plugin:other" })).toThrow(/reserved/);
  });
});

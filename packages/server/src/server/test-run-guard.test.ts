import { describe, expect, test } from "vitest";
import { assertServiceCommandAllowed, assertServiceHandoffAllowed } from "./test-run-guard.js";

describe("service test-run guard (#241)", () => {
  test("trips for service managers and install hand-offs under test", () => {
    expect(process.env.FROGG_TEST).toBe("1");
    expect(() => assertServiceCommandAllowed("systemctl", ["--user", "is-active"])).toThrow(
      /Refusing/,
    );
    expect(() => assertServiceCommandAllowed("launchctl", ["print"])).toThrow(/Refusing/);
    expect(() => assertServiceHandoffAllowed("/bin/sh")).toThrow(/Refusing/);
    expect(() => assertServiceCommandAllowed("git", [])).not.toThrow();
  });

  test("does nothing outside a test run", () => {
    expect(() => assertServiceCommandAllowed("systemctl", [], {})).not.toThrow();
    expect(() => assertServiceHandoffAllowed("/bin/sh", {})).not.toThrow();
  });
});

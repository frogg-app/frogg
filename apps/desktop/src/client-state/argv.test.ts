import { describe, expect, it } from "vitest";

import { clientStateExitCode, formatClientStateResult, parseClientStateArgv } from "./argv.js";

const exe = ["Acme Beta.exe"];

describe("parseClientStateArgv", () => {
  it("is null for a normal launch", () => {
    expect(parseClientStateArgv([...exe, "--redeem", "x"])).toBeNull();
  });

  it("reads an export with and without a profile copy, in either flag spelling", () => {
    expect(parseClientStateArgv([...exe, "--export-client-state", "C:\\t\\out.json"])).toEqual({
      kind: "export",
      out: "C:\\t\\out.json",
      fromProfile: null,
    });
    expect(
      parseClientStateArgv([
        ...exe,
        "--from-profile=C:\\Users\\m\\AppData\\Roaming\\Acme Electron",
        "--export-client-state=out.json",
      ]),
    ).toEqual({
      kind: "export",
      out: "out.json",
      fromProfile: "C:\\Users\\m\\AppData\\Roaming\\Acme Electron",
    });
  });

  it("reads an import", () => {
    expect(
      parseClientStateArgv([...exe, "--import-client-state", "in.json", "--map", "map.json"]),
    ).toEqual({ kind: "import", input: "in.json", map: "map.json" });
  });

  it("rejects missing values and both operations at once", () => {
    expect(parseClientStateArgv([...exe, "--export-client-state"])?.kind).toBe("invalid");
    expect(
      parseClientStateArgv([...exe, "--export-client-state", "o", "--from-profile"])?.kind,
    ).toBe("invalid");
    expect(parseClientStateArgv([...exe, "--import-client-state", "in.json"])?.kind).toBe(
      "invalid",
    );
    expect(
      parseClientStateArgv([
        ...exe,
        "--import-client-state",
        "a",
        "--map",
        "m",
        "--export-client-state",
        "b",
      ])?.kind,
    ).toBe("invalid");
  });

  it("ignores anything after --", () => {
    expect(parseClientStateArgv([...exe, "--", "--export-client-state", "o"])).toBeNull();
  });
});

describe("result", () => {
  it("maps failures to exit codes and prints one JSON line", () => {
    expect(clientStateExitCode({ ok: true, operation: "export" })).toBe(0);
    expect(
      clientStateExitCode({ ok: false, operation: "import", code: "invalid_map", message: "" }),
    ).toBe(1);
    expect(
      clientStateExitCode({ ok: false, operation: "import", code: "usage", message: "" }),
    ).toBe(2);
    expect(
      clientStateExitCode({ ok: false, operation: "export", code: "timeout", message: "" }),
    ).toBe(3);
    expect(
      clientStateExitCode({ ok: false, operation: "export", code: "app_running", message: "" }),
    ).toBe(4);
    expect(formatClientStateResult({ ok: true, operation: "export", entries: 2 })).toBe(
      '{"ok":true,"operation":"export","entries":2}\n',
    );
  });
});

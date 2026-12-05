import { describe, expect, test } from "vitest";

import { resolveTerminalStartCommand } from "./terminal-start-command.js";

describe("resolveTerminalStartCommand", () => {
  test("unix: runs the command in $SHELL and execs the shell afterwards", async () => {
    expect(
      await resolveTerminalStartCommand("npm run dev &", {
        platform: "linux",
        env: { SHELL: "/bin/zsh" },
      }),
    ).toEqual({
      command: "/bin/zsh",
      args: ["-c", "npm run dev &\nexec '/bin/zsh'"],
    });
  });

  test("unix: falls back to /bin/sh and quotes the shell path", async () => {
    expect(await resolveTerminalStartCommand("ls", { platform: "darwin", env: {} })).toEqual({
      command: "/bin/sh",
      args: ["-c", "ls\nexec '/bin/sh'"],
    });
    const odd = await resolveTerminalStartCommand("ls", {
      platform: "linux",
      env: { SHELL: "/opt/it's/bash" },
    });
    expect(odd.args[1]).toBe("ls\nexec '/opt/it'\\''s/bash'");
  });

  test("windows: prefers pwsh, then Windows PowerShell, with -NoExit", async () => {
    const pwsh = await resolveTerminalStartCommand("npm run dev", {
      platform: "win32",
      env: {},
      resolveExecutable: async (name) => (name === "pwsh" ? "C:\\pwsh\\pwsh.exe" : null),
    });
    expect(pwsh).toEqual({
      command: "C:\\pwsh\\pwsh.exe",
      args: ["-NoLogo", "-NoExit", "-Command", "npm run dev"],
    });
    const legacy = await resolveTerminalStartCommand("npm run dev", {
      platform: "win32",
      env: {},
      resolveExecutable: async (name) => (name === "powershell" ? "C:\\ps\\powershell.exe" : null),
    });
    expect(legacy.command).toBe("C:\\ps\\powershell.exe");
  });

  test("windows: falls back to cmd /K when no PowerShell is installed", async () => {
    expect(
      await resolveTerminalStartCommand("npm run dev", {
        platform: "win32",
        env: { ComSpec: "C:\\Windows\\cmd.exe" },
        resolveExecutable: async () => null,
      }),
    ).toEqual({ command: "C:\\Windows\\cmd.exe", args: ["/K", "npm run dev"] });
  });
});

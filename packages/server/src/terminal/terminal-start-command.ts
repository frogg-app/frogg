import { findExecutable } from "../executable-resolution/executable-resolution.js";

export interface ResolveTerminalStartCommandOptions {
  platform?: NodeJS.Platform;
  env?: Record<string, string | undefined>;
  resolveExecutable?: (name: string) => Promise<string | null>;
}

function quotePosixShellWord(word: string): string {
  return `'${word.replace(/'/g, "'\\''")}'`;
}

/**
 * Wrap a raw start command line (`create_terminal_request.startCommand`) for the
 * host's own shell so the terminal stays interactive after the command ends:
 * Unix runs `$SHELL -c '<cmd>\nexec $SHELL'`; Windows uses PowerShell
 * (`pwsh`, else Windows PowerShell) with `-NoExit -Command`, falling back to
 * `cmd.exe /K` when neither is installed.
 */
export async function resolveTerminalStartCommand(
  startCommand: string,
  options: ResolveTerminalStartCommandOptions = {},
): Promise<{ command: string; args: string[] }> {
  const platform = options.platform ?? process.platform;
  const env = options.env ?? process.env;
  if (platform === "win32") {
    const resolveExecutable = options.resolveExecutable ?? findExecutable;
    for (const candidate of ["pwsh", "powershell"]) {
      const resolved = await resolveExecutable(candidate);
      if (resolved) {
        return {
          command: resolved,
          args: ["-NoLogo", "-NoExit", "-Command", startCommand],
        };
      }
    }
    const comSpec = env.ComSpec || env.COMSPEC || "C:\\Windows\\System32\\cmd.exe";
    return { command: comSpec, args: ["/K", startCommand] };
  }
  const shell = env.SHELL || "/bin/sh";
  // A newline rather than `;` so a trailing `&` or `# comment` in the command
  // cannot swallow the exec.
  return {
    command: shell,
    args: ["-c", `${startCommand}\nexec ${quotePosixShellWord(shell)}`],
  };
}

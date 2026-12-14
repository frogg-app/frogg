/**
 * `<exe> --export-client-state <out.json> [--from-profile <dir>]` and
 * `<exe> --import-client-state <in.json> --map <map.json>`: carry this app's tabs, drafts and
 * sidebar state between channels when sessions are migrated. An external tool runs them with
 * both apps closed.
 */
export const EXPORT_FLAG = "--export-client-state";
export const IMPORT_FLAG = "--import-client-state";
const FROM_PROFILE_FLAG = "--from-profile";
const MAP_FLAG = "--map";

export type ClientStateOperation = "export" | "import";

export type ClientStateArgv =
  | { kind: "export"; out: string; fromProfile: string | null }
  | { kind: "import"; input: string; map: string }
  | { kind: "invalid"; operation: ClientStateOperation; message: string };

export type ClientStateFailureCode =
  | "usage"
  | "timeout"
  | "app_running"
  | "profile_not_found"
  | "read_failed"
  | "invalid_export"
  | "invalid_map"
  | "wrong_channel"
  | "write_failed";

export type ClientStateResult =
  | ({ ok: true; operation: ClientStateOperation } & Record<string, unknown>)
  | { ok: false; operation: ClientStateOperation; code: ClientStateFailureCode; message: string };

export const CLIENT_STATE_EXIT = { ok: 0, failed: 1, usage: 2, timeout: 3, appRunning: 4 } as const;

/** The value of `flag`, given as `flag value` or `flag=value`; undefined when absent. */
function flagValue(args: readonly string[], flag: string): string | null | undefined {
  const inline = args.find((arg) => arg.startsWith(`${flag}=`));
  if (inline) return inline.slice(flag.length + 1) || null;
  const index = args.indexOf(flag);
  if (index === -1) return undefined;
  const next = args[index + 1];
  return next && !next.startsWith("--") ? next : null;
}

/** Finds either operation in a command line; null when neither is there. Nothing after `--` counts. */
export function parseClientStateArgv(argv: readonly string[]): ClientStateArgv | null {
  const end = argv.indexOf("--");
  const args = end === -1 ? argv : argv.slice(0, end);
  const exportOut = flagValue(args, EXPORT_FLAG);
  const importIn = flagValue(args, IMPORT_FLAG);
  if (exportOut !== undefined && importIn !== undefined) {
    return {
      kind: "invalid",
      operation: "import",
      message: `${EXPORT_FLAG} and ${IMPORT_FLAG} cannot be used together`,
    };
  }
  if (exportOut !== undefined) {
    if (!exportOut) {
      return { kind: "invalid", operation: "export", message: `${EXPORT_FLAG} needs a file` };
    }
    const fromProfile = flagValue(args, FROM_PROFILE_FLAG);
    if (fromProfile === null) {
      return {
        kind: "invalid",
        operation: "export",
        message: `${FROM_PROFILE_FLAG} needs the other channel's profile folder`,
      };
    }
    return { kind: "export", out: exportOut, fromProfile: fromProfile ?? null };
  }
  if (importIn !== undefined) {
    const map = flagValue(args, MAP_FLAG);
    if (!importIn || !map) {
      return {
        kind: "invalid",
        operation: "import",
        message: `${IMPORT_FLAG} needs an export file and ${MAP_FLAG} <map.json>`,
      };
    }
    return { kind: "import", input: importIn, map };
  }
  return null;
}

export function clientStateExitCode(result: ClientStateResult): number {
  if (result.ok) return CLIENT_STATE_EXIT.ok;
  if (result.code === "usage") return CLIENT_STATE_EXIT.usage;
  if (result.code === "timeout") return CLIENT_STATE_EXIT.timeout;
  if (result.code === "app_running") return CLIENT_STATE_EXIT.appRunning;
  return CLIENT_STATE_EXIT.failed;
}

/** The one line printed on stdout, whatever happened. */
export function formatClientStateResult(result: ClientStateResult): string {
  return `${JSON.stringify(result)}\n`;
}

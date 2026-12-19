import { brand } from "@frogg/branding";
import { brandEnv } from "@frogg/branding/identity";
import { spawnSync } from "node:child_process";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { appendSelfUpdateLog, resolveInstallDir, SELF_UPDATE_LOG_FILE } from "./layout.js";
import {
  launchdPlistPath,
  LAUNCHD_LABEL,
  normalizeListen,
  readServiceListen,
  SYSTEMD_UNIT,
  systemdUnitPath,
} from "./service.js";
import { isInsideSystemdUnit } from "../service/state.js";
import {
  assertServiceCommandAllowed,
  assertServiceFileAllowed,
  unsafeServiceListenReason,
} from "../service/unit-guard.js";

/**
 * COMPAT(#241): updaters up to 1.8.0-next.3 stop a hand-started daemon and restart
 * the inactive service unit in its place, then verify at the old daemon's address.
 * When the unit configures another address the new daemon comes up there, the check
 * times out and the rollback fails the same way. That old updater still drives the
 * first update into a fixed version, so the fix has to live in the code it starts:
 * this `daemon start --foreground`, run by the unit's ExecStart.
 *
 * During exactly that takeover (the updater's own log line, seconds old, and its
 * `--apply` process still alive) the daemon keeps the old address, read from the
 * updater's `--http-base`, and the unit is rewritten to it so the next unit restart
 * keeps it too. Anything else leaves the start untouched.
 */
export const OLD_TAKEOVER_MARKER = "so the unit can take ownership";
const MARKER_MAX_AGE_MS = 5 * 60_000;

export interface TakeoverBridgeDeps {
  /** True when this process runs inside the brand's systemd unit or launchd agent. */
  underServiceManager: boolean;
  installDir: string;
  /** The self-update log's contents, or null. */
  readSelfUpdateLog(): string | null;
  /** argv of every live process (best effort). */
  listProcessArgs(): string[][];
  /** The address the unit gives this start (`<BRAND>_LISTEN`), or null. */
  configuredListen: string | null;
  /** The address with no override: the home's config, else the brand default. */
  baselineListen: string;
  now(): number;
}

function argValue(args: string[], flag: string): string | null {
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i]!;
    if (arg === flag) return args[i + 1] ?? null;
    if (arg.startsWith(`${flag}=`)) return arg.slice(flag.length + 1);
  }
  return null;
}

function portOf(listen: string): string | null {
  const match = /:(\d+)$/.exec(listen.trim());
  return match ? match[1]! : null;
}

function lastLine(text: string): string {
  const lines = text.split("\n").filter((line) => line.trim());
  return lines[lines.length - 1] ?? "";
}

/** The address to keep for an old updater's unit takeover, or null to start as configured. */
export function resolveTakeoverListen(deps: TakeoverBridgeDeps): string | null {
  if (!deps.underServiceManager) return null;
  const line = lastLine(deps.readSelfUpdateLog() ?? "");
  if (!line.includes(OLD_TAKEOVER_MARKER)) return null;
  const at = Date.parse(line.split(" ")[0] ?? "");
  if (!Number.isFinite(at) || deps.now() - at > MARKER_MAX_AGE_MS || at - deps.now() > 60_000) {
    return null;
  }
  const installDir = path.resolve(deps.installDir);
  const apply = deps
    .listProcessArgs()
    .find(
      (args) =>
        args.includes("self-update") &&
        args.includes("--apply") &&
        path.resolve(argValue(args, "--install-dir") ?? "/nonexistent") === installDir,
    );
  const httpBase = apply ? argValue(apply, "--http-base") : null;
  if (!httpBase) return null;
  let url: URL;
  try {
    url = new URL(httpBase);
  } catch {
    return null;
  }
  const port = url.port;
  if (!port) return null;
  const host = url.hostname.replace(/^\[|\]$/g, "");
  const loopback = host === "127.0.0.1" || host === "localhost" || host === "::1";
  // The updater turned a wildcard bind into 127.0.0.1. When the home's own address has
  // that port it is the one the daemon had (e.g. the brand default 0.0.0.0:9969);
  // otherwise keep the narrower loopback bind rather than widen exposure.
  let target = `${host.includes(":") ? `[${host}]` : host}:${port}`;
  if (loopback) target = `127.0.0.1:${port}`;
  if (portOf(deps.baselineListen) === port) target = deps.baselineListen;
  const configured = deps.configuredListen ?? deps.baselineListen;
  if (normalizeListen(configured) === normalizeListen(target)) return null;
  return target;
}

/** Rewrites the unit's or agent's `<BRAND>_LISTEN` to `listen`. Returns the file changed. */
export function rewriteServiceListen(
  contents: string,
  listen: string,
): { contents: string; changed: boolean } {
  const keys = [...new Set([`${brand.envPrefix}_LISTEN`, "FROGG_LISTEN"])].join("|");
  const systemd = new RegExp(`^(Environment="?)(${keys})=[^"\\s]+("?)[ \\t]*$`, "m");
  if (systemd.test(contents)) {
    return { contents: contents.replace(systemd, `$1$2=${listen}$3`), changed: true };
  }
  const plist = new RegExp(`(<key>(?:${keys})</key>\\s*<string>)[^<]*(</string>)`);
  if (plist.test(contents)) {
    return { contents: contents.replace(plist, `$1${listen}$2`), changed: true };
  }
  return { contents, changed: false };
}

function listProcessArgs(): string[][] {
  if (process.platform === "linux") {
    const out: string[][] = [];
    for (const entry of readdirSync("/proc")) {
      if (!/^\d+$/.test(entry)) continue;
      try {
        const raw = readFileSync(`/proc/${entry}/cmdline`, "utf8");
        if (raw.includes("--apply")) out.push(raw.split("\0").filter(Boolean));
      } catch {
        // Gone or not ours.
      }
    }
    return out;
  }
  // macOS: args are space-joined; paths with spaces split, which only loses a match.
  const result = spawnSync("ps", ["-axww", "-o", "args="], { encoding: "utf8" });
  return (result.stdout ?? "")
    .split("\n")
    .filter((line) => line.includes("--apply"))
    .map((line) => line.trim().split(/\s+/));
}

function readBaselineListen(home: string | undefined): string {
  const fallback = `${brand.daemon.bindHost}:${brand.daemonPort}`;
  if (!home) return fallback;
  try {
    const config = JSON.parse(readFileSync(path.join(home, "config.json"), "utf8")) as {
      daemon?: { listen?: unknown };
    };
    const listen = config.daemon?.listen;
    return typeof listen === "string" && listen.trim() ? listen.trim() : fallback;
  } catch {
    return fallback;
  }
}

/** Points the unit (or agent) at `listen` so its next restart keeps the address. */
function persistUnitListen(unitFile: string, listen: string, log: (line: string) => void): void {
  assertServiceFileAllowed(unitFile);
  const unsafe = unsafeServiceListenReason(listen);
  if (unsafe) {
    log(`left ${unitFile} unchanged: ${unsafe}`);
    return;
  }
  const contents = readFileSync(unitFile, "utf8");
  if (readServiceListen(contents) === listen) return;
  const next = rewriteServiceListen(contents, listen);
  if (!next.changed) return;
  writeFileSync(unitFile, next.contents);
  if (process.platform === "linux") {
    assertServiceCommandAllowed("systemctl", ["--user", "daemon-reload"]);
    spawnSync("systemctl", ["--user", "daemon-reload"], { stdio: "ignore" });
  }
  log(`updated ${unitFile} to listen on ${listen}`);
}

/**
 * Runs the bridge for a foreground start with no explicit address. Returns the address
 * to start on, or null to start as configured. Never throws.
 */
export function bridgeOldUnitTakeover(input: {
  home: string | undefined;
  log(line: string): void;
}): string | null {
  try {
    const env = process.env;
    const underServiceManager =
      process.platform === "linux"
        ? isInsideSystemdUnit(SYSTEMD_UNIT)
        : process.platform === "darwin" && env.XPC_SERVICE_NAME === LAUNCHD_LABEL;
    if (!underServiceManager) return null;
    const installDir = resolveInstallDir(env);
    const home = input.home ?? brandEnv(brand, env, "HOME")?.trim();
    const listen = resolveTakeoverListen({
      underServiceManager,
      installDir,
      readSelfUpdateLog: () => {
        try {
          return readFileSync(path.join(installDir, SELF_UPDATE_LOG_FILE), "utf8").slice(-4096);
        } catch {
          return null;
        }
      },
      listProcessArgs,
      configuredListen: brandEnv(brand, env, "LISTEN")?.trim() || null,
      baselineListen: readBaselineListen(home),
      now: Date.now,
    });
    if (!listen) return null;
    const log = (line: string) => {
      input.log(line);
      appendSelfUpdateLog(installDir, line);
    };
    log(`self-update takeover: keeping the daemon on ${listen} instead of the unit's address`);
    const unitFile = process.platform === "linux" ? systemdUnitPath() : launchdPlistPath();
    try {
      persistUnitListen(unitFile, listen, log);
    } catch (error) {
      log(`could not update ${unitFile}: ${error instanceof Error ? error.message : error}`);
    }
    return listen;
  } catch {
    return null;
  }
}

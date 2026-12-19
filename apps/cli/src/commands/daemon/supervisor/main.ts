import { brand } from "@frogg/branding";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import { resolveCliVersion } from "../../../version.js";
import { createCollector, defaultDeps } from "./collect.js";
import { createSupervisorServer, type SupervisorAction } from "./server.js";
import { assertServiceCommandAllowed } from "../service/unit-guard.js";

/**
 * `frogg supervisor`: the status/admin page that outlives the daemon. Runs in
 * the foreground; `install-service` registers it as its own systemd user unit
 * next to the daemon's, so a crashed or stopped daemon is still visible.
 *
 * Kept lean on purpose: `index.ts` routes `supervisor` here before the rest of
 * the CLI (and `@frogg/server`) loads, so it idles in a few tens of MB.
 */

export interface SupervisorOptions {
  listen?: string;
  home?: string;
  allowActions?: boolean;
  unit?: string;
}

const envKey = (suffix: string) => `${brand.envPrefix}_${suffix}`;

export function resolveHome(env: NodeJS.ProcessEnv, home?: string): string {
  const configured = home ?? env[envKey("HOME")]?.trim();
  if (!configured) return path.join(os.homedir(), brand.homeDir);
  return path.resolve(configured.replace(/^~(?=$|\/)/, os.homedir()));
}

/** The daemon's listen target: env, then `config.json` `daemon.listen`, then the brand default. */
export function resolveDaemonListen(froggHome: string, env: NodeJS.ProcessEnv): string {
  const fromEnv = env[envKey("LISTEN")]?.trim();
  if (fromEnv) return fromEnv;
  try {
    const config = JSON.parse(readFileSync(path.join(froggHome, "config.json"), "utf8")) as {
      daemon?: { listen?: string };
    };
    if (config.daemon?.listen) return config.daemon.listen;
  } catch {
    /* defaults */
  }
  return `${brand.daemon.bindHost}:${brand.daemonPort}`;
}

/** Splits a TCP listen target (`host:port`, `:port`, `port`, `tcp://…`); null for a socket. */
export function parseHostPort(listen: string): { host: string; port: number } | null {
  const raw = listen.replace(/^tcp:\/\//, "").split("?")[0] ?? "";
  if (/^\d+$/.test(raw)) return { host: "127.0.0.1", port: Number(raw) };
  const colon = raw.lastIndexOf(":");
  if (colon < 0 || raw.includes("/")) return null;
  const port = Number(raw.slice(colon + 1));
  if (!Number.isInteger(port) || port <= 0) return null;
  return { host: raw.slice(0, colon).replace(/^\[|\]$/g, "") || "127.0.0.1", port };
}

/** Same host as the daemon, port + 1. Null for a unix-socket daemon. */
export function defaultSupervisorListen(daemonListen: string): string | null {
  const target = parseHostPort(daemonListen);
  if (!target) return null;
  const host = target.host.includes(":") ? `[${target.host}]` : target.host;
  return `${host}:${target.port + 1}`;
}

function daemonBase(daemonListen: string): string | null {
  const target = parseHostPort(daemonListen);
  if (!target) return null;
  const wildcard = ["0.0.0.0", "::", ""].includes(target.host);
  if (wildcard) return `http://127.0.0.1:${target.port}`;
  const host = target.host.includes(":") ? `[${target.host}]` : target.host;
  return `http://${host}:${target.port}`;
}

function run(program: string, args: string[]): Promise<string | null> {
  assertServiceCommandAllowed(program, args);
  return new Promise((resolve) => {
    const child = spawn(program, args, { stdio: "ignore" });
    child.on("error", (error) => resolve(error.message));
    child.on("exit", (code) => resolve(code === 0 ? null : `${program} exited with ${code}`));
  });
}

export function parseSupervisorArgs(argv: string[]): SupervisorOptions {
  const options: SupervisorOptions = {};
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i]!;
    const [flag, inline] = arg.includes("=")
      ? [arg.slice(0, arg.indexOf("=")), arg.slice(arg.indexOf("=") + 1)]
      : [arg, undefined];
    const value = () => inline ?? argv[++i];
    if (flag === "--listen") options.listen = value();
    else if (flag === "--home") options.home = value();
    else if (flag === "--unit") options.unit = value();
    else if (flag === "--allow-actions") options.allowActions = true;
  }
  return options;
}

export async function runSupervisor(options: SupervisorOptions): Promise<void> {
  const env = process.env;
  const froggHome = resolveHome(env, options.home);
  const daemonListen = resolveDaemonListen(froggHome, env);
  const listen =
    options.listen ??
    env[envKey("SUPERVISOR_LISTEN")] ??
    defaultSupervisorListen(daemonListen) ??
    `127.0.0.1:${brand.daemonPort + 1}`;
  const target = parseHostPort(listen);
  if (!target) throw new Error(`Supervisor needs a TCP listen target, got: ${listen}`);
  const unit = options.unit ?? brand.serviceName;
  const allowActions = options.allowActions === true || env[envKey("SUPERVISOR_ACTIONS")] === "1";

  const collect = createCollector(
    { froggHome, unit, daemonBase: daemonBase(daemonListen), cliVersion: resolveCliVersion() },
    defaultDeps(),
  );
  // Off systemd, drive the daemon through this same CLI.
  const cli = [process.argv[1] ?? brand.cliName];
  const runAction = (action: SupervisorAction) =>
    process.platform === "linux"
      ? run("systemctl", ["--user", action, unit])
      : run(process.execPath, [...cli, action, "--home", froggHome]);

  const server = createSupervisorServer({
    froggHome,
    brandName: brand.name,
    cliName: brand.cliName,
    allowActions,
    collect,
    runAction,
  });
  await new Promise<void>((resolve, reject) => {
    server.once("error", reject);
    server.listen(target.port, target.host, () => resolve());
  });
  const shown = ["0.0.0.0", "::"].includes(target.host) ? os.hostname() : target.host;
  process.stdout.write(
    `${brand.name} supervisor on http://${shown}:${target.port} (unit ${unit}, actions ${allowActions ? "on" : "off"})\n`,
  );
  await new Promise<void>((resolve) => {
    const stop = () => server.close(() => resolve());
    process.once("SIGTERM", stop);
    process.once("SIGINT", stop);
  });
}

import { brand } from "@frogg/branding";
import os from "node:os";
import path from "node:path";

/**
 * Guards for anything that writes, rewrites or removes a login service definition.
 *
 * #241: an in-app "Install service" ran the CLI from the Node worker behind the Rust
 * front, whose `LISTEN` is the worker's own loopback ephemeral port. The unit got
 * `127.0.0.1:<ephemeral>` and later moved the daemon there.
 */

/** Lowest port of the kernels' ephemeral ranges (Linux 32768, Windows/macOS 49152). */
export const EPHEMERAL_PORT_FLOOR = 32768;

function envValue(env: NodeJS.ProcessEnv, suffix: string): string | undefined {
  return env[`${brand.envPrefix}_${suffix}`]?.trim() || env[`FROGG_${suffix}`]?.trim() || undefined;
}

/** The daemon's public address when this process runs behind the Rust front. */
export function publicListenFromEnv(env: NodeJS.ProcessEnv): string | undefined {
  return envValue(env, "PUBLIC_LISTEN");
}

/** True for a loopback host with a port in the ephemeral range. */
export function isLoopbackEphemeral(listen: string): boolean {
  const match = /^(?:tcp:\/\/)?\[?([^\]]*?)\]?:(\d+)$/.exec(listen.trim());
  if (!match) return false;
  const host = match[1]!.toLowerCase();
  const loopback = host === "localhost" || host === "::1" || host.startsWith("127.");
  return loopback && Number(match[2]) >= EPHEMERAL_PORT_FLOOR;
}

/**
 * Why `listen` must not go into a service definition, or null when it may. A worker
 * port is the `LISTEN` of a process that also has a different `PUBLIC_LISTEN`.
 */
export function unsafeServiceListenReason(
  listen: string,
  env: NodeJS.ProcessEnv = {},
): string | null {
  const publicListen = publicListenFromEnv(env);
  const workerListen = envValue(env, "LISTEN");
  if (
    publicListen &&
    workerListen &&
    workerListen !== publicListen &&
    listen.trim() === workerListen
  ) {
    return `${listen} is the internal worker's address, not the daemon's public one (${publicListen})`;
  }
  if (isLoopbackEphemeral(listen)) {
    return `${listen} is a loopback ephemeral port; a service must use the daemon's real address (a port below ${EPHEMERAL_PORT_FLOOR})`;
  }
  return null;
}

export function assertSafeServiceListen(listen: string, env: NodeJS.ProcessEnv = {}): void {
  const reason = unsafeServiceListenReason(listen, env);
  if (reason) throw new Error(`Refusing to write a service listening on ${reason}`);
}

/**
 * True during a test run: vitest, NODE_ENV=test, or the FROGG_TEST marker the test setup
 * sets. Service code then refuses to touch the account's real units or service managers.
 */
export function isUnderTest(env: NodeJS.ProcessEnv = process.env): boolean {
  return Boolean(env.VITEST) || env.NODE_ENV === "test" || env.FROGG_TEST === "1";
}

/**
 * The real per-user service directories: from the current HOME and XDG_CONFIG_HOME, and
 * from the account's real home the test setup records before pointing HOME at a temp dir.
 */
export function realServiceDirs(env: NodeJS.ProcessEnv = process.env): string[] {
  const homes = [os.homedir(), env.FROGG_TEST_REAL_HOME?.trim()].filter(Boolean) as string[];
  const dirs = homes.flatMap((home) => [
    path.join(home, ".config", "systemd", "user"),
    path.join(home, "Library", "LaunchAgents"),
  ]);
  const xdg = env.XDG_CONFIG_HOME?.trim();
  if (xdg) dirs.push(path.join(xdg, "systemd", "user"));
  const realXdg = env.FROGG_TEST_REAL_XDG_CONFIG_HOME?.trim();
  if (realXdg) dirs.push(path.join(realXdg, "systemd", "user"));
  return dirs.map((dir) => path.resolve(dir));
}

function inside(dir: string, file: string): boolean {
  const relative = path.relative(dir, file);
  return !relative.startsWith("..") && !path.isAbsolute(relative);
}

/**
 * Under test, a service file may only live in a temp dir, and never in a directory
 * that is (or stands in for) the account's real systemd or LaunchAgents dir. Throws.
 */
export function assertServiceFileAllowed(
  file: string,
  env: NodeJS.ProcessEnv = process.env,
  realDirs: string[] = realServiceDirs(env),
): void {
  if (!isUnderTest(env)) return;
  const resolved = path.resolve(file);
  const real = realDirs.some((dir) => inside(dir, resolved));
  if (real || !inside(path.resolve(os.tmpdir()), resolved)) {
    throw new Error(
      `Refusing to touch ${resolved} under test: inject a temporary unit dir instead`,
    );
  }
}

const SERVICE_MANAGERS = new Set(["systemctl", "launchctl", "systemd-run", "loginctl"]);

/**
 * Under test, refuses to run a service manager at all: `systemctl --user`, `launchctl`
 * and friends act on the account's real units whatever dir a test injected. Throws.
 */
export function assertServiceCommandAllowed(
  program: string,
  args: readonly string[] = [],
  env: NodeJS.ProcessEnv = process.env,
): void {
  if (!isUnderTest(env)) return;
  const name = path.basename(program).replace(/\.exe$/i, "");
  const shell = name === "sh" && args.some((arg) => /\b(systemctl|launchctl)\b/.test(arg));
  if (shell || SERVICE_MANAGERS.has(name)) {
    throw new Error(
      `Refusing to run ${[name, ...args].join(" ")} under test: inject a fake runner instead`,
    );
  }
}

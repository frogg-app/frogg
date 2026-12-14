/**
 * The daemon-owned install prefix for agent provider CLIs.
 *
 * Provider installs run the daemon's own npm with `--global --prefix
 * <home>/providers`, so they never need sudo, a system Node, or the user's npm
 * config. Detection, launch and sign-in find the result by absolute path here,
 * so they keep working when the daemon runs under a service manager whose PATH
 * does not include any npm prefix.
 */

import { existsSync } from "node:fs";
import path from "node:path";

import { resolveFroggHomePath } from "../server/frogg-home.js";

export const MANAGED_PROVIDERS_DIR_NAME = "providers";

type Exists = (filePath: string) => boolean;

export function resolveManagedProviderPrefix(
  env: NodeJS.ProcessEnv = process.env,
  home?: string,
): string {
  return path.join(home ?? resolveFroggHomePath(env), MANAGED_PROVIDERS_DIR_NAME);
}

/**
 * The key PATH is stored under. Windows env keys are case-insensitive and
 * process.env usually carries `Path`; writing `PATH` beside it would leave a
 * child with two entries and an arbitrary winner.
 */
export function pathEnvKey(
  env: NodeJS.ProcessEnv | Record<string, string | undefined>,
  platform: NodeJS.Platform = process.platform,
): string {
  if (platform !== "win32") return "PATH";
  return Object.keys(env).find((name) => name.toUpperCase() === "PATH") ?? "Path";
}

/** npm puts global bin shims in `<prefix>/bin`, except on Windows where they sit in the prefix. */
export function managedProviderBinDir(
  prefix: string,
  platform: NodeJS.Platform = process.platform,
): string {
  return platform === "win32" ? prefix : path.join(prefix, "bin");
}

/** Absolute path of a provider binary installed in the managed prefix, or null. */
export function findManagedProviderExecutable(
  name: string,
  options: { env?: NodeJS.ProcessEnv; platform?: NodeJS.Platform; exists?: Exists } = {},
): string | null {
  const platform = options.platform ?? process.platform;
  const exists = options.exists ?? existsSync;
  const binDir = managedProviderBinDir(resolveManagedProviderPrefix(options.env), platform);
  const names = platform === "win32" ? [`${name}.cmd`, `${name}.exe`, name] : [name];
  for (const candidate of names) {
    const full = path.join(binDir, candidate);
    if (exists(full)) return full;
  }
  return null;
}

/**
 * npm's CLI script inside the Node runtime the daemon runs on. The release
 * bundle keeps npm next to its Node (see daemon-bundle-node-runtime.mjs).
 */
export function resolveBundledNpmCli(
  execPath: string = process.execPath,
  exists: Exists = existsSync,
): string | null {
  const nodeDir = path.dirname(execPath);
  const candidates = [
    path.join(nodeDir, "..", "lib", "node_modules", "npm", "bin", "npm-cli.js"),
    path.join(nodeDir, "node_modules", "npm", "bin", "npm-cli.js"),
  ];
  for (const candidate of candidates) {
    if (exists(candidate)) return path.resolve(candidate);
  }
  return null;
}

/**
 * PATH with the managed bin dir first (so provider CLIs that spawn each other
 * find the managed copies) and the daemon's Node dir last (so npm shims with
 * `#!/usr/bin/env node` run on a host with no system Node).
 */
export function withManagedProviderPath(
  pathValue: string | undefined,
  options: {
    env?: NodeJS.ProcessEnv;
    /** The daemon home; defaults to the one the env names. */
    home?: string;
    platform?: NodeJS.Platform;
    execPath?: string;
    delimiter?: string;
  } = {},
): string {
  const platform = options.platform ?? process.platform;
  const delimiter = options.delimiter ?? path.delimiter;
  const binDir = managedProviderBinDir(
    resolveManagedProviderPrefix(options.env, options.home),
    platform,
  );
  const nodeDir = path.dirname(options.execPath ?? process.execPath);
  const entries = (pathValue ?? "").split(delimiter).filter((entry) => entry.length > 0);
  const rest = entries.filter((entry) => entry !== binDir);
  const result = [binDir, ...rest];
  if (!rest.includes(nodeDir)) result.push(nodeDir);
  return result.join(delimiter);
}

/**
 * Apply withManagedProviderPath to an env in place. Idempotent; every daemon
 * host runs it at start (createFroggDaemon, and the daemon worker for the
 * gateway daemon, which does not go through createFroggDaemon).
 */
export function installManagedProviderPath(
  env: NodeJS.ProcessEnv = process.env,
  options: { home?: string; platform?: NodeJS.Platform } = {},
): void {
  const key = pathEnvKey(env, options.platform);
  env[key] = withManagedProviderPath(env[key], {
    env,
    ...(options.home ? { home: options.home } : {}),
    ...(options.platform ? { platform: options.platform } : {}),
  });
}

/** The env overlay entry that sets PATH for a child, under the key the base env already uses. */
export function managedProviderPathOverlay(
  baseEnv: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform,
): Record<string, string> {
  const key = pathEnvKey(baseEnv, platform);
  return { [key]: withManagedProviderPath(baseEnv[key], { env: baseEnv, platform }) };
}

import { existsSync } from "node:fs";
import path from "node:path";

import { brand } from "@frogg/branding";
import { brandEnv } from "@frogg/branding/identity";

import { withBrandEnvAliases } from "../frogg-env.js";

/**
 * Env that makes the CLI reachable from an agent's shell: its directory first on
 * PATH and `<PREFIX>_CLI` set to the resolved launcher. The CLI path comes from
 * `<PREFIX>_CLI` on the daemon (the desktop app sets it); a path that does not exist
 * is an error, not something to skip. Returns null when the daemon was not told
 * where the CLI is, e.g. a standalone install started from the CLI itself.
 */
export function resolveAgentCliEnv(
  agentEnv: Record<string, string>,
  daemonEnv: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform,
): Record<string, string> | null {
  const cliPath = brandEnv(brand, daemonEnv, "CLI");
  if (!cliPath) return null;
  if (!existsSync(cliPath)) {
    throw new Error(`${brand.envPrefix}_CLI is set to ${cliPath}, which does not exist`);
  }
  const pathKey =
    Object.keys(agentEnv).find((key) => key.toUpperCase() === "PATH") ??
    Object.keys(daemonEnv).find((key) => key.toUpperCase() === "PATH") ??
    "PATH";
  const existing = agentEnv[pathKey] ?? daemonEnv[pathKey] ?? "";
  const cliDir = path.dirname(cliPath);
  const delimiter = platform === "win32" ? ";" : ":";
  const entries = existing.split(delimiter).filter(Boolean);
  const merged = entries[0] === cliDir ? existing : [cliDir, ...entries].join(delimiter);
  return withBrandEnvAliases({ FROGG_CLI: cliPath, [pathKey]: merged });
}

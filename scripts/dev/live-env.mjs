import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";

// Variables a daemon sets for its agents, or reads to find the daemon it belongs to. Launched
// from inside an agent, dev:live inherits them; passed on, they make its test agents act as the
// caller and talk to the caller's daemon.
const CALLER_SUFFIXES = [
  "AGENT_ID",
  "AGENT_CWD",
  "SESSION_ID",
  "WORKSPACE_ID",
  "TERMINAL_ID",
  "TERMINAL_ACTIVITY_URL",
  "ACTIVITY_TOKEN",
  "LISTEN",
  "URL",
  "HOST",
  "PORT",
  "PASSWORD",
  "SERVER_ID",
  "CLI",
  "HOOK_CLI",
  "CLI_PACKAGE",
  "MCP_SERVER_NAME",
  "WORKTREE_PATH",
  "WORKTREE_PORT",
  "BRANCH_NAME",
  "SOURCE_CHECKOUT_PATH",
  "ROOT_PATH",
  "SUPERVISED",
  "DESKTOP_MANAGED",
];

function collectEnvPrefixes(value, into) {
  if (Array.isArray(value)) {
    for (const item of value) collectEnvPrefixes(item, into);
  } else if (value && typeof value === "object") {
    for (const [key, item] of Object.entries(value)) {
      if (key === "envPrefix" && typeof item === "string") into.add(item);
      else collectEnvPrefixes(item, into);
    }
  }
}

/** Every env prefix a brand in this checkout can run under, beta channels included. */
export function brandEnvPrefixes(root) {
  const prefixes = new Set(["FROGG"]);
  const brandsDir = path.join(root, "brands");
  for (const entry of readdirSync(brandsDir, { withFileTypes: true })) {
    if (!entry.isDirectory()) continue;
    try {
      collectEnvPrefixes(
        JSON.parse(readFileSync(path.join(brandsDir, entry.name, "brand.json"), "utf8")),
        prefixes,
      );
    } catch {
      continue;
    }
  }
  const stable = [...prefixes];
  return [...new Set([...stable, ...stable.map((prefix) => `${prefix}_BETA`)])];
}

/** The caller's env with its agent and daemon variables removed for every given prefix. */
export function withoutCallerAgentEnv(env, prefixes) {
  const names = new Set(
    prefixes.flatMap((prefix) => CALLER_SUFFIXES.map((suffix) => `${prefix}_${suffix}`)),
  );
  return Object.fromEntries(Object.entries(env).filter(([key]) => !names.has(key)));
}

/** The CLI launcher of this checkout, which a dev daemon hands to its agents. */
export function checkoutCli(root) {
  return path.join(root, "apps/cli/bin/frogg");
}

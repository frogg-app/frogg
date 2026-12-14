import { brand } from "@frogg/branding";

const FROGG_NODE_ENV = "FROGG_NODE_ENV";
const ELECTRON_RUN_AS_NODE = "ELECTRON_RUN_AS_NODE";

const RUNTIME_CONTROL_SUFFIXES = ["NODE_ENV", "DESKTOP_MANAGED", "SUPERVISED"];

// The branded spelling (`<PREFIX>_NODE_ENV`, which the bundle launcher exports) is runtime control
// too: normalisation copies it to the internal name but leaves the original in place.
const RUNTIME_CONTROL_ENV_KEYS = Array.from(
  new Set([
    ...RUNTIME_CONTROL_SUFFIXES.map((suffix) => `FROGG_${suffix}`),
    ...RUNTIME_CONTROL_SUFFIXES.map((suffix) => `${brand.envPrefix.replace(/_+$/, "")}_${suffix}`),
    ELECTRON_RUN_AS_NODE,
    "ELECTRON_NO_ATTACH_CONSOLE",
    "ESBUILD_BINARY_PATH",
  ]),
);

export type FroggNodeEnv = "development" | "production" | "test";
export type ProcessEnvRecord = Record<string, string | undefined>;
export type ExternalProcessEnv = NodeJS.ProcessEnv & Record<string, string>;

function buildInternalProcessEnv<T extends ProcessEnvRecord>(baseEnv: T): T {
  return { ...baseEnv };
}

/**
 * A branded daemon (frogg beta, a fork) maps its own `<PREFIX>_*` settings onto the internal
 * `FROGG_*` names at startup. Those internal copies describe this install, so a command it
 * launches must not inherit them: stock `frogg` run from a frogg beta agent's shell would read
 * frogg beta's FROGG_HOME and talk to the wrong daemon. The `<PREFIX>_*` originals stay, so this
 * product's own CLI still finds its settings. Values a caller passes as an overlay are kept.
 */
export function withoutInternalBrandEnv(
  baseEnv: ProcessEnvRecord,
  envPrefix: string = brand.envPrefix,
): ProcessEnvRecord {
  const prefix = envPrefix.replace(/_+$/, "");
  if (!prefix || prefix === "FROGG") return baseEnv;
  const marker = `${prefix}_`;
  const result: ProcessEnvRecord = {};
  for (const [key, value] of Object.entries(baseEnv)) {
    if (key.startsWith("FROGG_") && !key.startsWith(marker)) continue;
    result[key] = value;
  }
  return result;
}

/**
 * Variables the daemon hands to user processes (workspace scripts, terminals, agents, hooks) are
 * published under the brand's own prefix, so a branded install offers `<PREFIX>_WORKTREE_PORT`
 * and friends. The `FROGG_*` spelling stays alongside for scripts written against stock Frogg.
 * Under the stock brand the two names are the same and the input is returned unchanged.
 */
export function withBrandEnvAliases<T extends Record<string, string>>(
  env: T,
  envPrefix: string = brand.envPrefix,
): T {
  const prefix = envPrefix.replace(/_+$/, "");
  if (!prefix || prefix === "FROGG") return env;
  const result: Record<string, string> = { ...env };
  for (const [key, value] of Object.entries(env)) {
    if (key.startsWith("FROGG_")) result[`${prefix}_${key.slice("FROGG_".length)}`] = value;
  }
  return result as T;
}

function buildExternalProcessEnv(
  baseEnv: ProcessEnvRecord,
  overlays: ProcessEnvRecord[],
  options: { dropInternalBrandEnv?: boolean } = {},
): ExternalProcessEnv {
  const base = options.dropInternalBrandEnv ? withoutInternalBrandEnv(baseEnv) : baseEnv;
  const sanitized = Object.assign({}, base, ...overlays);
  for (const key of RUNTIME_CONTROL_ENV_KEYS) {
    delete sanitized[key];
  }
  for (const [key, value] of Object.entries(sanitized)) {
    if (value === undefined) {
      delete sanitized[key];
    }
  }
  return sanitized as ExternalProcessEnv;
}

export function createFroggInternalEnv(baseEnv: NodeJS.ProcessEnv): NodeJS.ProcessEnv {
  return buildInternalProcessEnv(baseEnv);
}

export function createExternalProcessEnv(
  baseEnv: ProcessEnvRecord,
  ...overlays: ProcessEnvRecord[]
): ExternalProcessEnv {
  return buildExternalProcessEnv(baseEnv, overlays, { dropInternalBrandEnv: true });
}

export function createExternalCommandProcessEnv(
  _command: string,
  baseEnv: ProcessEnvRecord,
  ...overlays: ProcessEnvRecord[]
): ExternalProcessEnv {
  // Deprecated command parameter: retained while callers migrate to createExternalProcessEnv.
  return buildExternalProcessEnv(baseEnv, overlays, { dropInternalBrandEnv: true });
}

export function buildSelfNodeCommand(
  args: string[],
  envOverlay?: ProcessEnvRecord,
): {
  command: string;
  args: string[];
  env: ExternalProcessEnv;
} {
  const env = buildExternalProcessEnv(process.env, []);
  Object.assign(env, { [ELECTRON_RUN_AS_NODE]: "1" }, envOverlay);
  for (const [key, value] of Object.entries(env)) {
    if (value === undefined) {
      delete env[key];
    }
  }
  return {
    command: process.execPath,
    args,
    env,
  };
}

export function resolveFroggNodeEnv(env: NodeJS.ProcessEnv): FroggNodeEnv | undefined {
  const value = env[FROGG_NODE_ENV];
  return value === "development" || value === "production" || value === "test" ? value : undefined;
}

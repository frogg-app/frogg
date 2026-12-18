import { existsSync } from "node:fs";
import path from "node:path";

/**
 * The Rust daemon (`apps/daemon-rs`, binary `frogg-daemond`). It owns the public listener,
 * answers what it serves natively, supervises the Node worker on a private loopback port and
 * forwards everything else to it.
 *
 * The binary decides whether the worker runs: on the Frogg Next line it starts none (pure Rust;
 * `<PREFIX>_RS_LEGACY_WORKER=1` or config.json `daemon.legacyWorker: true` brings it back), but
 * the built worker tree is still required, for the speech and plugin sidecars it holds (and the worker itself as rollback).
 *
 * Default on the Frogg Next daemon line (`brand.daemonLine === "next"`) on Linux, macOS and
 * Windows; `<PREFIX>_RS_FRONT=0` falls back to the Node supervisor. Opt-in with
 * `<PREFIX>_RS_FRONT=1` on the stable line. See docs/plans/rust-rebuild.md.
 */
export const RUST_FRONT_BINARY = "frogg-daemond";

export interface DaemonLaunchCommand {
  command: string;
  args: string[];
}

export interface RustFrontInput {
  env: NodeJS.ProcessEnv;
  envPrefix: string;
  /** `packages/server/dist/scripts/supervisor-entrypoint.js` (or the .ts in dev). */
  runnerEntry: string;
  workerArgs: string[];
  nodePath: string;
  /** Node flags for the worker (`--disable-warning=DEP0040` from the bundle launcher). */
  nodeArgs?: string[];
  /** On unless the env flag turns it off (the Frogg Next line). */
  defaultEnabled?: boolean;
  platform?: NodeJS.Platform;
  exists?: (file: string) => boolean;
  warn?: (message: string) => void;
}

const ON = new Set(["1", "true", "yes", "on"]);
const OFF = new Set(["0", "false", "no", "off"]);

function flag(value: string | undefined, fallback: boolean): boolean {
  const normalized = value?.trim().toLowerCase() ?? "";
  if (ON.has(normalized)) return true;
  if (OFF.has(normalized)) return false;
  return fallback;
}

export function rustFrontBinaryName(platform: NodeJS.Platform = process.platform): string {
  return platform === "win32" ? `${RUST_FRONT_BINARY}.exe` : RUST_FRONT_BINARY;
}

/** The server package root for a supervisor entry in `dist/scripts` or `scripts`. */
function serverRootOf(runnerEntry: string): string {
  const scriptsDir = path.dirname(runnerEntry);
  return path.basename(path.dirname(scriptsDir)) === "dist"
    ? path.dirname(path.dirname(scriptsDir))
    : path.dirname(scriptsDir);
}

/** The Rust front launch, or null to start the Node supervisor as usual. */
export function resolveRustFrontLaunch(input: RustFrontInput): DaemonLaunchCommand | null {
  const key = (suffix: string) => `${input.envPrefix}_${suffix}`;
  const explicit = input.env[key("RS_FRONT")];
  if (!flag(explicit, input.defaultEnabled ?? false)) return null;
  const optedIn = flag(explicit, false);
  const warn = input.warn ?? ((message: string) => process.stderr.write(`${message}\n`));
  const exists = input.exists ?? existsSync;
  const binaryName = rustFrontBinaryName(input.platform ?? process.platform);

  const serverRoot = serverRootOf(input.runnerEntry);
  const worker = path.join(serverRoot, "dist", "server", "server", "daemon-worker.js");
  const candidates = [
    input.env[key("RS_FRONT_BIN")]?.trim(),
    // Daemon bundle: <root>/daemon/packages/server -> <root>/bin.
    path.resolve(serverRoot, "../../../bin", binaryName),
    // Repository checkout: a local `cargo build --release`.
    path.resolve(serverRoot, "../../apps/daemon-rs/target/release", binaryName),
  ].filter((candidate): candidate is string => Boolean(candidate));
  const binary = candidates.find((candidate) => exists(candidate));
  if (!binary) {
    // Default-on without a binary (a checkout with no `cargo build`) starts Node quietly; an
    // explicit opt-in that cannot be honoured says so.
    if (optedIn) {
      warn(`${key("RS_FRONT")} is set but ${binaryName} was not found; starting the Node daemon.`);
    }
    return null;
  }
  if (!exists(worker)) {
    warn(`${binaryName} needs the built daemon worker (${worker}); starting the Node daemon.`);
    return null;
  }
  const nodeArgs = (input.nodeArgs ?? []).flatMap((arg) => ["--node-arg", arg]);
  return {
    command: binary,
    args: [
      "--supervise",
      "--node",
      input.nodePath,
      ...nodeArgs,
      "--worker",
      worker,
      "--",
      ...input.workerArgs,
    ],
  };
}

import { matchesBrand } from "@frogg/branding/identity";
import { brand } from "@frogg/branding";
import { spawn, type ChildProcess, type SpawnOptions } from "node:child_process";
import { closeSync, existsSync, openSync, readFileSync, unlinkSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import { loadConfig, resolveFroggHome, spawnProcess } from "@frogg/server";
import treeKill from "tree-kill";
import { stopOwnedDaemonService } from "./service/stop.js";
import { tryConnectToDaemon } from "../../utils/client.js";
import { resolveConnectableTcpHost } from "./listen-target.js";
import { resolveRustFrontLaunch, type DaemonLaunchCommand } from "./rust-front.js";

export {
  normalizeListenTargetForConnect,
  resolveConnectableTcpHost,
  resolveTcpHostFromListen,
} from "./listen-target.js";

export interface DaemonStartOptions {
  port?: string;
  listen?: string;
  home?: string;
  foreground?: boolean;
  relay?: boolean;
  relayUseTls?: boolean;
  mcp?: boolean;
  injectMcp?: boolean;
  webUi?: boolean;
  hostnames?: string;
}

export interface LocalDaemonPidInfo {
  pid: number;
  startedAt?: string;
  hostname?: string;
  uid?: number;
  listen?: string;
  desktopManaged?: boolean;
}

export interface LocalDaemonState {
  home: string;
  listen: string;
  relayEnabled: boolean;
  relayEndpoint: string;
  relayUseTls: boolean;
  relayPublicUseTls: boolean;
  logPath: string;
  pidPath: string;
  pidInfo: LocalDaemonPidInfo | null;
  running: boolean;
  stalePidFile: boolean;
}

type LocalDaemonProcessState = Pick<
  LocalDaemonState,
  "home" | "listen" | "logPath" | "pidPath" | "pidInfo" | "running" | "stalePidFile"
>;

export interface DetachedStartResult {
  pid: number | null;
  logPath: string;
}

export interface StopLocalDaemonOptions {
  stopService?: boolean;
  home?: string;
  timeoutMs?: number;
  killTimeoutMs?: number;
  force?: boolean;
}

export interface StopLocalDaemonResult {
  action: "stopped" | "not_running";
  home: string;
  pid: number | null;
  forced: boolean;
  usedLifecycleRpc: boolean;
  reason:
    | "not_running"
    | "lifecycle_shutdown_rpc"
    | "owner_pid_signal"
    | "owner_pid_sigkill"
    | "service_manager";
  message: string;
}

interface ProcessExitDetails {
  code: number | null;
  signal: NodeJS.Signals | null;
  error?: Error;
}

type DetachedStartupResult = { exitedEarly: false } | ({ exitedEarly: true } & ProcessExitDetails);

export interface DetachedDaemonProcess extends Pick<ChildProcess, "once" | "pid" | "unref"> {}

export interface ForegroundDaemonProcessResult {
  status: number | null;
  error?: Error;
}

export interface DaemonLaunchRuntime {
  resolveRunnerEntry(): string;
  resolveHome(env: NodeJS.ProcessEnv): string;
  spawnDetached(
    command: string,
    args: string[],
    options: Parameters<typeof spawnProcess>[2],
  ): DetachedDaemonProcess;
  spawnForeground(
    command: string,
    args: string[],
    options: SpawnOptions,
  ): ForegroundDaemonProcessResult | Promise<ForegroundDaemonProcessResult>;
  /** False disables the Node-fallback sd_notify relay (tests). */
  systemdNotify?: boolean;
}

const FORWARDED_SIGNALS: NodeJS.Signals[] = ["SIGTERM", "SIGINT", "SIGHUP"];
const SIGNAL_EXIT_STATUS: Record<string, number> = {
  SIGINT: 130,
  SIGTERM: 143,
};

/**
 * Runs the supervisor in the foreground and stays alive until it exits.
 *
 * Service managers stop us by signalling this process only (systemd
 * `KillMode=mixed`, launchd). A blocking `spawnSync` let the default signal
 * handler kill us at once, so systemd immediately SIGKILLed the supervisor,
 * worker and agents with no graceful shutdown, and the next start raced the
 * dying worker for the port. Forward the stop signal and wait instead.
 */
export function spawnForegroundForwardingSignals(
  command: string,
  args: string[],
  options: SpawnOptions,
  target: Pick<NodeJS.Process, "on" | "off" | "platform"> = process,
): Promise<ForegroundDaemonProcessResult> {
  return new Promise((resolve) => {
    let child: ChildProcess;
    try {
      child = spawn(command, args, options);
    } catch (error) {
      resolve({
        status: null,
        error: error instanceof Error ? error : new Error(String(error)),
      });
      return;
    }
    const handlers = new Map<NodeJS.Signals, () => void>();
    for (const signal of FORWARDED_SIGNALS) {
      if (target.platform === "win32" && signal !== "SIGINT") continue;
      const handler = () => {
        // On Windows `kill` is TerminateProcess; the console already delivers
        // Ctrl+C to the child, so only keep this process alive until it exits.
        if (target.platform === "win32") return;
        if (child.exitCode === null && child.signalCode === null) child.kill(signal);
      };
      handlers.set(signal, handler);
      target.on(signal, handler);
    }
    const cleanup = () => {
      for (const [signal, handler] of handlers) target.off(signal, handler);
    };
    child.once("error", (error) => {
      cleanup();
      resolve({ status: null, error });
    });
    child.once("exit", (code, signal) => {
      cleanup();
      resolve({ status: code ?? SIGNAL_EXIT_STATUS[signal ?? ""] ?? 1 });
    });
  });
}

const DETACHED_STARTUP_GRACE_MS = 1200;
const PID_POLL_INTERVAL_MS = 100;
const DAEMON_LOG_FILENAME = "daemon.log";
const DAEMON_STARTUP_ERR_FILENAME = "daemon-startup.err";
const DAEMON_PID_FILENAME = "frogg.pid";

export const DEFAULT_STOP_TIMEOUT_MS = 15_000;
export const DEFAULT_KILL_TIMEOUT_MS = 3_000;

const require = createRequire(import.meta.url);

const defaultDaemonLaunchRuntime: DaemonLaunchRuntime = {
  resolveRunnerEntry: resolveDaemonRunnerEntry,
  resolveHome: resolveFroggHome,
  spawnDetached: spawnProcess,
  spawnForeground: spawnForegroundForwardingSignals,
};

const startupReady = (): DetachedStartupResult => ({ exitedEarly: false });

const startupExited = (details: ProcessExitDetails): DetachedStartupResult => ({
  exitedEarly: true,
  ...details,
});

function envWithHome(home?: string): NodeJS.ProcessEnv {
  if (!home) {
    return process.env;
  }

  // An explicit --home overrides the inherited home setting.
  return { ...process.env, [`${brand.envPrefix}_HOME`]: home };
}

function buildRunnerArgs(options: DaemonStartOptions): string[] {
  const args: string[] = [];
  if (options.relay === true) {
    args.push("--relay");
  }
  if (options.relay === false) {
    args.push("--no-relay");
  }
  if (options.relayUseTls === true) {
    args.push("--relay-use-tls");
  }

  if (options.mcp === false) {
    args.push("--no-mcp");
  }
  if (options.injectMcp === false) {
    args.push("--no-inject-mcp");
  }
  if (options.webUi === true) {
    args.push("--web-ui");
  }
  if (options.webUi === false) {
    args.push("--no-web-ui");
  }

  return args;
}

/**
 * The daemon we are about to spawn runs `normalizeBrandEnvironment` before it
 * reads any config: that maps `<PREFIX>_*` onto the internal `FROGG_*` names
 * and then *deletes every `FROGG_*` key*, because a branded build deliberately
 * stops accepting the upstream namespace. So an override written here as
 * `FROGG_LISTEN` is discarded before `resolveListenAddress` ever sees it, and
 * the flag that set it is silently ignored — `<brand> daemon start --port 6798`
 * comes up on 9999. Every override has to go out under the brand's own prefix,
 * which is why `_HOME` was always correct and the rest were not.
 */
function buildChildEnv(options: DaemonStartOptions): NodeJS.ProcessEnv {
  const childEnv: NodeJS.ProcessEnv = { ...process.env };
  const brandEnvKey = (suffix: string) => `${brand.envPrefix}_${suffix}`;
  if (options.home) {
    childEnv[brandEnvKey("HOME")] = options.home;
  }
  if (options.listen) {
    childEnv[brandEnvKey("LISTEN")] = options.listen;
  } else if (options.port) {
    // Keep the brand's bind host; --port changes the port, not the exposure.
    childEnv[brandEnvKey("LISTEN")] = `${brand.daemon.bindHost}:${options.port}`;
  }
  if (options.hostnames) {
    childEnv[brandEnvKey("HOSTNAMES")] = options.hostnames;
  }
  if (options.relayUseTls === true) {
    childEnv[brandEnvKey("RELAY_USE_TLS")] = "true";
  }
  if (options.webUi === true) {
    childEnv[brandEnvKey("WEB_UI_ENABLED")] = "true";
  }
  if (options.webUi === false) {
    childEnv[brandEnvKey("WEB_UI_ENABLED")] = "false";
  }
  return childEnv;
}

/**
 * The Rust daemon (default on the Frogg Next line, opt-in on stable with `<PREFIX>_RS_FRONT=1`),
 * or the Node supervisor.
 */
function resolveLaunchCommand(
  runnerEntry: string,
  options: DaemonStartOptions,
  env: NodeJS.ProcessEnv,
): DaemonLaunchCommand {
  const workerArgs = buildRunnerArgs(options);
  return (
    resolveRustFrontLaunch({
      env,
      envPrefix: brand.envPrefix,
      runnerEntry,
      workerArgs,
      nodePath: process.execPath,
      nodeArgs: process.execArgv.filter((arg) => arg.startsWith("--disable-warning")),
      defaultEnabled: brand.daemonLine === "next",
    }) ?? {
      command: process.execPath,
      args: [...process.execArgv, runnerEntry, ...workerArgs],
    }
  );
}

function resolveServerRunnerFromDir(currentDir: string): string | null {
  const packageJsonPath = path.join(currentDir, "package.json");
  if (!existsSync(packageJsonPath)) return null;
  try {
    const packageJson = JSON.parse(readFileSync(packageJsonPath, "utf-8")) as {
      name?: string;
    };
    if (packageJson.name !== "@frogg/server") return null;
    const distRunner = path.join(currentDir, "dist", "scripts", "supervisor-entrypoint.js");
    if (existsSync(distRunner)) {
      return distRunner;
    }
    return path.join(currentDir, "scripts", "supervisor-entrypoint.ts");
  } catch {
    return null;
  }
}

function resolveDaemonRunnerEntry(): string {
  const serverExportPath = require.resolve("@frogg/server");
  let currentDir = path.dirname(serverExportPath);

  while (true) {
    const entry = resolveServerRunnerFromDir(currentDir);
    if (entry) {
      return entry;
    }

    const parentDir = path.dirname(currentDir);
    if (parentDir === currentDir) {
      break;
    }
    currentDir = parentDir;
  }

  throw new Error("Unable to resolve @frogg/server package root for daemon runner");
}

function pidFilePath(froggHome: string): string {
  return path.join(froggHome, DAEMON_PID_FILENAME);
}

function resolveListenField(listen: unknown, sockPath: unknown): string | undefined {
  if (typeof listen === "string") return listen;
  if (typeof sockPath === "string") return sockPath;
  return undefined;
}

function resolveStopMessage(
  forced: boolean,
  lifecycleRequested: boolean,
  fallbackMessage: string | null | undefined,
): string {
  if (forced) return "Daemon owner process was force-stopped";
  if (lifecycleRequested) return "Daemon stopped gracefully";
  return fallbackMessage ?? "Daemon stopped via owner PID signal";
}

function resolveStopReason(
  forced: boolean,
  lifecycleRequested: boolean,
): StopLocalDaemonResult["reason"] {
  if (forced) return "owner_pid_sigkill";
  if (lifecycleRequested) return "lifecycle_shutdown_rpc";
  return "owner_pid_signal";
}

class ForeignDaemonError extends Error {
  constructor() {
    super(
      `Refusing to manage another product with ${brand.name}. Check the state directory and daemon port.`,
    );
  }
}

function readPidFile(pidPath: string): LocalDaemonPidInfo | null {
  try {
    const parsed = JSON.parse(readFileSync(pidPath, "utf-8")) as Record<string, unknown>;
    const pidValue = parsed.pid;
    if (typeof pidValue !== "number" || !Number.isInteger(pidValue) || pidValue <= 0) {
      return null;
    }

    if (!matchesBrand(brand, parsed.brand)) throw new ForeignDaemonError();
    return {
      pid: pidValue,
      startedAt: typeof parsed.startedAt === "string" ? parsed.startedAt : undefined,
      hostname: typeof parsed.hostname === "string" ? parsed.hostname : undefined,
      uid: typeof parsed.uid === "number" ? parsed.uid : undefined,
      listen: resolveListenField(parsed.listen, parsed.sockPath),
      desktopManaged: parsed.desktopManaged === true ? true : undefined,
    };
  } catch (error) {
    if (error instanceof ForeignDaemonError) throw error;
    return null;
  }
}

function tailFile(filePath: string, lines = 30): string | null {
  try {
    const content = readFileSync(filePath, "utf-8");
    return content.split("\n").filter(Boolean).slice(-lines).join("\n");
  } catch {
    return null;
  }
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, ms);
  });
}

function readNodeErrnoCode(error: unknown): string | undefined {
  if (typeof error !== "object" || error === null || !("code" in error)) {
    return undefined;
  }

  return typeof error.code === "string" ? error.code : undefined;
}

function isProcessRunning(pid: number): boolean {
  try {
    process.kill(pid, 0);
    return true;
  } catch (err) {
    const code = readNodeErrnoCode(err);
    if (code === "EPERM") {
      return true;
    }
    return false;
  }
}

function signalProcess(pid: number, signal: NodeJS.Signals): boolean {
  try {
    process.kill(pid, signal);
    return true;
  } catch (err) {
    const code = readNodeErrnoCode(err);
    if (code === "ESRCH") {
      return false;
    }
    throw err;
  }
}

function signalProcessSafely(pid: number, signal: NodeJS.Signals): boolean {
  if (!Number.isInteger(pid) || pid <= 1 || pid === process.pid) {
    return false;
  }

  try {
    return signalProcess(pid, signal);
  } catch (err) {
    const code = readNodeErrnoCode(err);
    if (code === "EPERM") {
      return true;
    }
    throw err;
  }
}

async function signalProcessTreeSafely(pid: number, signal: NodeJS.Signals): Promise<boolean> {
  if (!Number.isInteger(pid) || pid <= 1 || pid === process.pid) {
    return false;
  }

  return new Promise((resolve, reject) => {
    treeKill(pid, signal, (err) => {
      if (!err) {
        resolve(true);
        return;
      }

      const code = readNodeErrnoCode(err);
      if (code === "ESRCH") {
        resolve(false);
        return;
      }
      if (code === "EPERM") {
        resolve(true);
        return;
      }
      reject(err);
    });
  });
}

async function signalProcessTreeOrOwnerSafely(
  pid: number,
  signal: NodeJS.Signals,
  home: string,
): Promise<boolean> {
  // Tree-kill follows detached descendants on Windows (taskkill /T). A retained
  // or ambiguous execution descriptor must never authorize killing that tree.
  if (
    process.env.FROGG_EXECUTION_SERVICE === "1" ||
    existsSync(path.join(home, "execution-service"))
  ) {
    return signalProcessSafely(pid, signal);
  }
  try {
    return await signalProcessTreeSafely(pid, signal);
  } catch {
    return signalProcessSafely(pid, signal);
  }
}

async function waitForPidExit(pid: number, timeoutMs: number): Promise<boolean> {
  const deadline = Date.now() + timeoutMs;
  async function poll(): Promise<boolean> {
    if (!isProcessRunning(pid)) return true;
    if (Date.now() >= deadline) return !isProcessRunning(pid);
    await sleep(PID_POLL_INTERVAL_MS);
    return poll();
  }
  return poll();
}

async function waitForDaemonUnreachable(
  state: LocalDaemonProcessState,
  timeoutMs: number,
): Promise<boolean> {
  const host = resolveConnectableTcpHost(state.listen);
  if (!host) {
    return true;
  }

  const reachableHost = host;
  const deadline = Date.now() + timeoutMs;
  async function poll(): Promise<boolean> {
    const client = await tryConnectToDaemon({
      host: reachableHost,
      timeout: 500,
    });
    if (!client) {
      return true;
    }
    await client.close().catch(() => undefined);
    if (Date.now() >= deadline) {
      const finalClient = await tryConnectToDaemon({
        host: reachableHost,
        timeout: PID_POLL_INTERVAL_MS,
      });
      if (!finalClient) {
        return true;
      }
      await finalClient.close().catch(() => undefined);
      return false;
    }
    await sleep(PID_POLL_INTERVAL_MS);
    return poll();
  }

  return poll();
}

function removeStalePidFile(state: LocalDaemonProcessState): void {
  if (!state.stalePidFile) {
    return;
  }

  try {
    unlinkSync(state.pidPath);
  } catch {
    // Best-effort cleanup only. The successful lifecycle stop is authoritative.
  }
}

function createNotRunningStopResult(
  state: LocalDaemonProcessState,
  pid: number | null,
  message: string,
): StopLocalDaemonResult {
  return {
    action: "not_running",
    home: state.home,
    pid,
    forced: false,
    usedLifecycleRpc: false,
    reason: "not_running",
    message,
  };
}

function createStopTimeoutError(
  state: LocalDaemonProcessState,
  pid: number | null,
  timeoutMs: number,
): Error {
  if (!state.running) {
    const host = resolveConnectableTcpHost(state.listen);
    return new Error(
      `Timed out waiting for daemon${
        host ? ` at ${host}` : ""
      } to stop after ${Math.ceil(timeoutMs / 1000)}s`,
    );
  }
  return new Error(
    `Timed out waiting for daemon PID ${pid} to stop after ${Math.ceil(timeoutMs / 1000)}s`,
  );
}

async function signalDaemonOwnerForStop(
  state: LocalDaemonProcessState,
  pid: number | null,
): Promise<StopLocalDaemonResult | null> {
  if (pid === null) {
    return createNotRunningStopResult(state, null, "Daemon is not running");
  }

  const signaled = await signalProcessTreeOrOwnerSafely(pid, "SIGTERM", state.home);
  if (signaled) {
    return null;
  }

  return createNotRunningStopResult(state, pid, "Daemon process was already stopped");
}

async function waitForStopAfterRequest(args: {
  state: LocalDaemonProcessState;
  pid: number | null;
  timeoutMs: number;
  killTimeoutMs: number;
  force?: boolean;
}): Promise<{ stopped: boolean; forced: boolean }> {
  const { state, pid, timeoutMs, killTimeoutMs, force } = args;
  let stopped =
    state.running && pid !== null
      ? await waitForPidExit(pid, timeoutMs)
      : await waitForDaemonUnreachable(state, timeoutMs);

  if (!stopped && force && state.running && pid !== null) {
    await signalProcessTreeOrOwnerSafely(pid, "SIGKILL", state.home);
    stopped = await waitForPidExit(pid, killTimeoutMs);
    return { stopped, forced: true };
  }

  return { stopped, forced: false };
}

type LifecycleShutdownAttempt = { requested: true } | { requested: false; reason: string };

function getErrorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function resolveLocalFroggHome(home?: string): string {
  return resolveFroggHome(envWithHome(home));
}

export function resolveLocalDaemonState(options: { home?: string } = {}): LocalDaemonState {
  const env: NodeJS.ProcessEnv = {
    ...envWithHome(options.home),
    // Status should reflect local persisted config + pid file, not inherited daemon env overrides.
    // This is CLI-side defensive scrubbing; the daemon RPC is authoritative when available.
    FROGG_LISTEN: undefined,
    FROGG_HOSTNAMES: undefined,
    FROGG_ALLOWED_HOSTS: undefined,
    FROGG_RELAY_ENABLED: undefined,
    FROGG_RELAY_ENDPOINT: undefined,
    FROGG_RELAY_PUBLIC_ENDPOINT: undefined,
    FROGG_RELAY_USE_TLS: undefined,
    FROGG_RELAY_PUBLIC_USE_TLS: undefined,
  };
  const home = resolveFroggHome(env);
  const config = loadConfig(home, { env });
  const state = resolveLocalDaemonProcessState(home);

  return {
    ...state,
    listen: state.pidInfo?.listen ?? config.listen,
    relayEnabled: config.relayEnabled ?? true,
    relayEndpoint: config.relayPublicEndpoint ?? config.relayEndpoint ?? "",
    relayUseTls: config.relayUseTls ?? false,
    relayPublicUseTls: config.relayPublicUseTls ?? config.relayUseTls ?? false,
  };
}

type LocalDaemonDiagnosticState =
  | (LocalDaemonState & { configError: null })
  | (LocalDaemonProcessState & { configError: string });

export function resolveLocalDaemonDiagnosticState(
  options: { home?: string } = {},
): LocalDaemonDiagnosticState {
  const state = resolveLocalDaemonProcessState(resolveLocalFroggHome(options.home));
  try {
    return { ...resolveLocalDaemonState(options), configError: null };
  } catch (error) {
    if (error instanceof ForeignDaemonError) throw error;
    return { ...state, configError: getErrorMessage(error) };
  }
}

function resolveLocalDaemonProcessState(home: string): LocalDaemonProcessState {
  const pidPath = pidFilePath(home);
  const pidInfo = existsSync(pidPath) ? readPidFile(pidPath) : null;
  const running = pidInfo ? isProcessRunning(pidInfo.pid) : false;
  return {
    home,
    // Shutdown targets the recorded owner, even when startup config is invalid.
    // No PID listen target means signal the owner; never probe a default port.
    listen: pidInfo?.listen ?? "",
    logPath: path.join(home, DAEMON_LOG_FILENAME),
    pidPath,
    pidInfo,
    running,
    stalePidFile: Boolean(pidInfo) && !running,
  };
}

export function tailDaemonLog(home?: string, lines = 30): string | null {
  const logPath = path.join(resolveLocalFroggHome(home), DAEMON_LOG_FILENAME);
  return tailFile(logPath, lines);
}

export async function startLocalDaemonDetached(
  options: DaemonStartOptions,
  runtime: DaemonLaunchRuntime = defaultDaemonLaunchRuntime,
): Promise<DetachedStartResult> {
  if (options.listen && options.port) {
    throw new Error("Cannot use --listen and --port together");
  }

  const daemonRunnerEntry = runtime.resolveRunnerEntry();
  const childEnv = buildChildEnv(options);

  const froggHome = runtime.resolveHome(childEnv);
  const logPath = path.join(froggHome, DAEMON_LOG_FILENAME);
  // Startup failures (a held PID lock, bad config) go to stderr before the daemon log opens,
  // so capture it: daemon.log alone would show the last healthy run's output.
  const startupErrPath = path.join(froggHome, DAEMON_STARTUP_ERR_FILENAME);
  let startupErrFd: number | null = null;
  try {
    startupErrFd = openSync(startupErrPath, "w");
  } catch {
    startupErrFd = null;
  }
  const launch = resolveLaunchCommand(daemonRunnerEntry, options, childEnv);
  const child = runtime.spawnDetached(launch.command, launch.args, {
    detached: true,
    envMode: "internal",
    env: childEnv,
    stdio: ["ignore", "ignore", startupErrFd ?? "ignore"],
  });
  if (startupErrFd !== null) closeSync(startupErrFd);

  child.unref();

  const startup = await new Promise<DetachedStartupResult>((resolve) => {
    let settled = false;

    const finish = (value: DetachedStartupResult) => {
      if (settled) return;
      settled = true;
      resolve(value);
    };

    const timer = setTimeout(() => finish(startupReady()), DETACHED_STARTUP_GRACE_MS);

    child.once("error", (error) => {
      clearTimeout(timer);
      finish(startupExited({ code: null, signal: null, error }));
    });

    child.once("exit", (code, signal) => {
      clearTimeout(timer);
      finish(startupExited({ code, signal }));
    });
  });

  if (startup.exitedEarly) {
    const reason = startup.error
      ? startup.error.message
      : `exit code ${startup.code ?? "unknown"}${startup.signal ? ` (${startup.signal})` : ""}`;
    const startupErrors = tailFile(startupErrPath);
    const recentLogs = tailFile(logPath);
    throw new Error(
      [
        `Daemon failed to start in background (${reason}).`,
        startupErrors ? `Startup errors:\n${startupErrors}` : null,
        recentLogs ? `Recent daemon logs:\n${recentLogs}` : null,
      ]
        .filter(Boolean)
        .join("\n\n"),
    );
  }

  return {
    pid: child.pid ?? null,
    logPath,
  };
}

export async function startLocalDaemonForeground(
  options: DaemonStartOptions,
  runtime: DaemonLaunchRuntime = defaultDaemonLaunchRuntime,
): Promise<number> {
  if (options.listen && options.port) {
    throw new Error("Cannot use --listen and --port together");
  }

  const daemonRunnerEntry = runtime.resolveRunnerEntry();
  const childEnv = buildChildEnv(options);
  const launch = resolveLaunchCommand(daemonRunnerEntry, options, childEnv);
  // systemd Type=notify: the Rust daemon sends READY/WATCHDOG itself. The Node supervisor
  // cannot, so this process does it on the daemon's behalf, probing it for each heartbeat.
  const nodeSupervisor = launch.command === process.execPath;
  let stopNotify = () => {};
  let env = childEnv;
  if (nodeSupervisor && runtime.systemdNotify !== false) {
    const sd = await import("./sd-notify.js");
    if (sd.systemdNotifyEnabled(childEnv)) {
      env = sd.stripNotifyEnv(childEnv);
      stopNotify = sd.startSystemdNotify(sd.defaultSdNotifyDeps(options.home));
    }
  }
  const result = await Promise.resolve(
    runtime.spawnForeground(launch.command, launch.args, { env, stdio: "inherit" }),
  ).finally(() => stopNotify());
  if (!nodeSupervisor && runtime.systemdNotify !== false) {
    const sd = await import("./sd-notify.js");
    await sd.reclaimMainPid(childEnv);
  }

  if (result.error) {
    throw result.error;
  }

  return result.status ?? 1;
}

async function requestLifecycleShutdown(
  state: LocalDaemonProcessState,
  timeoutMs: number,
): Promise<LifecycleShutdownAttempt> {
  const host = resolveConnectableTcpHost(state.listen);
  if (!host) {
    return {
      requested: false,
      reason: "daemon listen target is not TCP, falling back to owner PID signal",
    };
  }

  const deadline = Date.now() + timeoutMs;
  const remainingTimeoutMs = () => Math.max(1, deadline - Date.now());
  const client = await tryConnectToDaemon({
    host,
    timeout: Math.min(remainingTimeoutMs(), 5000),
  });
  if (!client) {
    return {
      requested: false,
      reason: `daemon websocket at ${host} is not reachable, falling back to owner PID signal`,
    };
  }

  if (!matchesBrand(brand, client.getLastServerInfoMessage()?.brand)) {
    await client.close().catch(() => undefined);
    throw new ForeignDaemonError();
  }
  try {
    await client.shutdownServer({
      timeout: Math.min(remainingTimeoutMs(), 5000),
    });
    return { requested: true };
  } catch (error) {
    return {
      requested: false,
      reason: `daemon lifecycle shutdown request failed (${getErrorMessage(
        error,
      )}), falling back to owner PID signal`,
    };
  } finally {
    await client.close().catch(() => undefined);
  }
}

export async function stopLocalDaemon(
  options: StopLocalDaemonOptions = {},
): Promise<StopLocalDaemonResult> {
  const timeoutMs = options.timeoutMs ?? DEFAULT_STOP_TIMEOUT_MS;
  const killTimeoutMs = options.killTimeoutMs ?? DEFAULT_KILL_TIMEOUT_MS;
  const state = resolveLocalDaemonProcessState(resolveLocalFroggHome(options.home));
  const deadline = Date.now() + timeoutMs;
  const remainingTimeoutMs = () => Math.max(1, deadline - Date.now());

  if (!state.pidInfo) {
    return createNotRunningStopResult(state, null, "Daemon is not running");
  }

  const serviceStop =
    state.running && options.stopService
      ? stopOwnedDaemonService({
          pid: state.pidInfo.pid,
          preserveExecution:
            process.env.FROGG_EXECUTION_SERVICE === "1" ||
            existsSync(path.join(state.home, "execution-service")),
        })
      : false;
  if (serviceStop === true) {
    if (!(await waitForPidExit(state.pidInfo.pid, remainingTimeoutMs()))) {
      throw createStopTimeoutError(state, state.pidInfo.pid, timeoutMs);
    }
    return {
      action: "stopped",
      home: state.home,
      pid: state.pidInfo.pid,
      forced: false,
      usedLifecycleRpc: false,
      reason: "service_manager",
      message: "Daemon service stopped",
    };
  }

  const shutdownAttempt = await requestLifecycleShutdown(state, remainingTimeoutMs());
  const lifecycleRequested = shutdownAttempt.requested;
  if (!state.running && !lifecycleRequested) {
    return createNotRunningStopResult(
      state,
      state.pidInfo.pid,
      `Daemon is not running (stale PID file for ${state.pidInfo.pid})`,
    );
  }

  const pid = state.pidInfo.pid;
  const fallbackMessage = shutdownAttempt.requested ? null : shutdownAttempt.reason;
  if (!lifecycleRequested) {
    const notRunningResult = await signalDaemonOwnerForStop(state, pid);
    if (notRunningResult) return notRunningResult;
  }

  const { stopped, forced } = await waitForStopAfterRequest({
    state,
    pid,
    timeoutMs: remainingTimeoutMs(),
    killTimeoutMs,
    force: options.force && serviceStop !== "preserve_execution",
  });
  if (!stopped) {
    if (serviceStop === "preserve_execution" && options.force) {
      throw new Error(
        "Daemon did not stop gracefully. Refusing to force a service configured to kill retained execution. Reinstall the daemon service with FROGG_EXECUTION_SERVICE=1 (KillMode=process), then retry.",
      );
    }
    throw createStopTimeoutError(state, pid, timeoutMs);
  }

  if (lifecycleRequested) {
    removeStalePidFile(state);
  }

  return {
    action: "stopped",
    home: state.home,
    pid,
    forced,
    usedLifecycleRpc: lifecycleRequested,
    reason: resolveStopReason(forced, lifecycleRequested),
    message: resolveStopMessage(forced, lifecycleRequested, fallbackMessage),
  };
}

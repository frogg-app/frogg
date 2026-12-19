import { brand } from "@frogg/branding";
import { brandEnv } from "@frogg/branding/identity";
import { spawn, spawnSync, type SpawnOptions } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import type pino from "pino";
import type { DaemonServiceStatus } from "@frogg/protocol/messages";
import { assertServiceCommandAllowed, assertServiceHandoffAllowed } from "../../test-run-guard.js";

/**
 * Bumped whenever `frogg daemon install-service` writes a materially different systemd unit
 * (watchdog, OOM policy, …). The CLI stamps it into the unit as `# <id>-unit-version: N`; a unit
 * without the stamp, or with an older one, is reported as outdated so the app can offer a repair.
 */
export const SERVICE_UNIT_VERSION = 2;
export const SERVICE_UNIT_VERSION_KEY = `${brand.id}-unit-version`;

const SUPERVISOR_NAME = `${brand.serviceName}-supervisor`;
/** A hand-off that has written no result in this long is treated as finished (and lost). */
const INSTALL_STALE_MS = 3 * 60_000;

export interface ServiceInstallerDeps {
  platform: NodeJS.Platform;
  env: NodeJS.ProcessEnv;
  homeDir: string;
  user: string;
  exists(file: string): boolean;
  read(file: string): string | null;
  mtimeMs(file: string): number | null;
  write(file: string, contents: string): void;
  /** Whether this process runs inside the daemon's own systemd unit. */
  insideUnit(): boolean;
  /** `loginctl show-user` fallback when the linger marker can't be read. */
  lingerFromLoginctl(user: string): boolean | null;
  spawnDetached(program: string, args: string[], options: SpawnOptions): void;
  now(): number;
}

export function defaultServiceInstallerDeps(
  overrides: Partial<ServiceInstallerDeps> = {},
): ServiceInstallerDeps {
  return {
    platform: process.platform,
    env: process.env,
    homeDir: os.homedir(),
    user: safeUser(),
    exists: (file) => existsSync(file),
    read: (file) => {
      try {
        return readFileSync(file, "utf8");
      } catch {
        return null;
      }
    },
    mtimeMs: (file) => {
      try {
        return statSync(file).mtimeMs;
      } catch {
        return null;
      }
    },
    write: (file, contents) => {
      mkdirSync(path.dirname(file), { recursive: true });
      writeFileSync(file, contents);
    },
    insideUnit: () => {
      try {
        return readFileSync("/proc/self/cgroup", "utf8").includes(`${brand.serviceName}.service`);
      } catch {
        return false;
      }
    },
    lingerFromLoginctl: (user) => {
      assertServiceCommandAllowed("loginctl", ["show-user", user]);
      const result = spawnSync("loginctl", ["show-user", user, "--property=Linger"], {
        encoding: "utf8",
        timeout: 3000,
      });
      if (result.status !== 0) return null;
      return /Linger=yes/.test(result.stdout ?? "");
    },
    spawnDetached: (program, args, options) => {
      assertServiceHandoffAllowed(program);
      const child = spawn(program, args, { ...options, detached: true, stdio: "ignore" });
      child.on("error", () => {});
      child.unref();
    },
    now: () => Date.now(),
    ...overrides,
  };
}

function safeUser(): string {
  try {
    return os.userInfo().username;
  } catch {
    return process.env.USER ?? "";
  }
}

export interface DaemonServiceInstallerOptions {
  froggHome: string;
  /** The CLI to run `daemon install-service` with; null disables installing from the app. */
  cliLauncher: string | null;
  desktopManaged?: boolean;
  logger?: pino.Logger;
  deps?: ServiceInstallerDeps;
}

export interface ServiceInstallStart {
  accepted: boolean;
  restarting: boolean;
  error: string | null;
}

/** Parses the stamp out of a unit; null when there is none. */
export function readUnitVersion(unit: string): number | null {
  const match = new RegExp(`^#\\s*${SERVICE_UNIT_VERSION_KEY}:\\s*(\\d+)\\s*$`, "m").exec(unit);
  return match ? Number(match[1]) : null;
}

/** Pulls `{ ok, message }` out of whatever `install-service --json` printed. */
export function parseInstallResult(text: string): { ok: boolean; message: string } {
  const trimmed = text.trim();
  if (!trimmed) return { ok: false, message: "The installer printed nothing." };
  const lines = trimmed.split(/\r?\n/);
  for (const line of [trimmed, ...lines.toReversed()]) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch {
      continue;
    }
    const found = findResult(parsed);
    if (found) return found;
  }
  return { ok: false, message: lines[0]?.slice(0, 300) ?? "Unreadable installer output." };
}

function findResult(value: unknown): { ok: boolean; message: string } | null {
  if (!value || typeof value !== "object") return null;
  const record = value as Record<string, unknown>;
  if (typeof record.action === "string") {
    const ok = record.action === "installed";
    const message = typeof record.message === "string" ? record.message : record.action;
    return { ok, message };
  }
  if (record.error && typeof record.error === "object") {
    const error = record.error as Record<string, unknown>;
    if (typeof error.message === "string") return { ok: false, message: error.message };
  }
  for (const key of ["data", "result", "payload"]) {
    const nested = findResult(record[key]);
    if (nested) return nested;
  }
  return null;
}

/**
 * Background-service status and "install it from the app" (`daemon.service.*`). Installing runs
 * the CLI's own `daemon install-service`, never a second copy of the unit logic. Under systemd
 * that restarts the very unit this process lives in, so the work is handed to a transient
 * `systemd-run --user` unit outside our cgroup, after the response has gone out; the result is
 * written to `<home>/service/install-result.json` and read back by the restarted daemon.
 */
export class DaemonServiceInstaller {
  private readonly froggHome: string;
  private readonly cliLauncher: string | null;
  private readonly desktopManaged: boolean;
  private readonly logger: pino.Logger | undefined;
  private readonly deps: ServiceInstallerDeps;

  constructor(options: DaemonServiceInstallerOptions) {
    this.froggHome = options.froggHome;
    this.desktopManaged = options.desktopManaged === true;
    this.logger = options.logger;
    this.deps = options.deps ?? defaultServiceInstallerDeps();
    this.cliLauncher = options.cliLauncher ?? brandEnv(brand, this.deps.env, "CLI") ?? null;
  }

  private get resultFile(): string {
    return path.join(this.froggHome, "service", "install-result.json");
  }

  private get startedFile(): string {
    return path.join(this.froggHome, "service", "install-started.json");
  }

  private unitDir(): string {
    const configHome =
      this.deps.env.XDG_CONFIG_HOME?.trim() || path.join(this.deps.homeDir, ".config");
    return path.join(configHome, "systemd", "user");
  }

  private serviceFile(): string | null {
    switch (this.deps.platform) {
      case "linux":
        return path.join(this.unitDir(), `${brand.serviceName}.service`);
      case "darwin":
        return path.join(
          this.deps.homeDir,
          "Library",
          "LaunchAgents",
          `${brand.launchdLabel}.plist`,
        );
      case "win32":
        return path.join(this.froggHome, "service", `${brand.serviceName}.cmd`);
      default:
        return null;
    }
  }

  private installBlocker(): string | null {
    const platform = this.deps.platform;
    if (platform !== "linux" && platform !== "darwin") {
      return `Installing the service from the app isn't supported on ${platform} yet. Run: ${brand.cliName} daemon install-service`;
    }
    if (this.desktopManaged) {
      return `This daemon is managed by the ${brand.name} desktop app.`;
    }
    if (this.deps.env.FROGG_DOCKER === "1") {
      return "This daemon runs in a container; its container runtime keeps it running.";
    }
    if (!this.cliLauncher) {
      return `This daemon wasn't started from an installed ${brand.cliName} CLI. Run: ${brand.cliName} daemon install-service`;
    }
    return null;
  }

  private linger(): boolean | null {
    if (this.deps.platform !== "linux") return null;
    const user = this.deps.user;
    if (!user) return null;
    if (this.deps.exists(path.join("/var/lib/systemd/linger", user))) return true;
    return this.deps.lingerFromLoginctl(user) ?? false;
  }

  private lastInstall(): DaemonServiceStatus["lastInstall"] {
    const text = this.deps.read(this.resultFile);
    const at = this.deps.mtimeMs(this.resultFile);
    // Empty while a run is in flight: the shell redirect truncates it as the CLI starts.
    if (text === null || at === null || !text.trim()) return null;
    const { ok, message } = parseInstallResult(text);
    return { at: new Date(at).toISOString(), ok, message };
  }

  private installing(): boolean {
    const started = this.deps.mtimeMs(this.startedFile);
    if (started === null) return false;
    if (this.deps.now() - started > INSTALL_STALE_MS) return false;
    const finished = this.deps.mtimeMs(this.resultFile);
    if (finished === null) return true;
    // install-result.json is truncated by the shell redirect as the run starts, so only a
    // result written after the start marker with content in it means "done".
    return finished < started || !this.deps.read(this.resultFile)?.trim();
  }

  status(): DaemonServiceStatus {
    const platform = this.deps.platform;
    const supported = platform === "linux" || platform === "darwin" || platform === "win32";
    const file = this.serviceFile();
    const unit = file ? this.deps.read(file) : null;
    const installed = file ? unit !== null || this.deps.exists(file) : false;
    const unitVersion = platform === "linux" && unit !== null ? readUnitVersion(unit) : null;
    let current = installed;
    if (installed && platform === "linux") current = (unitVersion ?? 0) >= SERVICE_UNIT_VERSION;
    const supervisor =
      platform === "linux"
        ? this.deps.exists(path.join(this.unitDir(), `${SUPERVISOR_NAME}.service`))
        : null;
    const linger = this.linger();
    const blocker = this.installBlocker();
    const needsAction =
      supported && (!installed || !current || supervisor === false || linger === false);
    return {
      platform,
      supported,
      canInstall: blocker === null,
      reason: blocker,
      underService: platform === "linux" ? this.deps.insideUnit() : null,
      daemon: { installed, current, file, unitVersion, latestVersion: SERVICE_UNIT_VERSION },
      supervisor,
      linger,
      needsAction,
      installing: this.installing(),
      lastInstall: this.lastInstall(),
    };
  }

  /**
   * Validates and returns immediately; the caller emits the response, then calls `handOff`.
   * Splitting the two keeps the reply on the wire before systemd stops this process.
   */
  prepare(): ServiceInstallStart {
    const blocker = this.installBlocker();
    if (blocker) return { accepted: false, restarting: false, error: blocker };
    if (this.installing()) {
      return { accepted: false, restarting: false, error: "An install is already running." };
    }
    return { accepted: true, restarting: true, error: null };
  }

  handOff(): void {
    const launcher = this.cliLauncher;
    if (!launcher) return;
    this.deps.write(
      this.startedFile,
      JSON.stringify({ at: new Date(this.deps.now()).toISOString() }),
    );
    const home = this.froggHome;
    const resultFile = this.resultFile;
    const inside = this.deps.insideUnit();
    // Not under the service: this daemon holds the port, so it stops first and the service's
    // own daemon takes over. Under the service, install-service's `systemctl restart` does it.
    // A failed install must not leave the user with no daemon: bring the old one back.
    const script = inside
      ? `"$0" daemon install-service --json --home "$1" >"$2" 2>&1`
      : `"$0" daemon stop --home "$1" >/dev/null 2>&1; ` +
        `"$0" daemon install-service --json --home "$1" >"$2" 2>&1 || ` +
        `"$0" daemon start --home "$1" >/dev/null 2>&1`;
    const shArgs = ["-c", script, launcher, home, resultFile];
    const env: NodeJS.ProcessEnv = { ...this.deps.env, [`${brand.envPrefix}_HOME`]: home };
    delete env.NOTIFY_SOCKET;
    delete env.INVOCATION_ID;
    // `systemctl --user` needs the user bus; a daemon started outside a login session lacks it.
    const uid = typeof process.getuid === "function" ? process.getuid() : null;
    if (this.deps.platform === "linux" && !env.XDG_RUNTIME_DIR && uid !== null) {
      env.XDG_RUNTIME_DIR = `/run/user/${uid}`;
    }
    if (this.deps.platform === "linux" && inside) {
      const setenv = new Map<string, string>();
      // PUBLIC_LISTEN names the daemon's real address; behind the Rust front LISTEN is the
      // worker's loopback port and must never reach the unit (#241).
      for (const key of [
        "PATH",
        "HOME",
        "XDG_CONFIG_HOME",
        "XDG_RUNTIME_DIR",
        "FROGG_LISTEN",
        "FROGG_PUBLIC_LISTEN",
        `${brand.envPrefix}_PUBLIC_LISTEN`,
      ]) {
        const value = env[key];
        if (value) setenv.set(key, value);
      }
      setenv.set(`${brand.envPrefix}_HOME`, home);
      const args = [
        "--user",
        "--collect",
        "--quiet",
        `--unit=${brand.id}-service-install-${this.deps.now()}`,
        // systemd-run rejects a repeated --setenv, hence the Map.
        ...[...setenv].map(([key, value]) => `--setenv=${key}=${value}`),
        "--",
        "/bin/sh",
        ...shArgs,
      ];
      this.logger?.info({ launcher }, "handing service install to a transient systemd unit");
      this.deps.spawnDetached("systemd-run", args, { env });
      return;
    }
    this.logger?.info({ launcher, inside }, "running service install detached");
    this.deps.spawnDetached("/bin/sh", shArgs, { env });
  }
}

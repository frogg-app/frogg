import { brand } from "@frogg/branding";
/**
 * Tracks the installed and latest-published versions of each agent provider CLI,
 * and installs updates on request or automatically.
 *
 * Checks are cheap (one registry request plus one `--version` per provider) and
 * cached, so the settings screen, the CLI and the background poller all share
 * one result. Installs go into the daemon-owned prefix (managed-providers.ts)
 * and are serialised per provider: two concurrent npm runs for the same
 * package corrupt the prefix.
 */

import { mkdir, realpath } from "node:fs/promises";
import path from "node:path";

import type { Logger } from "pino";

import {
  getProviderUpdateDescriptor,
  isProviderUpdatable,
  PROVIDER_UPDATE_DESCRIPTORS,
  type ProviderUpdateDescriptor,
} from "@frogg/protocol/provider-updates";
import { findExecutable } from "../../executable-resolution/executable-resolution.js";
import {
  resolveBundledNpmCli,
  resolveManagedProviderPrefix,
  managedProviderPathOverlay,
} from "../../executable-resolution/managed-providers.js";
import { createProviderEnvSpec } from "../../server/agent/provider-launch-config.js";
import { execCommand } from "../../utils/spawn.js";
import { fetchLatestNpmVersion, type RegistryFetch } from "./registry.js";
import { isNewerVersion, probeInstalledVersion } from "./version.js";

export type ProviderUpdateStatus =
  | "up-to-date"
  | "update-available"
  | "not-installed"
  | "unmanaged"
  | "unknown";

export interface ProviderUpdateEntry {
  provider: string;
  status: ProviderUpdateStatus;
  installedVersion: string | null;
  latestVersion: string | null;
  packageName: string | null;
  /** True when Frogg can run the update itself. */
  updatable: boolean;
  binaryPath: string | null;
  manualInstallUrl: string | null;
  error: string | null;
}

export interface ProviderUpdateSnapshot {
  checkedAt: string;
  entries: ProviderUpdateEntry[];
}

export interface ProviderUpdateResult {
  provider: string;
  updated: boolean;
  previousVersion: string | null;
  installedVersion: string | null;
  error: string | null;
  output: string;
}

export interface ProviderUpdateServiceOptions {
  logger: Logger;
  fetch?: RegistryFetch;
  descriptors?: ProviderUpdateDescriptor[];
  cacheTtlMs?: number;
  now?: () => number;
  /** Overridable for tests; defaults to an npm install into the managed prefix. */
  installer?: ProviderInstaller;
  /** Overridable for tests; defaults to running the CLI's own update subcommand. */
  selfUpdater?: ProviderSelfUpdater;
  /** Overridable for tests; decides whether a binary came from an npm global install. */
  isNpmManagedBinary?: (binaryPath: string) => Promise<boolean>;
}

export interface ProviderInstaller {
  (packageName: string, signal?: AbortSignal): Promise<{ output: string }>;
}

export interface ProviderSelfUpdater {
  (
    binaryPath: string,
    args: readonly string[],
    signal?: AbortSignal,
  ): Promise<{
    output: string;
  }>;
}

const DEFAULT_CACHE_TTL_MS = 30 * 60 * 1000;
const INSTALL_TIMEOUT_MS = 10 * 60 * 1000;

export interface ManagedNpmInstallCommand {
  command: string;
  args: string[];
  prefix: string;
}

/**
 * The npm invocation that installs a provider into the daemon-owned prefix.
 * The daemon's bundled npm runs on the daemon's own Node, so a host with no
 * system Node still installs; a system `npm` is the fallback for runtimes that
 * ship without one (development checkouts).
 */
export function buildManagedNpmInstallCommand(
  packageName: string,
  options: { npmCli?: string | null; execPath?: string; prefix?: string } = {},
): ManagedNpmInstallCommand {
  const prefix = options.prefix ?? resolveManagedProviderPrefix();
  const npmCli = options.npmCli === undefined ? resolveBundledNpmCli() : options.npmCli;
  const npmArgs = ["install", "--global", "--prefix", prefix, `${packageName}@latest`];
  return npmCli
    ? { command: options.execPath ?? process.execPath, args: [npmCli, ...npmArgs], prefix }
    : { command: "npm", args: npmArgs, prefix };
}

/** A short, user-facing reason an install failed: npm's own explanation, not the whole log. */
export function describeInstallError(error: unknown, command: string): string {
  const err = error as (NodeJS.ErrnoException & { stderr?: unknown }) | null;
  if (err?.code === "ENOENT" && command === "npm") {
    return `npm was not found: this ${brand.name} daemon has no bundled npm and none is on its PATH.`;
  }
  const stderr = typeof err?.stderr === "string" ? err.stderr.trim() : "";
  const message = error instanceof Error ? error.message : String(error);
  const detail = stderr.length > 0 ? stderr : message;
  const lines = detail.split("\n").filter((line) => line.trim().length > 0);
  return lines.slice(-12).join("\n") || message;
}

async function managedNpmInstall(
  packageName: string,
  signal?: AbortSignal,
): Promise<{ output: string }> {
  const install = buildManagedNpmInstallCommand(packageName);
  await mkdir(install.prefix, { recursive: true });
  const spec = createProviderEnvSpec();
  try {
    const { stdout, stderr } = await execCommand(install.command, install.args, {
      ...spec,
      envOverlay: {
        ...spec.envOverlay,
        ...managedProviderPathOverlay(process.env),
        // A user npmrc may pin another global prefix; ours must win.
        npm_config_prefix: install.prefix,
        npm_config_update_notifier: "false",
        npm_config_fund: "false",
      },
      timeout: INSTALL_TIMEOUT_MS,
      maxBuffer: 8 * 1024 * 1024,
      signal,
    });
    return {
      output: [stdout, stderr]
        .filter((part) => part.trim().length > 0)
        .join("\n")
        .trim(),
    };
  } catch (error) {
    throw new Error(describeInstallError(error, install.command), { cause: error });
  }
}

async function runSelfUpdate(
  binaryPath: string,
  args: readonly string[],
  signal?: AbortSignal,
): Promise<{ output: string }> {
  const { stdout, stderr } = await execCommand(binaryPath, [...args], {
    ...createProviderEnvSpec(),
    timeout: INSTALL_TIMEOUT_MS,
    maxBuffer: 8 * 1024 * 1024,
    signal,
  });
  return {
    output: [stdout, stderr]
      .filter((part) => part.trim().length > 0)
      .join("\n")
      .trim(),
  };
}

/**
 * True when the binary on PATH is what `npm install -g` maintains. Native and
 * standalone installers (Claude Code's installer, Codex's standalone package)
 * put the binary outside any `node_modules`, and installing the npm package
 * there just adds a second copy that PATH never reaches — the user sees the
 * update "succeed" while the reported version never moves.
 */
async function isNpmManagedBinary(binaryPath: string): Promise<boolean> {
  let resolved = binaryPath;
  try {
    resolved = await realpath(binaryPath);
  } catch {
    // Fall back to the unresolved path; a broken symlink is not npm-managed either way.
  }
  return resolved.split(path.sep).includes("node_modules");
}

export class ProviderUpdateService {
  private readonly logger: Logger;
  private readonly descriptors: ProviderUpdateDescriptor[];
  private readonly cacheTtlMs: number;
  private readonly now: () => number;
  private readonly fetch: RegistryFetch | undefined;
  private readonly installer: ProviderInstaller;
  private readonly selfUpdater: ProviderSelfUpdater;
  private readonly isNpmManagedBinary: (binaryPath: string) => Promise<boolean>;
  private cached: {
    checkedAtMs: number;
    snapshot: ProviderUpdateSnapshot;
  } | null = null;
  private inFlight: Promise<ProviderUpdateSnapshot> | null = null;
  private readonly installsInFlight = new Map<string, Promise<ProviderUpdateResult>>();

  constructor(options: ProviderUpdateServiceOptions) {
    this.logger = options.logger.child({ module: "provider-update-service" });
    this.descriptors = options.descriptors ?? PROVIDER_UPDATE_DESCRIPTORS;
    this.cacheTtlMs = options.cacheTtlMs ?? DEFAULT_CACHE_TTL_MS;
    this.now = options.now ?? Date.now;
    this.fetch = options.fetch;
    this.installer = options.installer ?? managedNpmInstall;
    this.selfUpdater = options.selfUpdater ?? runSelfUpdate;
    this.isNpmManagedBinary = options.isNpmManagedBinary ?? isNpmManagedBinary;
  }

  /**
   * `installedOnly` skips the registry lookup for providers with no binary on
   * this host (the background poller's mode). Such a partial snapshot is never
   * cached, so an explicit check still reports the latest release of a
   * provider the user has not installed yet.
   */
  async check(
    options: { forceRefresh?: boolean; signal?: AbortSignal; installedOnly?: boolean } = {},
  ): Promise<ProviderUpdateSnapshot> {
    if (options.installedOnly) {
      return this.runCheck(options.signal, true);
    }
    const nowMs = this.now();
    if (!options.forceRefresh && this.cached && nowMs - this.cached.checkedAtMs < this.cacheTtlMs) {
      return this.cached.snapshot;
    }
    if (this.inFlight) {
      return this.inFlight;
    }

    const pending = this.runCheck(options.signal)
      .then((snapshot) => {
        this.cached = { checkedAtMs: this.now(), snapshot };
        return snapshot;
      })
      .finally(() => {
        this.inFlight = null;
      });
    this.inFlight = pending;
    return pending;
  }

  private async runCheck(
    signal?: AbortSignal,
    installedOnly = false,
  ): Promise<ProviderUpdateSnapshot> {
    const entries = await Promise.all(
      this.descriptors.map((descriptor) => this.checkOne(descriptor, signal, installedOnly)),
    );
    return { checkedAt: new Date(this.now()).toISOString(), entries };
  }

  private async checkOne(
    descriptor: ProviderUpdateDescriptor,
    signal?: AbortSignal,
    installedOnly = false,
  ): Promise<ProviderUpdateEntry> {
    const binaryPath = await this.resolveBinary(descriptor);
    const installed = binaryPath
      ? await probeInstalledVersion(binaryPath, descriptor.versionArgs, signal)
      : {
          version: null as string | null,
          error: undefined as string | undefined,
        };

    const updatable = isProviderUpdatable(descriptor);
    const base = {
      provider: descriptor.provider,
      installedVersion: installed.version,
      packageName: descriptor.npmPackage ?? null,
      updatable,
      binaryPath,
      manualInstallUrl: descriptor.manualInstallUrl ?? null,
    };

    if (!updatable || (installedOnly && !binaryPath)) {
      return {
        ...base,
        latestVersion: null,
        status: binaryPath ? "unmanaged" : "not-installed",
        error: installed.error ?? null,
      };
    }

    const latest = await fetchLatestNpmVersion(descriptor.npmPackage as string, {
      ...(this.fetch ? { fetch: this.fetch } : {}),
      ...(signal ? { signal } : {}),
    });

    if (!binaryPath) {
      return {
        ...base,
        latestVersion: latest.version,
        status: "not-installed",
        error: latest.error ?? null,
      };
    }

    let status: ProviderUpdateStatus = "up-to-date";
    if (!installed.version) {
      status = "unknown";
    } else if (isNewerVersion(latest.version, installed.version)) {
      status = "update-available";
    }

    return {
      ...base,
      latestVersion: latest.version,
      status,
      error: installed.error ?? latest.error ?? null,
    };
  }

  private async resolveBinary(descriptor: ProviderUpdateDescriptor): Promise<string | null> {
    for (const name of descriptor.binaryNames) {
      const found = await findExecutable(name);
      if (found) return found;
    }
    return null;
  }

  /** Install (or reinstall at latest) one provider. Safe to call concurrently. */
  async update(provider: string, signal?: AbortSignal): Promise<ProviderUpdateResult> {
    const existing = this.installsInFlight.get(provider);
    if (existing) return existing;

    const pending = this.runUpdate(provider, signal).finally(() => {
      this.installsInFlight.delete(provider);
    });
    this.installsInFlight.set(provider, pending);
    return pending;
  }

  private async runUpdate(provider: string, signal?: AbortSignal): Promise<ProviderUpdateResult> {
    const descriptor =
      this.descriptors.find((candidate) => candidate.provider === provider) ??
      getProviderUpdateDescriptor(provider);
    if (!descriptor) {
      return {
        provider,
        updated: false,
        previousVersion: null,
        installedVersion: null,
        error: `Unknown provider: ${provider}`,
        output: "",
      };
    }
    if (!isProviderUpdatable(descriptor)) {
      return {
        provider,
        updated: false,
        previousVersion: null,
        installedVersion: null,
        error: descriptor.manualInstallUrl
          ? `${provider} is not installed through a channel ${brand.name} manages. Update it manually: ${descriptor.manualInstallUrl}`
          : `${provider} is not installed through a channel ${brand.name} manages.`,
        output: "",
      };
    }

    const binaryPath = await this.resolveBinary(descriptor);
    const previousVersion = binaryPath
      ? (await probeInstalledVersion(binaryPath, descriptor.versionArgs, signal)).version
      : null;

    const canSelfUpdate = Boolean(binaryPath && descriptor.selfUpdateArgs?.length);
    const selfUpdate = () =>
      this.selfUpdater(binaryPath as string, descriptor.selfUpdateArgs as string[], signal);

    let output = "";
    try {
      const result = (await this.shouldSelfUpdate(descriptor, binaryPath))
        ? await selfUpdate()
        : await this.installer(descriptor.npmPackage as string, signal);
      output = result.output;
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      // A global npm prefix the daemon cannot write to (a root-owned
      // /usr/lib/node_modules is the common one) fails every time, while the
      // CLI's own updater installs into the user's home and succeeds.
      if (canSelfUpdate) {
        this.logger.warn(
          { provider, err: message },
          "npm install failed; falling back to the CLI's own updater",
        );
        try {
          output = (await selfUpdate()).output;
        } catch (fallbackError) {
          const fallbackMessage =
            fallbackError instanceof Error ? fallbackError.message : String(fallbackError);
          this.logger.warn({ provider, err: fallbackMessage }, "provider update failed");
          return {
            provider,
            updated: false,
            previousVersion,
            installedVersion: previousVersion,
            error: fallbackMessage,
            output,
          };
        }
      } else {
        this.logger.warn({ provider, err: message }, "provider update failed");
        return {
          provider,
          updated: false,
          previousVersion,
          installedVersion: previousVersion,
          error: message,
          output,
        };
      }
    }

    // The freshly installed binary may sit at a new path (first install), so
    // resolve again rather than reusing the pre-update one.
    const updatedPath = await this.resolveBinary(descriptor);
    const installedVersion = updatedPath
      ? (await probeInstalledVersion(updatedPath, descriptor.versionArgs, signal)).version
      : null;

    // A check cached before the install now describes the old world.
    this.cached = null;

    return {
      provider,
      updated: installedVersion !== null && installedVersion !== previousVersion,
      previousVersion,
      installedVersion,
      error: null,
      output,
    };
  }

  /**
   * Prefer the CLI's own updater when the binary on PATH was not installed by
   * npm, so the copy the user actually runs is the one that moves forward.
   */
  private async shouldSelfUpdate(
    descriptor: ProviderUpdateDescriptor,
    binaryPath: string | null,
  ): Promise<boolean> {
    if (!binaryPath || !descriptor.selfUpdateArgs?.length) return false;
    return !(await this.isNpmManagedBinary(binaryPath));
  }

  /** Drop the cached snapshot so the next check hits the network. */
  invalidate(): void {
    this.cached = null;
  }
}

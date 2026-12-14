import { brand } from "@frogg/branding";
import { existsSync, lstatSync, readFileSync, realpathSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { DaemonUpdateLastResult } from "@frogg/protocol/messages";

/**
 * Where this daemon is installed and whether `frogg daemon self-update` can
 * replace it. A versioned install (deploy/install.sh, or the CLI's own
 * self-update) lives under `<installDir>/versions/<v>` with a `current` link;
 * anything else (a dev checkout, the Docker image, the desktop sidecar) is
 * reported as not updatable with the reason a client should show.
 */
export interface DaemonInstallInfo {
  installDir: string;
  updatable: boolean;
  reason: string | null;
  /** `<installDir>/versions/<v>` of the running daemon when it is a versioned install. */
  runningRoot: string | null;
  /** The running version's `bin/<cliName>` launcher, used to run the self-update. */
  cliLauncher: string | null;
}

export interface DescribeDaemonInstallInput {
  env?: NodeJS.ProcessEnv;
  desktopManaged: boolean;
  /** Module URL inside the running daemon; defaults to this file. */
  moduleUrl?: string;
  platform?: NodeJS.Platform;
}

export const DOCKER_UPDATE_HINT =
  "This daemon runs in Docker. Pull the new image and re-run install-docker.sh --update on the host.";

export function resolveInstallDir(
  env: NodeJS.ProcessEnv = process.env,
  platform: NodeJS.Platform = process.platform,
): string {
  const explicit = env.FROGG_INSTALL_DIR?.trim();
  if (explicit) return explicit;
  if (platform === "win32") {
    const base = env.LOCALAPPDATA?.trim() || path.join(os.homedir(), "AppData", "Local");
    return path.join(base, brand.id);
  }
  return path.join(os.homedir(), ".local", "share", brand.id);
}

function safeRealpath(target: string): string | null {
  try {
    return realpathSync(target);
  } catch {
    return null;
  }
}

/** The `<versionsDir>/<v>` ancestor of `modulePath`, or null when it lives elsewhere. */
export function findVersionRoot(modulePath: string, versionsDir: string): string | null {
  const realVersions = safeRealpath(versionsDir);
  const realModule = safeRealpath(modulePath);
  if (!realVersions || !realModule) return null;
  const relative = path.relative(realVersions, realModule);
  if (!relative || relative.startsWith("..") || path.isAbsolute(relative)) return null;
  const first = relative.split(path.sep)[0];
  return first ? path.join(realVersions, first) : null;
}

export function describeDaemonInstall(input: DescribeDaemonInstallInput): DaemonInstallInfo {
  const env = input.env ?? process.env;
  const platform = input.platform ?? process.platform;
  const installDir = resolveInstallDir(env, platform);
  const base = { installDir, runningRoot: null, cliLauncher: null };
  if (brand.distribution.updateMode === "disabled") {
    return { ...base, updatable: false, reason: `Updates are disabled for ${brand.name}` };
  }
  if (env.FROGG_DOCKER === "1" || existsSync("/.dockerenv")) {
    return { ...base, updatable: false, reason: DOCKER_UPDATE_HINT };
  }
  if (input.desktopManaged) {
    return {
      ...base,
      updatable: false,
      reason: `This daemon is managed by the ${brand.name} desktop app; updating the app updates it.`,
    };
  }
  const modulePath = fileURLToPath(input.moduleUrl ?? import.meta.url);
  const runningRoot = findVersionRoot(modulePath, path.join(installDir, "versions"));
  if (!runningRoot) {
    return {
      ...base,
      updatable: false,
      reason: `This daemon does not run from a versioned install under ${installDir} (a dev checkout or a manual copy); update it the way it was installed.`,
    };
  }
  const current = path.join(installDir, "current");
  let hasCurrent = false;
  try {
    hasCurrent = lstatSync(current).isSymbolicLink() || lstatSync(current).isDirectory();
  } catch {
    hasCurrent = false;
  }
  if (!hasCurrent) {
    return {
      ...base,
      runningRoot,
      updatable: false,
      reason: `${installDir} has no current link; re-run deploy/install.sh once to repair the layout.`,
    };
  }
  const candidates = launcherCandidates(runningRoot, platform);
  const launcher = candidates.find((candidate) => existsSync(candidate)) ?? null;
  return {
    installDir,
    updatable: launcher !== null,
    reason: launcher ? null : `No launcher found; looked for ${candidates.join(", ")}`,
    runningRoot,
    cliLauncher: launcher,
  };
}

/**
 * Launchers a versioned install may ship, preferring this build's own CLI name.
 * Beta bundles ship `bin/frogg-beta`, stable ones `bin/frogg`; accept either so
 * a bundle is never reported as not updatable over its launcher's name.
 */
export function launcherCandidates(runningRoot: string, platform: NodeJS.Platform): string[] {
  const names = [
    brand.cliName,
    ...Object.values(brand.channels ?? {}).map((channel) => channel.cliName),
    "frogg",
  ];
  const ext = platform === "win32" ? ".cmd" : "";
  return [...new Set(names)].map((name) => path.join(runningRoot, "bin", `${name}${ext}`));
}

/** `<installDir>/last-update.json`, written by the self-update supervisor. */
export function readLastUpdateResult(installDir: string): DaemonUpdateLastResult | null {
  try {
    const parsed = JSON.parse(
      readFileSync(path.join(installDir, "last-update.json"), "utf8"),
    ) as Partial<DaemonUpdateLastResult>;
    if (
      typeof parsed.to !== "string" ||
      typeof parsed.at !== "string" ||
      (parsed.status !== "applied" && parsed.status !== "rolled_back" && parsed.status !== "failed")
    ) {
      return null;
    }
    return {
      from: typeof parsed.from === "string" ? parsed.from : null,
      to: parsed.to,
      status: parsed.status,
      reason: typeof parsed.reason === "string" ? parsed.reason : null,
      at: parsed.at,
    };
  } catch {
    return null;
  }
}

/**
 * `last-update.json` is written once, by the supervisor, when an apply ends.
 * If that run gave up (verify timeout, rollback) but the target version came up
 * later anyway (the port freed, the host was restarted), the record would keep
 * reporting a failure for the version that is running. The running version is
 * the ground truth: a failed or rolled-back attempt at it has since applied.
 */
export function reconcileLastUpdateResult(
  result: DaemonUpdateLastResult | null,
  runningVersion: string,
): DaemonUpdateLastResult | null {
  if (!result || result.status === "applied" || result.to !== runningVersion) return result;
  return { ...result, status: "applied", reason: null };
}

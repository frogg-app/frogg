import { brandEnv } from "@frogg/branding/identity";
import { brand } from "@frogg/branding";
import { loadConfig, resolveFroggHome } from "@frogg/server";
import { spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

import { bundleLauncherPath, type BundlePlatform } from "../self-update/bundle.js";
import { currentLinkPath, resolveInstallDir } from "../self-update/layout.js";
import {
  DEFAULT_SERVICE_LISTEN,
  resolveServicePlan,
  type ServiceCommand,
  type ServicePlan,
  type ServicePlanInput,
  type ServicePlatform,
} from "./plan.js";

/**
 * Installs and removes the "start Frogg when I log in" service: a systemd user
 * unit, a launchd agent, or a Windows logon task (see plan.ts). Every step is
 * idempotent — installing twice rewrites the same unit and restarts the
 * service; uninstalling something that is not there is not an error.
 */
export interface ServiceActionOptions {
  listen?: string;
  home?: string;
  platform?: ServicePlatform;
  homeDir?: string;
  env?: NodeJS.ProcessEnv;
}

export interface ServiceActionResult {
  action: "installed" | "uninstalled" | "not_installed";
  platform: ServicePlatform;
  label: string;
  /** The unit/plist path, or null on Windows where the task is the record. */
  file: string | null;
  listen: string;
  home: string | null;
  command: string;
  /** Commands that failed; the service may still need manual attention. */
  warnings: string[];
  hints: string[];
  message: string;
}

function bundlePlatform(platform: NodeJS.Platform): BundlePlatform {
  if (platform === "win32") {
    return "win";
  }
  return platform === "darwin" ? "darwin" : "linux";
}

/**
 * How to launch the CLI again from a service manager, with no shell in
 * between.
 *
 * This used to ask whether `process.argv[1]` looked like it was running out
 * of `versions/<v>/…`, on the theory that only then could `current/bin/<cli>`
 * be trusted to exist. That question is never true for the normal way this
 * process starts: `~/.local/bin/<cli>` symlinks to `current/bin/<cli>`, and
 * that launcher script (`scripts/release/build-daemon-bundle.mjs`) resolves
 * its own directory with a plain `cd .. && pwd`, which every POSIX shell
 * answers *logically* — through the `current` symlink, never resolving it to
 * `versions/<v>`. So `argv[1]` always reads `.../current/daemon/apps/cli/dist/
 * index.js`, `versionsIndex` was always `-1`, and this fell through to
 * invoking Node directly on every install, not just a broken one — which is
 * exactly the shape `serviceFileTargetsInstall` in self-update did not
 * recognize as this install's own unit (see its comment for how that surfaced).
 *
 * The actual question — "does this install have a rolling launcher" — does
 * not need `argv[1]` at all: it is answered directly against the install
 * directory both installers (`deploy/install.sh` and self-update's own bundle
 * extraction) already guarantee has one. A versioned install that somehow
 * lacks it is not a case to route around quietly; both installers refuse to
 * lay down a version missing `bin/<cli>`, so seeing that happen here means
 * the install is corrupt, and that should stop the caller rather than start a
 * daemon under a unit nothing can find later.
 */
export function resolveCliCommand(
  env: NodeJS.ProcessEnv = process.env,
  homeDir: string = os.homedir(),
): ServiceCommand {
  const override = brandEnv(brand, env, "CLI");
  if (override) {
    if (!existsSync(override)) {
      throw new Error(`${brand.envPrefix}_CLI is set to ${override}, which does not exist`);
    }
    return { program: override, args: [] };
  }

  const installDir = resolveInstallDir(env, homeDir);
  const rolling = bundleLauncherPath(currentLinkPath(installDir), bundlePlatform(process.platform));
  if (existsSync(rolling)) return { program: rolling, args: [] };

  if (existsSync(installDir)) {
    throw new Error(
      `${installDir} has no launcher at current/bin/${brand.cliName}; this install looks ` +
        `incomplete or corrupted. Reinstall it (rerun the installer, or ` +
        `${brand.envPrefix}_INSTALL_DIR=${installDir} ${brand.cliName} daemon self-update) before ` +
        `registering a login service.`,
    );
  }

  // No versioned install at this path at all — a from-source checkout
  // (`npm run dev:server`) or a test harness. There is no `current` to find a
  // launcher under, so fall back to re-invoking whatever script is actually
  // running. A checkout on a machine that also has a real install never gets
  // here: it takes that install's launcher above. Set `<PREFIX>_CLI` to
  // register the checkout instead.
  const entry = process.argv[1];
  if (entry) return { program: process.execPath, args: [path.resolve(entry)] };
  return { program: process.execPath, args: [] };
}

function buildPlanInput(
  options: ServiceActionOptions,
  action: "install" | "uninstall",
): ServicePlanInput {
  const platform = options.platform ?? (process.platform as ServicePlatform);
  const env = options.env ?? process.env;
  const homeDir = options.homeDir ?? os.homedir();
  const configuredHome =
    options.home ?? brandEnv(brand, env, "HOME") ?? path.join(homeDir, brand.homeDir);
  const froggHome = resolveFroggHome({ ...env, [`${brand.envPrefix}_HOME`]: configuredHome });
  const explicitListen = options.listen?.trim() || brandEnv(brand, env, "LISTEN");
  const configControlsListen = action === "install" && explicitListen === undefined;
  const configuredListen = configControlsListen
    ? loadConfig(froggHome, {
        env: { ...env, FROGG_LISTEN: undefined, [`${brand.envPrefix}_LISTEN`]: undefined },
      }).listen
    : DEFAULT_SERVICE_LISTEN;
  const listen = explicitListen ?? configuredListen;
  const persistListen = explicitListen !== undefined;
  const installDir = resolveInstallDir(env, homeDir);
  // Uninstall needs only the unit's path and label, and a broken install is the
  // likeliest one to be removed, so it must not trip resolveCliCommand's refusal.
  const cli = action === "install" ? resolveCliCommand(env, homeDir) : safeCliCommand(env, homeDir);
  const args = [...cli.args, "daemon", "start", "--foreground"];
  // Windows tasks carry no environment block, so the settings ride on argv.
  if (platform === "win32") {
    if (persistListen) args.push("--listen", listen);
    args.push("--home", froggHome);
  }

  return {
    platform,
    homeDir,
    env,
    command: { program: cli.program, args },
    listen,
    persistListen,
    froggHome,
    pathPrepend: path.dirname(cli.program),
    installDir,
  };
}

function safeCliCommand(env: NodeJS.ProcessEnv, homeDir: string): ServiceCommand {
  try {
    return resolveCliCommand(env, homeDir);
  } catch {
    return { program: process.execPath, args: [] };
  }
}

function runCommand(command: ServiceCommand): string | null {
  const result = spawnSync(command.program, command.args, { stdio: "ignore" });
  if (result.error) return `${command.program}: ${result.error.message}`;
  if (result.status !== 0) {
    return `${[command.program, ...command.args].join(" ")} exited with ${result.status ?? "a signal"}`;
  }
  return null;
}

function describeCommand(plan: ServicePlan, input: ServicePlanInput): string {
  return [input.command.program, ...input.command.args].join(" ") + (plan.file ? "" : "");
}

export function installLoginService(options: ServiceActionOptions = {}): ServiceActionResult {
  const input = buildPlanInput(options, "install");
  const plan = resolveServicePlan(input);
  const warnings: string[] = [];

  if (plan.file) {
    mkdirSync(path.dirname(plan.file.path), { recursive: true });
    // A unit carrying the release token is readable by this user only.
    const secret = plan.file.contents.includes("_RELEASES_TOKEN");
    writeFileSync(plan.file.path, plan.file.contents, secret ? { mode: 0o600 } : undefined);
    if (secret) chmodSync(plan.file.path, 0o600);
  }
  for (const command of plan.install) {
    const failure = runCommand(command);
    // The first launchd/systemd step clears any previous registration and is
    // expected to fail on a clean machine.
    if (failure && command !== plan.install[0]) warnings.push(failure);
  }

  return {
    action: "installed",
    platform: plan.platform,
    label: plan.label,
    file: plan.file?.path ?? null,
    listen: input.listen,
    home: input.froggHome ?? null,
    command: describeCommand(plan, input),
    warnings,
    hints: plan.hints,
    message: warnings.length
      ? `Installed ${plan.label}, but some steps need attention: ${warnings.join("; ")}`
      : `${brand.name} will start when you log in (${plan.label}).`,
  };
}

export function uninstallLoginService(options: ServiceActionOptions = {}): ServiceActionResult {
  const input = buildPlanInput(options, "uninstall");
  const plan = resolveServicePlan(input);
  const existed = plan.file ? existsSync(plan.file.path) : true;

  for (const command of plan.uninstall) runCommand(command);
  if (plan.file && existed) rmSync(plan.file.path, { force: true });

  return {
    action: existed ? "uninstalled" : "not_installed",
    platform: plan.platform,
    label: plan.label,
    file: plan.file?.path ?? null,
    listen: input.listen,
    home: input.froggHome ?? null,
    command: describeCommand(plan, input),
    warnings: [],
    hints: [],
    message: existed
      ? `${brand.name} will no longer start when you log in (${plan.label} removed).`
      : `Nothing to remove: no ${plan.label} login service is installed.`,
  };
}

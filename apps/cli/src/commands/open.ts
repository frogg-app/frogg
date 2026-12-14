import { brandEnv } from "@frogg/branding/identity";
import { brand } from "@frogg/branding";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import path from "node:path";
import { spawnProcess } from "@frogg/server";
import { buildAgentDeepLink, type AgentDeepLinkTarget } from "@frogg/protocol/agent-deep-link";

function findDesktopApp(): string | null {
  const installName = brand.legacyFrogg ? brand.name : brand.id;
  if (process.platform === "darwin") {
    const candidates = [
      `/Applications/${installName}.app`,
      path.join(homedir(), "Applications", `${installName}.app`),
      ...(brand.legacyFrogg
        ? ["/Applications/Frogg.app", path.join(homedir(), "Applications", "Frogg.app")]
        : []),
    ];

    for (const candidate of candidates) {
      if (existsSync(candidate)) {
        return candidate;
      }
    }

    return null;
  }

  if (process.platform === "linux") {
    const candidates = [
      `/usr/bin/${brand.desktopBinaryName}`,
      path.join(homedir(), "Applications", `${installName}.AppImage`),
      ...(brand.legacyFrogg
        ? [
            "/usr/bin/Frogg",
            "/opt/Frogg/Frogg",
            path.join(homedir(), "Applications", "Frogg.AppImage"),
          ]
        : []),
    ];

    for (const candidate of candidates) {
      if (existsSync(candidate)) {
        return candidate;
      }
    }

    return null;
  }

  if (process.platform === "win32") {
    const localAppData = process.env.LOCALAPPDATA;
    if (!localAppData) {
      return null;
    }

    const candidates = [
      path.join(
        localAppData,
        brand.legacyFrogg ? brand.name : brand.applicationId,
        `${brand.desktopBinaryName}.exe`,
      ),
      path.join(
        localAppData,
        "Programs",
        brand.legacyFrogg ? brand.name : brand.applicationId,
        `${brand.desktopBinaryName}.exe`,
      ),
      ...(brand.legacyFrogg ? [path.join(localAppData, "Programs", "Frogg", "Frogg.exe")] : []),
    ];
    return candidates.find((candidate) => existsSync(candidate)) ?? null;
  }

  return null;
}

function cleanEnvForDesktopLaunch(): NodeJS.ProcessEnv {
  const env = { ...process.env };
  // The CLI runs via ELECTRON_RUN_AS_NODE=1. On Linux/Windows the spawned
  // desktop process inherits the env directly, so we must strip it or the
  // desktop app would start as a bare Node process instead of Electron.
  delete env.ELECTRON_RUN_AS_NODE;
  delete env.ELECTRON_NO_ATTACH_CONSOLE;
  delete env.FROGG_NODE_ENV;
  delete env[`${brand.envPrefix}_NODE_ENV`];
  return env;
}

function spawnDetached(command: string, args: string[]): void {
  spawnProcess(command, args, {
    detached: true,
    stdio: "ignore",
    env: cleanEnvForDesktopLaunch(),
  }).unref();
}

function launchDesktop(args: string[]): void {
  if (brandEnv(brand, process.env, "DESKTOP_CLI") === "1") {
    throw new Error(
      `Cannot open ${brand.name} Desktop while running in desktop CLI passthrough mode.`,
    );
  }

  const desktopApp = findDesktopApp();
  if (!desktopApp) {
    throw new Error(
      `${brand.name} desktop app not found.${brand.distribution.releaseBase ? ` Install it from ${brand.distribution.releaseBase}` : " Install the desktop application supplied by your distributor."}`,
    );
  }

  if (process.platform === "darwin") {
    // -n forces a new instance even if the app is already running. The new
    // instance relays its argv to the existing one through Electron's
    // single-instance lock. -g keeps the terminal in the foreground.
    spawnDetached("open", ["-n", "-g", "-a", desktopApp, "--args", ...args]);
    return;
  }

  spawnDetached(desktopApp, args);
}

export async function openDesktopWithProject(projectPath: string): Promise<void> {
  try {
    launchDesktop([projectPath]);
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    process.stderr.write(`${message}\n`);
    process.exitCode = 1;
  }
}

export async function openDesktopWithAgent(target: AgentDeepLinkTarget): Promise<void> {
  launchDesktop([buildAgentDeepLink(target, brand.scheme)]);
}

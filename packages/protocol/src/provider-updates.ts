/**
 * Describes how each agent provider is distributed, so the daemon can report the
 * installed version, discover the latest published one, and run an update.
 *
 * Providers ship through different channels (npm for most, a vendored native
 * installer for others), so the descriptor names the channel rather than
 * assuming npm everywhere.
 */

/**
 * `npm`: installed and updated with `npm install -g`. `native`: installed by the
 * vendor's own script (`nativeInstall`), with no registry to compare against.
 * `unmanaged`: Frogg only reports the version.
 */
export type ProviderDistributionKind = "npm" | "native" | "unmanaged";

export interface ProviderUpdateDescriptor {
  /** Provider id as used everywhere else (matches AgentProviderDefinition.id). */
  provider: string;
  /** Executable names to probe on PATH, most canonical first. */
  binaryNames: string[];
  /** Arguments that make the binary print its version. */
  versionArgs: string[];
  kind: ProviderDistributionKind;
  /** npm package name, when `kind` is "npm". */
  npmPackage?: string;
  /**
   * Arguments that make the CLI update itself in place. Used when the installed
   * binary did not come from an npm global install (native or standalone
   * installers put it outside `node_modules`, where `npm install -g` would
   * install a second copy that PATH never reaches).
   */
  selfUpdateArgs?: readonly string[];
  /** Shown when the provider cannot be updated by us. */
  manualInstallUrl?: string;
  /**
   * The vendor's own installer, per host OS family. Used for a first install
   * when npm is missing or cannot install, so a fresh host without Node still
   * gets the CLI. `unix` runs under `sh -c` (Linux and macOS), `windows` under
   * PowerShell.
   */
  nativeInstall?: { unix?: string; windows?: string };
  /** Home-relative directories the native installer puts the binary in. */
  nativeBinDirs?: readonly string[];
}

const NPM_VERSION_ARGS = ["--version"];

export const PROVIDER_UPDATE_DESCRIPTORS: ProviderUpdateDescriptor[] = [
  {
    provider: "claude",
    binaryNames: ["claude"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "npm",
    npmPackage: "@anthropic-ai/claude-code",
    selfUpdateArgs: ["update"],
    manualInstallUrl: "https://docs.claude.com/en/docs/claude-code/setup",
    nativeInstall: {
      unix: "curl -fsSL https://claude.ai/install.sh | bash",
      windows: "irm https://claude.ai/install.ps1 | iex",
    },
    nativeBinDirs: [".local/bin"],
  },
  {
    provider: "codex",
    binaryNames: ["codex"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "npm",
    npmPackage: "@openai/codex",
    selfUpdateArgs: ["update"],
    manualInstallUrl: "https://github.com/openai/codex",
  },
  {
    provider: "copilot",
    binaryNames: ["copilot"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "npm",
    npmPackage: "@github/copilot",
    manualInstallUrl: "https://github.com/github/copilot-cli",
    nativeInstall: { unix: "curl -fsSL https://gh.io/copilot-install | bash" },
    nativeBinDirs: [".local/bin"],
  },
  {
    provider: "opencode",
    binaryNames: ["opencode"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "npm",
    npmPackage: "opencode-ai",
    selfUpdateArgs: ["upgrade"],
    manualInstallUrl: "https://opencode.ai/docs",
    nativeInstall: { unix: "curl -fsSL https://opencode.ai/install | bash" },
    nativeBinDirs: [".opencode/bin", ".local/bin"],
  },
  {
    provider: "cursor",
    binaryNames: ["cursor-agent"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "native",
    selfUpdateArgs: ["update"],
    manualInstallUrl: "https://cursor.com/docs/cli/overview",
    nativeInstall: { unix: "curl -fsSL https://cursor.com/install | bash" },
    nativeBinDirs: [".local/bin"],
  },
  {
    provider: "gemini",
    binaryNames: ["gemini"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "npm",
    npmPackage: "@google/gemini-cli",
    manualInstallUrl: "https://github.com/google-gemini/gemini-cli",
  },
  {
    provider: "antigravity",
    binaryNames: ["agy"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "native",
    selfUpdateArgs: ["update"],
    manualInstallUrl: "https://antigravity.google/docs/cli",
    nativeInstall: { unix: "curl -fsSL https://antigravity.google/cli/install.sh | bash" },
    nativeBinDirs: [".local/bin"],
  },
  {
    provider: "hermes",
    binaryNames: ["hermes"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "native",
    manualInstallUrl: "https://hermesagent.com/docs/getting-started/installation",
    nativeInstall: {
      // Non-interactive: sign-in runs afterwards in the app. What `hermes acp` needs is included.
      unix: "curl -fsSL https://hermesagent.com/install.sh | bash -s -- --non-interactive --skip-browser",
      windows:
        "& ([scriptblock]::Create((irm https://hermesagent.com/install.ps1))) -NonInteractive -SkipBrowser",
    },
    // The second is where the Windows installer puts it.
    nativeBinDirs: [".local/bin", "AppData/Local/hermes/bin"],
  },
  {
    provider: "pi",
    binaryNames: ["pi"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "unmanaged",
  },
  {
    provider: "omp",
    binaryNames: ["omp"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "unmanaged",
  },
];

export function getProviderUpdateDescriptor(
  provider: string,
): ProviderUpdateDescriptor | undefined {
  return PROVIDER_UPDATE_DESCRIPTORS.find((entry) => entry.provider === provider);
}

/** Providers Frogg can install or upgrade on the user's behalf. */
export function isProviderUpdatable(descriptor: ProviderUpdateDescriptor): boolean {
  if (descriptor.kind === "native") return Boolean(descriptor.nativeInstall);
  return descriptor.kind === "npm" && Boolean(descriptor.npmPackage);
}

/**
 * The exact command a user can run on the host to install the provider by hand,
 * shown with a Copy button when Frogg cannot install it itself.
 */
export function providerInstallCommand(
  descriptor: ProviderUpdateDescriptor,
  platform: NodeJS.Platform,
): string | null {
  const native = descriptor.nativeInstall;
  const script = native ? ((platform === "win32" ? native.windows : native.unix) ?? null) : null;
  if (descriptor.kind === "native") return script;
  if (descriptor.npmPackage) return `npm install -g ${descriptor.npmPackage}@latest`;
  return script;
}

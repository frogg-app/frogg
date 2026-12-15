/**
 * Describes how each agent provider is distributed, so the daemon can report the
 * installed version, discover the latest published one, and run an update.
 *
 * Providers ship through different channels (npm for most, a vendored native
 * installer for others), so the descriptor names the channel rather than
 * assuming npm everywhere.
 */

export type ProviderDistributionKind = "npm" | "unmanaged";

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
    provider: "gemini",
    binaryNames: ["gemini"],
    versionArgs: NPM_VERSION_ARGS,
    kind: "npm",
    npmPackage: "@google/gemini-cli",
    manualInstallUrl: "https://github.com/google-gemini/gemini-cli",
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
  return descriptor.kind === "npm" && Boolean(descriptor.npmPackage);
}

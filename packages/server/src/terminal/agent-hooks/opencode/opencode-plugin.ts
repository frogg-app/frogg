import { brand } from "@frogg/branding";
import type { AgentHookPluginFileInstallStrategy } from "../agent-hook-installer.js";

/** The plugin a build installs: it runs `<cliName> hooks opencode` inside that build's terminals. */
export function buildOpenCodePluginSource(cliName: string, envPrefix: string): string {
  return [
    "const STATUS_EVENTS = {",
    '  busy: "session.status.busy",',
    '  retry: "session.status.retry",',
    '  idle: "session.status.idle",',
    "};",
    "",
    "function froggEventFor(event) {",
    '  if (event?.type === "permission.asked") return "permission.asked";',
    '  if (event?.type === "permission.replied") return "permission.replied";',
    '  if (event?.type !== "session.status") return null;',
    "  return STATUS_EVENTS[event?.properties?.status?.type] ?? null;",
    "}",
    "",
    "function runFroggHook(event) {",
    `  if (!process.env.${envPrefix}_TERMINAL_ID) return;`,
    "  try {",
    `    const child = Bun.spawn([${JSON.stringify(cliName)}, "hooks", "opencode", event], {`,
    '      stdin: "ignore",',
    '      stdout: "ignore",',
    '      stderr: "ignore",',
    "    });",
    "    void child.exited.catch(() => {});",
    "  } catch {}",
    "}",
    "",
    "export default async () => ({",
    "  event: async ({ event }) => {",
    "    const froggEvent = froggEventFor(event);",
    "    if (froggEvent) runFroggHook(froggEvent);",
    "  },",
    "});",
    "",
  ].join("\n");
}

/** Stock Frogg's plugin, which every build wrote before the file name followed the brand. */
const LEGACY_PLUGIN_FILE = "plugins/frogg-terminal-activity.js";
const LEGACY_PLUGIN_SOURCE = buildOpenCodePluginSource("frogg", "FROGG");

export const OPENCODE_PLUGIN_SOURCE = buildOpenCodePluginSource(brand.cliName, brand.envPrefix);

export function createOpenCodePluginInstallStrategy(): AgentHookPluginFileInstallStrategy {
  return {
    kind: "plugin-file",
    configDir: "opencode",
    configDirBase: "xdg-config",
    // Per brand, so stock Frogg and a branded install each keep their own plugin.
    configFile: `plugins/${brand.id}-terminal-activity.js`,
    configDirEnvOverride: "OPENCODE_CONFIG_DIR",
    hookMarker: `${brand.cliName} hooks opencode`,
    source: OPENCODE_PLUGIN_SOURCE,
    ...(brand.id === "frogg"
      ? {}
      : { legacyFiles: [{ configFile: LEGACY_PLUGIN_FILE, source: LEGACY_PLUGIN_SOURCE }] }),
  };
}

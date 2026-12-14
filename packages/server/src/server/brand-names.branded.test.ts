import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { afterEach, expect, test, vi } from "vitest";

// A second brand: every name the daemon derives must follow it, and the stock
// `FROGG_*` spelling of user-facing variables must stay alongside for compatibility.
vi.mock("@frogg/branding", async () => {
  const { resolveBrandManifest } = await import("@frogg/branding/schema");
  return {
    brand: resolveBrandManifest({
      schemaVersion: 1,
      id: "acme",
      name: "Acme Studio",
      applicationId: "com.acme.studio",
      daemonPort: 10099,
      assets: { icon: "icon.png" },
      // An update source, so install detection gets past "updates are disabled".
      distribution: { repository: "acme/studio" },
    }),
  };
});

const { brand } = await import("@frogg/branding");
const { withBrandEnvAliases, createExternalProcessEnv } = await import("./frogg-env.js");
const { buildWorkspaceServiceEnv } = await import("./workspace-service-env.js");
const { describeDaemonInstall, resolveInstallDir } =
  await import("./session/daemon/daemon-update-install.js");
const { buildAgentHookShellCommand, buildAgentHookWindowsCommand, installAgentHooks } =
  await import("../terminal/agent-hooks/agent-hook-installer.js");
const { claudeAgentHookProvider } = await import("../terminal/agent-hooks/claude/claude.js");
const { opencodeAgentHookProvider } = await import("../terminal/agent-hooks/opencode/opencode.js");
const { buildOpenCodePluginSource } =
  await import("../terminal/agent-hooks/opencode/opencode-plugin.js");

const roots: string[] = [];
afterEach(() => roots.splice(0).forEach((root) => rmSync(root, { recursive: true, force: true })));
function scratch(): string {
  const root = mkdtempSync(path.join(os.tmpdir(), "acme-brand-names-"));
  roots.push(root);
  return root;
}

test("the mock brand is a distinct identity", () => {
  expect(brand.cliName).toBe("acme");
  expect(brand.envPrefix).toBe("ACME");
});

test("user-process variables go out under the brand prefix and the FROGG name", () => {
  expect(withBrandEnvAliases({ FROGG_WORKTREE_PORT: "4100", HOST: "x" })).toEqual({
    FROGG_WORKTREE_PORT: "4100",
    ACME_WORKTREE_PORT: "4100",
    HOST: "x",
  });
  expect(withBrandEnvAliases({ FROGG_PORT: "1" }, "FROGG")).toEqual({ FROGG_PORT: "1" });

  const env = buildWorkspaceServiceEnv({
    scriptName: "web",
    projectSlug: "p",
    branchName: null,
    daemonPort: null,
    workspaceServiceBindHost: null,
    peers: [{ scriptName: "web", port: 4200 }],
  });
  expect(env.ACME_PORT).toBe("4200");
  expect(env.FROGG_PORT).toBe("4200");
  expect(env.ACME_SERVICE_WEB_PORT).toBe("4200");
  expect(env.FROGG_SERVICE_WEB_PORT).toBe("4200");

  // Overlays survive the branded scrub of inherited FROGG_* values.
  const child = createExternalProcessEnv(
    { FROGG_HOME: "/foreign", ACME_NODE_ENV: "production" },
    withBrandEnvAliases({ FROGG_AGENT_ID: "a1" }),
  );
  expect(child.FROGG_HOME).toBeUndefined();
  expect(child.ACME_NODE_ENV).toBeUndefined();
  expect(child.FROGG_AGENT_ID).toBe("a1");
  expect(child.ACME_AGENT_ID).toBe("a1");
});

test("self-update install detection uses brand.id and brand.cliName", () => {
  expect(resolveInstallDir({}, "linux")).toBe(path.join(os.homedir(), ".local", "share", "acme"));
  const installDir = scratch();
  const root = path.join(installDir, "versions", "1.0.0");
  mkdirSync(path.join(root, "bin"), { recursive: true });
  mkdirSync(path.join(installDir, "current"));
  writeFileSync(path.join(root, "bin", "acme"), "");
  writeFileSync(path.join(root, "main.js"), "");
  const info = describeDaemonInstall({
    env: { FROGG_INSTALL_DIR: installDir },
    desktopManaged: false,
    moduleUrl: pathToFileURL(path.join(root, "main.js")).href,
    platform: "linux",
  });
  expect(info.cliLauncher).toBe(path.join(root, "bin", "acme"));
});

test("hook commands fall back to the brand CLI and read the brand's variables", () => {
  const event = claudeAgentHookProvider.events[0]!;
  const shell = buildAgentHookShellCommand(claudeAgentHookProvider, event);
  expect(shell).toContain('"${ACME_HOOK_CLI:-acme}" hooks claude');
  expect(shell).toContain('[ -n "$ACME_TERMINAL_ID" ]');
  expect(shell).not.toContain("frogg");
  const windows = buildAgentHookWindowsCommand(claudeAgentHookProvider, event);
  expect(windows).toContain("if defined ACME_TERMINAL_ID");
  expect(windows).toContain("else (acme hooks claude");
});

test("the opencode plugin is per brand and replaces the old shared file", () => {
  const configDir = scratch();
  const legacy = path.join(configDir, "plugins", "frogg-terminal-activity.js");
  mkdirSync(path.dirname(legacy), { recursive: true });
  writeFileSync(legacy, buildOpenCodePluginSource("frogg", "FROGG"));

  const result = installAgentHooks(opencodeAgentHookProvider, { configDir });
  expect(result.configPath).toBe(path.join(configDir, "plugins", "acme-terminal-activity.js"));
  const source = readFileSync(result.configPath, "utf8");
  expect(source).toContain('Bun.spawn(["acme", "hooks", "opencode", event]');
  expect(source).toContain("process.env.ACME_TERMINAL_ID");
  expect(existsSync(legacy)).toBe(false);
});

test("a stock Frogg plugin that is not the old shared source is left alone", () => {
  const configDir = scratch();
  const stock = path.join(configDir, "plugins", "frogg-terminal-activity.js");
  mkdirSync(path.dirname(stock), { recursive: true });
  writeFileSync(stock, "// user edited\n");
  installAgentHooks(opencodeAgentHookProvider, { configDir });
  expect(readFileSync(stock, "utf8")).toBe("// user edited\n");
});

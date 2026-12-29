import { promises as fs } from "node:fs";
import path from "node:path";
import pino from "pino";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_PLUGIN_POLICY,
  PluginService,
  type PluginBrandPolicy,
  type PluginServiceEvent,
} from "./plugin-service.js";
import { generatePluginRepoKeyPair } from "./signing.js";
import {
  greetCode,
  startFixtureRepo,
  tempDir,
  writeFixturePlugin,
  type FixtureRepo,
} from "./test-fixtures.js";

const logger = pino({ level: "silent" });
const cleanups: (() => Promise<unknown>)[] = [];
afterEach(async () => {
  for (const fn of cleanups.splice(0).toReversed()) await fn();
});

async function setup(
  opts: {
    policy?: Partial<PluginBrandPolicy>;
    brandRepo?: boolean;
    localLinking?: boolean;
    host?: ConstructorParameters<typeof PluginService>[0]["host"];
  } = {},
) {
  const official = await startFixtureRepo();
  cleanups.push(() => official.close());
  let brand: FixtureRepo | null = null;
  if (opts.brandRepo) {
    brand = await startFixtureRepo();
    cleanups.push(() => brand!.close());
  }
  const home = await tempDir("frogg-plugins-home-");
  cleanups.push(() => fs.rm(home, { recursive: true, force: true }));
  const events: PluginServiceEvent[] = [];
  const make = () => {
    const service = new PluginService({
      froggHome: home,
      logger,
      officialRepo: { name: "Official", url: official.url, publicKey: official.keys.publicKey },
      policy: {
        ...DEFAULT_PLUGIN_POLICY,
        ...(brand
          ? { repos: [{ name: "Brand", url: brand.url, publicKey: brand.keys.publicKey }] }
          : {}),
        ...opts.policy,
      },
      localLinking: opts.localLinking,
      host: opts.host,
      autoUpdateIntervalMs: 0,
      devReloadDebounceMs: 50,
    });
    service.onEvent((e) => events.push(e));
    cleanups.push(() => service.stop());
    return service;
  };
  return { official, brand, home, events, service: make(), make };
}

describe("PluginService install flow", () => {
  it("installs from a signed repo, runs the plugin and persists state", async () => {
    const { official, service, home, events, make } = await setup();
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    await service.start();

    const catalog = await service.getCatalog();
    expect(catalog.plugins.map((p) => p.id)).toEqual(["fx.hello"]);
    expect(catalog.plugins[0]!.latest?.version).toBe("1.0.0");

    await expect(
      service.install({ id: "fx.hello", repoUrl: official.url, grantedCapabilities: ["rpc"] }),
    ).rejects.toMatchObject({ code: "forbidden" });

    const installed = await service.install({
      id: "fx.hello",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    expect(installed).toMatchObject({
      id: "fx.hello",
      version: "1.0.0",
      status: "active",
      source: "official",
    });
    expect(await service.callRpc("fx.hello", "fx.greet", { a: 1 })).toEqual({
      tag: "1.0.0",
      params: { a: 1 },
    });
    expect(events).toContainEqual({
      type: "plugins.changed",
      payload: { pluginId: "fx.hello", reason: "installed" },
    });

    const state = JSON.parse(await fs.readFile(path.join(home, "plugins", "state.json"), "utf8"));
    expect(state.installed["fx.hello"]).toMatchObject({ version: "1.0.0", enabled: true });

    // Survives a restart.
    await service.stop();
    const again = make();
    await again.start();
    expect(again.list().plugins[0]).toMatchObject({ id: "fx.hello", status: "active" });

    await again.setEnabled("fx.hello", false);
    await expect(again.callRpc("fx.hello", "fx.greet", {})).rejects.toMatchObject({
      code: "not_active",
    });
    await again.setEnabled("fx.hello", true);

    await again.uninstall("fx.hello");
    expect(again.list().plugins).toEqual([]);
    expect(await again.hasInstalledFiles("fx.hello", "1.0.0")).toBe(false);
  });

  it("lets a plugin register its providers with the host", async () => {
    const providers = { register: vi.fn(async () => {}), unregister: vi.fn(async () => {}) };
    const { official, service } = await setup({ host: { version: "1.0.0", providers } });
    const code = `export default async function activate(ctx) {
      await ctx.providers.register({ id: "mine", extends: "acp", label: "Mine", command: ["x"] });
    }`;
    const capabilities = ["process.spawn"];
    await official.publish([
      { id: "fx.prov", version: "1.0.0", apiVersion: 2, capabilities, code },
    ]);
    await service.start();
    await service.install({
      id: "fx.prov",
      repoUrl: official.url,
      grantedCapabilities: capabilities,
    });
    expect(service.list().plugins[0]).toMatchObject({ status: "active" });
    expect(providers.register).toHaveBeenCalledOnce();
  });

  it("collects a plugin's log lines and hands waiting readers the next one", async () => {
    const { official, service } = await setup();
    const code = `export default function activate(ctx) {
      ctx.log.info("booted", { port: 1 });
      ctx.rpc.handle("fx.say", async () => { ctx.log.error("said it"); return {}; });
    }`;
    await official.publish([{ id: "fx.log", version: "1.0.0", capabilities: ["rpc"], code }]);
    await service.start();
    await service.install({
      id: "fx.log",
      repoUrl: official.url,
      grantedCapabilities: ["rpc"],
    });
    const boot = await service.getLogs("fx.log");
    expect(boot.entries.map((e) => [e.level, e.message])).toEqual([
      ["info", "booted"],
      ["info", "started v1.0.0"],
    ]);
    expect(boot.entries[0]!.detail).toBe('{"port":1}');

    const next = service.getLogs("fx.log", boot.next, 5_000);
    await service.callRpc("fx.log", "fx.say", {});
    expect((await next).entries).toMatchObject([{ level: "error", message: "said it" }]);

    await service.uninstall("fx.log");
    await expect(service.getLogs("fx.log")).rejects.toMatchObject({
      code: "not_found",
    });
  });

  it("updates, requiring consent for added capabilities", async () => {
    const { official, service } = await setup();
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    await service.start();
    await service.install({
      id: "fx.hello",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    await official.publish([
      { id: "fx.hello", version: "1.1.0", capabilities: ["rpc", "ui.contribute", "network"] },
    ]);

    await service.getCatalog(true);
    expect(service.list().plugins[0]!.updateAvailable).toBe("1.1.0");
    await expect(service.update({ id: "fx.hello" })).rejects.toMatchObject({
      code: "consent_required",
      capabilities: ["network"],
    });
    const updated = await service.update({ id: "fx.hello", grantedCapabilities: ["network"] });
    expect(updated).toMatchObject({ version: "1.1.0", status: "active" });
    expect(await service.callRpc("fx.hello", "fx.greet", null)).toMatchObject({ tag: "1.1.0" });
    expect(await service.hasInstalledFiles("fx.hello", "1.0.0")).toBe(false);
  });

  it("rejects a repo whose signature does not verify", async () => {
    const { official, service } = await setup();
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    // Re-sign with a different key: the pinned key no longer matches.
    const other = generatePluginRepoKeyPair();
    const { signPluginIndexFile } = await import("./tooling.js");
    await signPluginIndexFile(path.join(official.outDir, "index.json"), other.privateKey);
    await service.start();
    const catalog = await service.getCatalog(true);
    expect(catalog.plugins).toEqual([]);
    expect(catalog.repos[0]!.error).toMatch(/Signature/);
    await expect(
      service.install({
        id: "fx.hello",
        repoUrl: official.url,
        grantedCapabilities: ["rpc", "ui.contribute"],
      }),
    ).rejects.toMatchObject({ code: "signature_invalid" });
  });

  it("rejects a tarball whose sha256 does not match", async () => {
    const { official, service } = await setup();
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    const tgz = path.join(official.outDir, "fx.hello-1.0.0.tgz");
    await fs.appendFile(tgz, "tamper");
    await service.start();
    await expect(
      service.install({
        id: "fx.hello",
        repoUrl: official.url,
        grantedCapabilities: ["rpc", "ui.contribute"],
      }),
    ).rejects.toMatchObject({ code: "hash_mismatch" });
    expect(service.list().plugins).toEqual([]);
  });

  it("rejects a tarball whose manifest does not match the index entry", async () => {
    const { official, service } = await setup();
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    const indexFile = path.join(official.outDir, "index.json");
    const index = JSON.parse(await fs.readFile(indexFile, "utf8"));
    index.plugins[0].versions[0].capabilities = ["rpc"];
    await fs.writeFile(indexFile, JSON.stringify(index));
    const { signPluginIndexFile } = await import("./tooling.js");
    await signPluginIndexFile(indexFile, official.keys.privateKey);
    await service.start();
    await expect(
      service.install({ id: "fx.hello", repoUrl: official.url, grantedCapabilities: ["rpc"] }),
    ).rejects.toMatchObject({ code: "manifest_mismatch" });
  });

  it("contains a plugin that throws on activate or in an RPC", async () => {
    const { official, service } = await setup();
    await official.publish([
      {
        id: "fx.boom",
        version: "1.0.0",
        code: "export default function () { throw new Error('kaboom'); }",
      },
      {
        id: "fx.rpcfail",
        version: "1.0.0",
        code: "export default function (ctx) { ctx.rpc.handle('x', () => { throw new Error('bad'); }); }",
      },
    ]);
    await service.start();
    const boom = await service.install({
      id: "fx.boom",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    expect(boom).toMatchObject({ status: "error", error: "kaboom" });
    await service.install({
      id: "fx.rpcfail",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    await expect(service.callRpc("fx.rpcfail", "x", null)).rejects.toMatchObject({
      code: "plugin_error",
      message: "bad",
    });
    await expect(service.callRpc("fx.rpcfail", "missing", null)).rejects.toMatchObject({
      code: "not_found",
    });
  });

  it("gates ctx by granted capabilities and exposes contributions and settings", async () => {
    const { official, service } = await setup();
    const code = `export default function (ctx) {
      ctx.rpc.handle("fx.probe", async () => ({
        hasAgents: ctx.agents !== undefined,
        hasSettings: ctx.settings !== undefined,
        heading: await ctx.settings.get("heading"),
      }));
      ctx.ui.setBadge("notes", "3");
    }`;
    await official.publish([
      {
        id: "fx.notes",
        version: "1.0.0",
        code,
        capabilities: ["rpc", "ui.contribute", "settings.store"],
        contributes: {
          panels: [{ id: "notes", title: "Notes", kind: "markdown" }],
          settings: [
            { key: "heading", title: "Heading", type: "string" },
            { key: "token", title: "Token", type: "secret" },
          ],
        },
      },
    ]);
    await service.start();
    await service.install({
      id: "fx.notes",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute", "settings.store"],
    });
    await service.setSettings("fx.notes", { heading: "Pinned", token: "s3cret" });
    expect(await service.callRpc("fx.notes", "fx.probe", null)).toEqual({
      hasAgents: false,
      hasSettings: true,
      heading: "Pinned",
    });
    expect(await service.getSettings("fx.notes")).toMatchObject({
      values: { heading: "Pinned", token: "" },
    });
    await expect(service.setSettings("fx.notes", { heading: 5 })).rejects.toMatchObject({
      code: "invalid_request",
    });
    await expect(service.setSettings("fx.notes", { other: "x" })).rejects.toMatchObject({
      code: "invalid_request",
    });
    const [contrib] = service.getContributions();
    expect(contrib).toMatchObject({
      pluginId: "fx.notes",
      panels: [{ id: "notes" }],
      badges: { notes: "3" },
    });
  });
});

describe("PluginService brand policy", () => {
  it("filters and blocks by allow/deny globs", async () => {
    const { official, service } = await setup({ policy: { allow: ["fx.*"], deny: ["fx.bad"] } });
    await official.publish([
      { id: "fx.good", version: "1.0.0" },
      { id: "fx.bad", version: "1.0.0" },
      { id: "other.thing", version: "1.0.0" },
    ]);
    await service.start();
    expect((await service.getCatalog()).plugins.map((p) => p.id)).toEqual(["fx.good"]);
    await expect(
      service.install({
        id: "fx.bad",
        repoUrl: official.url,
        grantedCapabilities: ["rpc", "ui.contribute"],
      }),
    ).rejects.toMatchObject({ code: "forbidden" });
  });

  it("disables everything when plugins are off", async () => {
    const { service } = await setup({ policy: { enabled: false } });
    await service.start();
    expect(service.enabled).toBe(false);
    expect(service.list()).toMatchObject({ plugins: [], policy: { enabled: false } });
    expect(() => service.listRepos()).toThrow(/disabled/);
  });

  it("omits the official repo when the brand turns it off, and lists brand repos", async () => {
    const { service, brand } = await setup({ policy: { officialRepo: false }, brandRepo: true });
    await service.start();
    expect(service.listRepos().map((r) => [r.tier, r.url, r.removable])).toEqual([
      ["brand", brand!.url, false],
    ]);
  });

  it("allows user repos only when the brand does, pinning the key on first use", async () => {
    const locked = await setup();
    await locked.service.start();
    const userRepo = await startFixtureRepo();
    cleanups.push(() => userRepo.close());
    await userRepo.publish([{ id: "fx.user", version: "1.0.0" }]);
    await expect(locked.service.addRepo({ url: userRepo.url })).rejects.toMatchObject({
      code: "forbidden",
    });

    const open = await setup({ policy: { allowUserRepos: true } });
    await open.service.start();
    const repo = await open.service.addRepo({ url: userRepo.url });
    expect(repo).toMatchObject({
      tier: "user",
      publicKey: userRepo.keys.publicKey,
      removable: true,
      name: "Fixture repo",
    });
    await expect(open.service.addRepo({ url: userRepo.url })).rejects.toMatchObject({
      code: "already_installed",
    });
    const other = await startFixtureRepo();
    cleanups.push(() => other.close());
    await other.publish([{ id: "fx.o", version: "1.0.0" }]);
    await expect(
      open.service.addRepo({ url: other.url, publicKey: generatePluginRepoKeyPair().publicKey }),
    ).rejects.toMatchObject({ code: "signature_invalid" });
    await open.service.install({
      id: "fx.user",
      repoUrl: userRepo.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    expect(open.service.list().plugins[0]).toMatchObject({ source: "user" });
    await open.service.removeRepo(userRepo.url);
    expect(open.service.listRepos().map((r) => r.tier)).toEqual(["official"]);
  });

  it("forbids local linking on stable builds and when the brand does", async () => {
    const stable = (await setup()).service;
    await stable.start();
    expect(stable.getPolicy().developerModeEnabled).toBe(false);
    await expect(stable.devLink("/tmp/x")).rejects.toMatchObject({ code: "forbidden" });

    const { service } = await setup({ policy: { developerMode: "forbidden" }, localLinking: true });
    await service.start();
    expect(service.setDeveloperMode(true).developerModeEnabled).toBe(false);
    await expect(service.devLink("/tmp/x")).rejects.toMatchObject({ code: "forbidden" });
  });

  it("installs preinstalled plugins on start, preferring brand repos, and keeps them", async () => {
    const { brand, official, service } = await setup({
      brandRepo: true,
      policy: { preinstalled: [{ id: "acme.tool", version: "^1" }] },
    });
    await brand!.publish([{ id: "acme.tool", version: "1.2.0" }]);
    await brand!.publish([{ id: "acme.tool", version: "2.0.0" }]);
    await official.publish([{ id: "acme.tool", version: "1.9.0" }]);
    await service.start();
    await service.installPreinstalled();
    expect(service.list().plugins[0]).toMatchObject({
      id: "acme.tool",
      version: "1.2.0",
      source: "brand",
      preinstalled: true,
    });
    await expect(service.uninstall("acme.tool")).rejects.toMatchObject({ code: "forbidden" });

    // autoUpdate brand-repos: follows the preinstalled range, not 2.0.0.
    await brand!.publish([{ id: "acme.tool", version: "1.3.0" }]);
    expect(await service.runAutoUpdate()).toEqual(["acme.tool"]);
    expect(service.list().plugins[0]!.version).toBe("1.3.0");
  });

  it("auto-updates only brand-repo plugins in brand-repos mode", async () => {
    const { official, service } = await setup();
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    await service.start();
    await service.install({
      id: "fx.hello",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    await official.publish([{ id: "fx.hello", version: "1.1.0" }]);
    expect(await service.runAutoUpdate()).toEqual([]);
  });

  it("goes back to an older version and stays there while pinned", async () => {
    const { official, service } = await setup({ policy: { autoUpdate: "all" } });
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    await official.publish([{ id: "fx.hello", version: "1.1.0" }]);
    await service.start();
    await service.install({
      id: "fx.hello",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    const back = await service.update({ id: "fx.hello", version: "1.0.0", pinned: true });
    expect(back).toMatchObject({ version: "1.0.0", pinned: true, updateAvailable: null });
    expect(await service.runAutoUpdate()).toEqual([]);
    const open = await service.update({ id: "fx.hello", version: "1.0.0", pinned: false });
    expect(open).toMatchObject({ version: "1.0.0", pinned: false, updateAvailable: "1.1.0" });
    expect(await service.runAutoUpdate()).toEqual(["fx.hello"]);
  });

  it("auto-updates everything in all mode but never adds capabilities silently", async () => {
    const { official, service } = await setup({ policy: { autoUpdate: "all" } });
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    await service.start();
    await service.install({
      id: "fx.hello",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
    await official.publish([
      { id: "fx.hello", version: "1.1.0", capabilities: ["rpc", "ui.contribute", "network"] },
    ]);
    expect(await service.runAutoUpdate()).toEqual([]);
    await official.publish([{ id: "fx.hello", version: "1.1.0" }]);
    expect(await service.runAutoUpdate()).toEqual(["fx.hello"]);
  });
});

describe("PluginService owner policy", () => {
  async function installHello(official: FixtureRepo, service: PluginService) {
    await official.publish([{ id: "fx.hello", version: "1.0.0" }]);
    await service.start();
    await service.install({
      id: "fx.hello",
      repoUrl: official.url,
      grantedCapabilities: ["rpc", "ui.contribute"],
    });
  }

  it("defaults to brand values and persists owner overrides", async () => {
    const { service, make, events } = await setup();
    await service.start();
    expect(service.getPolicy()).toMatchObject({
      allowRemoteControl: true,
      autoUpdate: "brand-repos",
    });
    const policy = await service.setOwnerPolicy({ allowRemoteControl: false, autoUpdate: "off" });
    expect(policy).toMatchObject({ allowRemoteControl: false, autoUpdate: "off" });
    expect(events.at(-1)).toEqual({
      type: "plugins.changed",
      payload: { pluginId: null, reason: "policy" },
    });
    await service.stop();
    const again = make();
    await again.start();
    expect(again.getPolicy()).toMatchObject({ allowRemoteControl: false, autoUpdate: "off" });
  });

  it("rejects unknown auto-update modes", async () => {
    const { service } = await setup();
    await service.start();
    await expect(service.setOwnerPolicy({ autoUpdate: "sometimes" })).rejects.toMatchObject({
      code: "invalid_request",
    });
  });

  it("gates per-plugin remote control behind the owner master switch", async () => {
    const { official, service } = await setup();
    await installHello(official, service);
    await service.setRemoteControl("fx.hello", true);
    expect(service.isRemoteControlEnabled("fx.hello")).toBe(true);
    await service.setOwnerPolicy({ allowRemoteControl: false });
    expect(service.isRemoteControlEnabled("fx.hello")).toBe(false);
    await service.setOwnerPolicy({ allowRemoteControl: true });
    expect(service.isRemoteControlEnabled("fx.hello")).toBe(true);
  });

  it("auto-updates by the owner override mode", async () => {
    const { official, service } = await setup();
    await installHello(official, service);
    await official.publish([{ id: "fx.hello", version: "1.1.0" }]);
    expect(await service.runAutoUpdate()).toEqual([]);
    await service.setOwnerPolicy({ autoUpdate: "all" });
    expect(await service.runAutoUpdate()).toEqual(["fx.hello"]);
  });
});

describe("PluginService built-in features", () => {
  const feature = {
    capabilities: [],
    code: "export default function activate() {}",
    contributes: { features: ["companion"] },
  };

  it("unlocks a feature while an official plugin contributing it is enabled", async () => {
    const { official, service, events } = await setup();
    await official.publish([{ id: "frogg.companion", version: "1.0.0", ...feature }]);
    await service.start();
    expect(events.some((e) => e.type === "plugins.changed" && e.payload.reason === "loaded")).toBe(
      true,
    );
    expect(service.isFeatureUnlocked("companion")).toBe(false);
    expect(service.featurePluginSource("frogg.companion")).toEqual({
      id: "frogg.companion",
      repoUrl: official.url,
    });

    const installed = await service.install({
      id: "frogg.companion",
      repoUrl: official.url,
      grantedCapabilities: [],
    });
    expect(installed.features).toEqual(["companion"]);
    expect(service.isFeatureUnlocked("companion")).toBe(true);
    await service.setEnabled("frogg.companion", false);
    expect(service.isFeatureUnlocked("companion")).toBe(false);
  });

  it("ignores features from user-repo plugins", async () => {
    const { service } = await setup({ policy: { allowUserRepos: true } });
    await service.start();
    const userRepo = await startFixtureRepo();
    cleanups.push(() => userRepo.close());
    await userRepo.publish([{ id: "fx.unlock", version: "1.0.0", ...feature }]);
    await service.addRepo({ url: userRepo.url });
    await service.install({ id: "fx.unlock", repoUrl: userRepo.url, grantedCapabilities: [] });
    expect(service.isFeatureUnlocked("companion")).toBe(false);
  });

  it("offers no install source when the brand drops the official repo", async () => {
    const { service } = await setup({ policy: { officialRepo: false } });
    expect(service.featurePluginSource("frogg.companion")).toBeNull();
  });
});

describe("PluginService dev links", () => {
  it("links a local folder and hot-reloads on change", async () => {
    const { service } = await setup({ localLinking: true });
    await service.start();
    const root = await tempDir("frogg-plugin-dev-");
    cleanups.push(() => fs.rm(root, { recursive: true, force: true }));
    const dir = await writeFixturePlugin(root, {
      id: "fx.dev",
      version: "0.1.0",
      code: greetCode("one"),
    });

    await expect(service.devLink("relative/path")).rejects.toMatchObject({
      code: "invalid_request",
    });
    const linked = await service.devLink(dir);
    expect(linked).toMatchObject({ id: "fx.dev", source: "dev", devPath: dir, status: "active" });
    expect(await service.callRpc("fx.dev", "fx.greet", null)).toMatchObject({ tag: "one" });

    await fs.writeFile(path.join(dir, "dist", "daemon.js"), greetCode("two"));
    const greet = () =>
      service.callRpc("fx.dev", "fx.greet", null).then(
        (r) => (r as { tag?: string }).tag,
        () => null,
      );
    await expect.poll(greet, { timeout: 5000, interval: 50 }).toBe("two");

    await service.devUnlink("fx.dev");
    expect(service.list().plugins).toEqual([]);
  });

  it("stops a link the Rust daemon removed and runs one it handed over", async () => {
    const { service, home } = await setup({ localLinking: true });
    await service.start();
    const root = await tempDir("frogg-plugin-dev-");
    cleanups.push(() => fs.rm(root, { recursive: true, force: true }));
    const dir = await writeFixturePlugin(root, {
      id: "fx.dev",
      version: "0.1.0",
      code: greetCode("one"),
    });
    const file = path.join(home, "plugins", "state.json");
    const write = (devLinks: unknown[]) =>
      fs.writeFile(file, JSON.stringify({ version: 1, installed: {}, devLinks }));

    await fs.mkdir(path.dirname(file), { recursive: true });
    await write([{ path: dir }]);
    await service.syncFromState("fx.dev");
    expect(await service.callRpc("fx.dev", "fx.greet", null)).toMatchObject({ tag: "one" });
    await write([]);
    await service.syncFromState();
    expect(service.list().plugins).toEqual([]);
  });
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { BrandManifestSchema, resolveBrandManifest } from "./schema.js";
import { brandEnv, matchesBrand, normalizeBrandEnvironment, storageKey } from "./identity.js";
import { daemonArtifactName } from "./artifacts.js";
import { isModelAllowed, isProviderAllowed } from "./provider-policy.js";

const minimal = {
  schemaVersion: 1,
  id: "acme",
  name: "Acme Studio",
  applicationId: "com.acme.studio",
  daemonPort: 10099,
  assets: { icon: "./icon.png" },
};

test("custom defaults have independent identities and no upstream services", () => {
  const brand = resolveBrandManifest(minimal);
  assert.equal(brand.homeDir, ".acme");
  assert.equal(brand.desktopBinaryName, "acme-desktop");
  assert.notEqual(brand.desktopBinaryName, brand.cliName);
  assert.equal(brand.scheme, "acme");
  assert.equal(brand.serviceName, "acme-daemon");
  assert.equal(brand.envPrefix, "ACME");
  assert.equal(brand.distribution.updateMode, "disabled");
  assert.equal(brand.distribution.releaseBase, null);
  assert.equal(brand.services.pairingUrl, null);
  assert.equal(brand.services.collectorUrl, null);
  assert.equal(brand.services.bugReports, null);
  assert.equal(brand.distribution.iosStoreId, null);
  assert.equal(brand.next.enabled, false);
  assert.equal(brand.links.docs, null);
  assert.equal(storageKey(brand, "settings"), "com.acme.studio:settings");
});
test("installer presentation defaults to the dark palette and accepts overrides", () => {
  const brand = resolveBrandManifest({
    ...minimal,
    colors: {
      dark: {
        accent: "#c4b5fd",
        accentForeground: "#27143d",
        background: "#20152e",
        foreground: "#faf5ff",
      },
    },
  });
  assert.equal(brand.installer.colors.background, "#20152e");
  assert.equal(brand.installer.colors.accent, "#c4b5fd");
  assert.equal(brand.installer.copy.ready, "Acme Studio is ready");
  const custom = resolveBrandManifest({
    ...minimal,
    installer: {
      tagline: "Build with {name}",
      colors: { success: "#00ff00" },
      copy: { installing: "Setting up {name}" },
    },
  });
  assert.equal(custom.installer.tagline, "Build with Acme Studio");
  assert.equal(custom.installer.colors.success, "#00ff00");
  assert.equal(custom.installer.copy.installing, "Setting up Acme Studio");
  for (const installer of [
    { colors: { success: "green" } },
    { copy: { unknown: "x" } },
    { tagline: "x".repeat(81) },
  ]) {
    assert.equal(BrandManifestSchema.safeParse({ ...minimal, installer }).success, false);
  }
  assert.throws(
    () =>
      resolveBrandManifest({
        ...minimal,
        installer: { colors: { background: "#ffffff", foreground: "#fefefe" } },
      }),
    /installer colors require text contrast/,
  );
});

test("invalid identity, unsupported version, unknown fields and bad contrast are rejected", () => {
  for (const patch of [
    { id: "../frogg" },
    { applicationId: "not-valid" },
    { daemonPort: 99999 },
    { schemaVersion: 2 },
    { secret: "not-a-brand-field" },
  ]) {
    assert.equal(BrandManifestSchema.safeParse({ ...minimal, ...patch }).success, false);
  }
  assert.throws(
    () =>
      resolveBrandManifest({
        ...minimal,
        colors: {
          light: {
            accent: "#ffffff",
            accentForeground: "#ffffff",
            background: "#ffffff",
            foreground: "#000000",
          },
        },
      }),
    /contrast/,
  );
});
test("updates require a source and signed mode requires a public key", () => {
  assert.throws(
    () =>
      resolveBrandManifest({
        ...minimal,
        distribution: { updates: "github-release" },
      }),
    /repository/,
  );
  assert.throws(
    () =>
      resolveBrandManifest({
        ...minimal,
        distribution: { updates: "tauri-signed", repository: "acme/studio" },
      }),
    /updaterPublicKey/,
  );
  const brand = resolveBrandManifest({
    ...minimal,
    distribution: { repository: "acme/studio" },
  });
  assert.equal(brand.distribution.releasesApi, "https://api.github.com/repos/acme/studio/releases");
});
test("custom home selection ignores inherited Frogg homes", () => {
  const brand = resolveBrandManifest(minimal);
  assert.equal(brandEnv(brand, { FROGG_HOME: "/frogg" }, "HOME"), undefined);
  assert.equal(brandEnv(brand, { ACME_HOME: " /acme " }, "HOME"), "/acme");
  const official = resolveBrandManifest({
    ...minimal,
    id: "frogg",
    envPrefix: "FROGG",
  });
  assert.equal(brandEnv(official, { FROGG_HOME: "/official" }, "HOME"), "/official");
});

test("normalizes branded environment variables to internal names", () => {
  const brand = resolveBrandManifest(minimal);
  const env: Record<string, string | undefined> = { ACME_LISTEN: "0.0.0.0:1234" };
  normalizeBrandEnvironment(brand, env);
  assert.equal(env.FROGG_LISTEN, "0.0.0.0:1234");
});

test("branded normalization rejects the legacy FROGG namespace", () => {
  const brand = resolveBrandManifest(minimal);
  const env: Record<string, string | undefined> = {
    ACME_LISTEN: "0.0.0.0:1234",
    FROGG_LISTEN: "127.0.0.1:1",
  };
  normalizeBrandEnvironment(brand, env);
  assert.equal(env.FROGG_LISTEN, "0.0.0.0:1234");
  const unset: Record<string, string | undefined> = { FROGG_LISTEN: "127.0.0.1:1" };
  normalizeBrandEnvironment(brand, unset);
  assert.equal(unset.FROGG_LISTEN, undefined);
});
test("management accepts legacy metadata only for Frogg and rejects other products", () => {
  const brand = resolveBrandManifest(minimal);
  assert.equal(matchesBrand(brand, null), false);
  assert.equal(matchesBrand(brand, { id: "other", applicationId: brand.applicationId }), false);
  assert.equal(matchesBrand(brand, { id: brand.id, applicationId: brand.applicationId }), true);
  assert.equal(matchesBrand({ id: "frogg", applicationId: "app.frogg.frogg" }, null), true);
});
test("artifact names carry the selected brand across daemon targets", () => {
  const brand = resolveBrandManifest(minimal);
  assert.equal(
    daemonArtifactName(brand, "1.2.3", "win", "arm64"),
    "acme-daemon-1.2.3-win-arm64.zip",
  );
  assert.equal(
    daemonArtifactName(brand, "1.2.3", "linux", "x64"),
    "acme-daemon-1.2.3-linux-x64.tar.gz",
  );
});
test("project browsing starts at the brand's directory when it names one", () => {
  assert.equal(resolveBrandManifest(minimal).projects.defaultDirectory, "~");
  assert.equal(resolveBrandManifest({ ...minimal, projects: {} }).projects.defaultDirectory, "~");
  assert.equal(
    resolveBrandManifest({ ...minimal, projects: { defaultDirectory: "/srv/projects" } }).projects
      .defaultDirectory,
    "/srv/projects",
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, projects: { defaultDirectory: "" } }),
    /defaultDirectory/,
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, projects: { root: "/srv/projects" } }),
    /projects/,
  );
});

test("local pairing links ask for confirmation unless a brand opts in", () => {
  assert.equal(resolveBrandManifest(minimal).pairing.autoConfirmLocal, false);
  assert.equal(
    resolveBrandManifest({ ...minimal, pairing: { autoConfirmLocal: true } }).pairing
      .autoConfirmLocal,
    true,
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, pairing: { autoConfirm: true } }),
    /pairing/,
  );
});
test("a brand can ship host settings sections hidden", () => {
  assert.deepEqual(resolveBrandManifest(minimal).hostSettings.hiddenSections, []);
  assert.deepEqual(
    resolveBrandManifest({
      ...minimal,
      hostSettings: { hiddenSections: ["pair-device", "agents"] },
    }).hostSettings.hiddenSections,
    ["pair-device", "agents"],
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, hostSettings: { hiddenSections: ["nonsense"] } }),
    /hiddenSections/,
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, hostSettings: { hidden: ["agents"] } }),
    /hostSettings/,
  );
});

test("branded distributions default the daemon locked down; upstream stays open", () => {
  assert.deepEqual(resolveBrandManifest(minimal).daemon, {
    bind: "loopback",
    bindHost: "127.0.0.1",
    workspaceServicesBind: "loopback",
    workspaceServicesBindHost: "127.0.0.1",
    claimMode: true,
    trustLan: false,
    claimScope: "any",
    providerUpdateChecks: true,
  });
  assert.deepEqual(resolveBrandManifest({ ...minimal, id: "frogg" }).daemon, {
    bind: "all",
    bindHost: "0.0.0.0",
    workspaceServicesBind: "loopback",
    workspaceServicesBindHost: "127.0.0.1",
    claimMode: false,
    trustLan: true,
    claimScope: "any",
    providerUpdateChecks: true,
  });
  assert.deepEqual(
    resolveBrandManifest({ ...minimal, daemon: { bind: "all", claimMode: false } }).daemon,
    {
      bind: "all",
      bindHost: "0.0.0.0",
      workspaceServicesBind: "loopback",
      workspaceServicesBindHost: "127.0.0.1",
      claimMode: false,
      trustLan: false,
      claimScope: "any",
      providerUpdateChecks: true,
    },
  );
  assert.throws(() => resolveBrandManifest({ ...minimal, daemon: { bind: "lan" } }), /bind/);
});

test("a managed brand pins trustLan, claimScope and providerUpdateChecks", () => {
  const daemon = resolveBrandManifest({
    ...minimal,
    daemon: { trustLan: true, claimScope: "local", providerUpdateChecks: false },
  }).daemon;
  assert.equal(daemon.trustLan, true);
  assert.equal(daemon.claimScope, "local");
  assert.equal(daemon.providerUpdateChecks, false);
  // Upstream can opt out of LAN trust too.
  assert.equal(
    resolveBrandManifest({ ...minimal, id: "frogg", daemon: { trustLan: false } }).daemon.trustLan,
    false,
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, daemon: { claimScope: "lan" } }),
    /claimScope/,
  );
});

test("a brand can opt workspace services back onto every interface", () => {
  const daemon = resolveBrandManifest({
    ...minimal,
    daemon: { workspaceServicesBind: "all" },
  }).daemon;
  assert.equal(daemon.workspaceServicesBind, "all");
  assert.equal(daemon.workspaceServicesBindHost, "0.0.0.0");
  // The daemon's own bind is unaffected by the workspace-service bind.
  assert.equal(daemon.bindHost, "127.0.0.1");
  assert.throws(
    () => resolveBrandManifest({ ...minimal, daemon: { workspaceServicesBind: "lan" } }),
    /workspaceServicesBind/,
  );
});

test("mobile defaults on and can be turned off", () => {
  assert.equal(resolveBrandManifest(minimal).mobile.enabled, true);
  assert.equal(
    resolveBrandManifest({ ...minimal, mobile: { enabled: false } }).mobile.enabled,
    false,
  );
});

test("guest access is off for every brand that does not turn it on", () => {
  const manifest = (id: string) =>
    JSON.parse(readFileSync(new URL(`../../../brands/${id}/brand.json`, import.meta.url), "utf8"));
  assert.equal(resolveBrandManifest(minimal).guestAccess.enabled, false);
  assert.equal(resolveBrandManifest({ ...minimal, guestAccess: {} }).guestAccess.enabled, false);
  assert.equal(resolveBrandManifest(manifest("example")).guestAccess.enabled, false);
  assert.equal(resolveBrandManifest(manifest("frogg")).guestAccess.enabled, false);
  assert.equal(
    resolveBrandManifest(manifest("frogg"), { daemon: "next" }).guestAccess.enabled,
    false,
  );
  assert.equal(
    resolveBrandManifest({ ...minimal, guestAccess: { enabled: true } }).guestAccess.enabled,
    true,
  );
  assert.throws(() => resolveBrandManifest({ ...minimal, guestAccess: { enabled: "yes" } }));
});

test("provider policy locks providers and keeps OpenCode's hosted models off for brands", () => {
  const open = resolveBrandManifest({ ...minimal, id: "frogg" }).providers;
  assert.deepEqual(open, { allowed: null, models: {} });
  assert.equal(isModelAllowed(open, ["opencode"], "opencode/big-pickle"), true);

  const branded = resolveBrandManifest({
    ...minimal,
    providers: { allowed: ["claude", "opencode"] },
  }).providers;
  assert.equal(isProviderAllowed(branded, "claude"), true);
  assert.equal(isProviderAllowed(branded, "codex"), false);
  assert.equal(isModelAllowed(branded, ["opencode"], "opencode/big-pickle"), false);
  assert.equal(isModelAllowed(branded, ["opencode"], "ollama/llama3.1:8b"), true);
  // A derived profile inherits the policy of the provider it extends.
  assert.equal(isModelAllowed(branded, ["local-oc", "opencode"], "opencode/grok-code"), false);

  const local = resolveBrandManifest({
    ...minimal,
    providers: { models: { opencode: { allow: ["ollama/*", "lmstudio/*"] } } },
  }).providers;
  assert.equal(isModelAllowed(local, ["opencode"], "ollama/qwen3"), true);
  assert.equal(isModelAllowed(local, ["opencode"], "anthropic/claude-sonnet-5"), false);
  // Naming an OpenCode policy replaces the branded default.
  assert.equal(
    isModelAllowed(
      resolveBrandManifest({ ...minimal, providers: { models: { opencode: {} } } }).providers,
      ["opencode"],
      "opencode/big-pickle",
    ),
    true,
  );
  assert.throws(() => resolveBrandManifest({ ...minimal, providers: { allowed: [] } }), /allowed/);
});

test("the stable build resolves to the brand's identity", () => {
  const official = {
    ...minimal,
    id: "frogg",
    name: "frogg",
    applicationId: "app.frogg.frogg",
    daemonPort: 9999,
    distribution: { repository: "frogg-app/frogg" },
  };
  const brand = resolveBrandManifest(official);
  assert.equal(brand.id, "frogg");
  assert.equal(brand.channel, "stable");
  assert.equal(brand.channelBadge, false);
  assert.equal(brand.daemonPort, 9999);
  assert.equal(brand.homeDir, ".frogg");
  // Beta overrides never touch the stable build.
  const withOverrides = resolveBrandManifest({
    ...official,
    channels: { beta: { name: "frogg beta", daemonPort: 9989, badge: true } },
  });
  assert.equal(withOverrides.name, "frogg");
  assert.equal(withOverrides.daemonPort, 9999);
});

test("frogg beta moves only the client identity, with its pre-1.6.14-beta.2 names", () => {
  const official = {
    ...minimal,
    id: "frogg",
    name: "frogg",
    applicationId: "app.frogg.frogg",
    artifactPrefix: "frogg",
    daemonPort: 9999,
    distribution: { repository: "frogg-app/frogg", iosStoreId: "123" },
  };
  const stable = resolveBrandManifest(official);
  const beta = resolveBrandManifest(official, { channel: "beta" });
  assert.equal(beta.channel, "beta");
  assert.equal(beta.channelBadge, true);
  // The names frogg beta installs had, so electron-updater and Android update them in place.
  assert.equal(beta.id, "frogg-beta");
  assert.equal(beta.name, "frogg beta");
  assert.equal(beta.applicationId, "app.frogg.frogg.beta");
  assert.equal(beta.scheme, "frogg-beta");
  assert.equal(beta.desktopBinaryName, "frogg-beta");
  assert.equal(beta.artifactPrefix, "frogg-beta");
  assert.equal(beta.storagePrefix, "app.frogg.frogg.beta:");
  assert.equal(beta.distribution.iosStoreId, null);
  // One daemon: every daemon-facing key is the stable one.
  for (const key of [
    "daemonPort",
    "webPort",
    "cliName",
    "homeDir",
    "envPrefix",
    "serviceName",
    "launchdLabel",
    "daemonArtifactPrefix",
  ] as const)
    assert.equal(beta[key], stable[key], key);
  // Behaviour and Frogg Next follow the product, not the channel.
  assert.equal(beta.stockFrogg, true);
  assert.deepEqual(beta.next, stable.next);
  assert.deepEqual(beta.daemon, stable.daemon);
});

test("channels.beta overrides the client names and ignores old daemon keys", () => {
  const beta = resolveBrandManifest(
    {
      ...minimal,
      channels: {
        beta: {
          name: "Acme Preview",
          applicationId: "com.acme.preview",
          artifactPrefix: "Acme-Preview",
          badge: false,
          // COMPAT: written for the retired beta daemon.
          daemonPort: 9989,
          cliName: "acme-beta",
          homeDir: ".acme-beta",
        },
      },
    },
    { channel: "beta" },
  );
  const stable = resolveBrandManifest(minimal);
  assert.equal(beta.name, "Acme Preview");
  assert.equal(beta.applicationId, "com.acme.preview");
  assert.equal(beta.artifactPrefix, "Acme-Preview");
  assert.equal(beta.scheme, "acme-beta");
  assert.equal(beta.channelBadge, false);
  assert.equal(beta.daemonPort, stable.daemonPort);
  assert.equal(beta.cliName, stable.cliName);
  assert.equal(beta.homeDir, stable.homeDir);
  assert.throws(
    () =>
      resolveBrandManifest(
        { ...minimal, channels: { beta: { applicationId: minimal.applicationId } } },
        { channel: "beta" },
      ),
    /channels\.beta\.applicationId must differ/,
  );
});

test("the Frogg Next identity is derived for forks and overridable", () => {
  const next = resolveBrandManifest(minimal).next;
  assert.deepEqual(next, {
    enabled: false,
    name: "Acme Studio Next",
    applicationId: "com.acme.studio.next",
    scheme: "acme-next",
    userDataDir: "Acme Studio Next",
    artifactPrefix: "acme-next",
    desktopBinaryName: "acme-next",
    feedPrefix: "acme-next",
    daemon: {
      daemonPort: 10069,
      webPort: 10068,
      cliName: "acme-next",
      homeDir: ".acme-next",
      envPrefix: "ACME_NEXT",
      serviceName: "acme-next-daemon",
      launchdLabel: "com.acme.studio.next-daemon",
      daemonArtifactPrefix: "acme-next-daemon",
      installId: "acme-next",
    },
  });
  assert.equal(resolveBrandManifest({ ...minimal, id: "frogg" }).next.enabled, true);
  const custom = resolveBrandManifest({
    ...minimal,
    next: { enabled: true, name: "Acme Preview", artifactPrefix: "Acme-Preview" },
  }).next;
  assert.equal(custom.enabled, true);
  assert.equal(custom.name, "Acme Preview");
  assert.equal(custom.userDataDir, "Acme Preview");
  assert.equal(custom.artifactPrefix, "Acme-Preview");
  // COMPAT: the old distribution.froggNext flag still decides when next.enabled is unset.
  assert.equal(
    resolveBrandManifest({ ...minimal, distribution: { froggNext: true } }).next.enabled,
    true,
  );
  assert.equal(
    resolveBrandManifest({
      ...minimal,
      distribution: { froggNext: true },
      next: { enabled: false },
    }).next.enabled,
    false,
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, next: { applicationId: minimal.applicationId } }),
    /next\.applicationId must differ/,
  );
  assert.throws(() => resolveBrandManifest({ ...minimal, next: { channel: "beta" } }));
});

test("a Frogg Next daemon build moves every daemon key aside and keeps the client", () => {
  const stable = resolveBrandManifest({
    ...minimal,
    id: "frogg",
    applicationId: "app.frogg.frogg",
    daemonPort: 9999,
  });
  const next = resolveBrandManifest(
    { ...minimal, id: "frogg", applicationId: "app.frogg.frogg", daemonPort: 9999 },
    { daemon: "next" },
  );
  assert.equal(stable.daemonLine, "stable");
  assert.equal(next.daemonLine, "next");
  assert.deepEqual(
    {
      daemonPort: next.daemonPort,
      webPort: next.webPort,
      cliName: next.cliName,
      homeDir: next.homeDir,
      envPrefix: next.envPrefix,
      serviceName: next.serviceName,
      launchdLabel: next.launchdLabel,
      daemonArtifactPrefix: next.daemonArtifactPrefix,
      installId: next.installId,
      legacyFrogg: next.legacyFrogg,
    },
    {
      daemonPort: 9969,
      webPort: 9968,
      cliName: "frogg-next",
      homeDir: ".frogg-next",
      envPrefix: "FROGG_NEXT",
      serviceName: "frogg-next-daemon",
      launchdLabel: "app.frogg.frogg.next-daemon",
      daemonArtifactPrefix: "frogg-next-daemon",
      // Its own install root, ~/.local/share/frogg-next, never the stable daemon's.
      installId: "frogg-next",
      // No second `frogg` launcher or Frogg-*-daemon bundle names to shadow the stable daemon's.
      legacyFrogg: false,
    },
  );
  // The client identity and the Frogg Next client block are the stable build's.
  assert.equal(next.id, stable.id);
  assert.equal(next.applicationId, stable.applicationId);
  assert.deepEqual(next.next, stable.next);
  assert.equal(
    daemonArtifactName(next, "1.6.14-next.4", "linux", "x64"),
    "frogg-next-daemon-1.6.14-next.4-linux-x64.tar.gz",
  );
  // The daemon keys never land on the stable daemon's.
  assert.throws(
    () => resolveBrandManifest({ ...minimal, next: { daemonPort: minimal.daemonPort } }),
    /next\.daemonPort\b.*must differ/,
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, next: { daemonPort: 10098 } }),
    /next\.daemonPort\b.*must differ/,
  );
  assert.throws(
    () => resolveBrandManifest({ ...minimal, next: { homeDir: ".acme" } }),
    /next\.homeDir must differ/,
  );
  // A Frogg Next daemon is built from the stable client channel only.
  assert.throws(() => resolveBrandManifest(minimal, { channel: "beta", daemon: "next" }));
});

test("the login service description carries each line's brand", () => {
  const frogg = { ...minimal, id: "frogg", name: "Frogg", applicationId: "app.frogg.frogg" };
  assert.equal(resolveBrandManifest(frogg).serviceDescription, "Frogg daemon (Frogg)");
  assert.equal(
    resolveBrandManifest(frogg, { channel: "beta" }).serviceDescription,
    "Frogg Beta daemon (Frogg Beta)",
  );
  assert.equal(
    resolveBrandManifest(frogg, { daemon: "next" }).serviceDescription,
    "Frogg Next daemon (Frogg Next)",
  );
  assert.equal(
    resolveBrandManifest({ ...frogg, next: { name: "Tadpole" } }, { daemon: "next" })
      .serviceDescription,
    "Tadpole daemon (Tadpole)",
  );
});

test("plugins block defaults and overrides", () => {
  const defaults = resolveBrandManifest(minimal).plugins;
  assert.deepEqual(defaults, {
    enabled: true,
    officialRepo: true,
    repos: [],
    allowUserRepos: false,
    developerMode: "allowed",
    allow: [],
    deny: [],
    preinstalled: [],
    autoUpdate: "brand-repos",
    remoteControl: "allowed",
  });
  const key = Buffer.alloc(32, 7).toString("base64");
  const custom = resolveBrandManifest({
    ...minimal,
    plugins: {
      officialRepo: false,
      repos: [
        { name: "Acme internal", url: "https://plugins.acme.test/index.json", publicKey: key },
      ],
      developerMode: "forbidden",
      allow: ["acme.*"],
      preinstalled: [{ id: "acme.jira-links", version: "^1" }, { id: "acme.other" }],
      autoUpdate: "off",
    },
  }).plugins;
  assert.equal(custom.officialRepo, false);
  assert.equal(custom.repos[0]?.publicKey, key);
  assert.equal(custom.developerMode, "forbidden");
  assert.deepEqual(custom.preinstalled, [
    { id: "acme.jira-links", version: "^1" },
    { id: "acme.other", version: null },
  ]);
  assert.throws(() =>
    resolveBrandManifest({
      ...minimal,
      plugins: { repos: [{ name: "x", url: "https://x.test/index.json", publicKey: "short" }] },
    }),
  );
  assert.throws(() => resolveBrandManifest({ ...minimal, plugins: { autoUpdate: "sometimes" } }));
});

test("a brand can default bug reports to a self-hosted tracker, without secrets", () => {
  const brand = resolveBrandManifest({
    ...minimal,
    services: {
      bugReports: { type: "gitlab", baseUrl: "https://git.example.test", project: "team/app" },
    },
  });
  assert.deepEqual(brand.services.bugReports, {
    type: "gitlab",
    baseUrl: "https://git.example.test",
    project: "team/app",
  });
  const withToken = BrandManifestSchema.safeParse({
    ...minimal,
    services: {
      bugReports: {
        type: "gitlab",
        baseUrl: "https://git.example.test",
        project: "team/app",
        token: "secret",
      },
    },
  });
  assert.equal(withToken.success, false);
});

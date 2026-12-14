import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, expect, test, vi } from "vitest";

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
    }),
  };
});
import { brand } from "@frogg/branding";
import { resolveFroggHomePath } from "../../utils/frogg-home.js";
import { readBundleManifest, bundleAssetName, bundleLauncherPath } from "./self-update/bundle.js";
import { resolveReleaseSource, fetchReleases } from "./self-update/releases.js";
import { resolveInstallDir, setCurrentVersion } from "./self-update/layout.js";
import { resolveServicePlan } from "./service/plan.js";

const roots: string[] = [];
afterEach(() => roots.splice(0).forEach((root) => rmSync(root, { recursive: true, force: true })));
function scratch() {
  const root = mkdtempSync(path.join(os.tmpdir(), "brand isolation "));
  roots.push(root);
  return root;
}

test("homes, commands, artifacts and services use the independent identity", () => {
  expect(resolveFroggHomePath({ FROGG_HOME: "/foreign", ACME_HOME: "/own" })).toBe("/own");
  expect(resolveInstallDir({ FROGG_INSTALL_DIR: "/foreign", ACME_INSTALL_DIR: "/own" })).toBe(
    "/own",
  );
  expect(bundleAssetName("1.2.3", { platform: "linux", arch: "x64" })).toBe(
    "acme-daemon-1.2.3-linux-x64.tar.gz",
  );
  expect(bundleLauncherPath("/own", "win")).toBe(path.join("/own", "bin", "acme.cmd"));
  const plan = resolveServicePlan({
    platform: "linux",
    homeDir: "/user",
    env: {},
    command: { program: "/Acme Studio/bin/acme", args: ["daemon", "start"] },
    listen: "127.0.0.1:10099",
    froggHome: "/state with spaces",
  });
  expect(plan.label).toBe("acme-daemon");
  expect(plan.file?.contents).toContain('ExecStart="/Acme Studio/bin/acme"');
  expect(plan.file?.contents).toContain('Environment="ACME_HOME=/state with spaces"');
  expect(plan.file?.contents).not.toContain("FROGG_HOME");
});

test("legacy and foreign bundles fail before switching an installation", () => {
  const root = scratch();
  const version = path.join(root, "versions", "1.2.3");
  mkdirSync(path.join(version, "bin"), { recursive: true });
  const manifest = { version: "1.2.3", platform: "linux", arch: "x64" };
  writeFileSync(path.join(version, "manifest.json"), JSON.stringify(manifest));
  expect(() => setCurrentVersion(root, "1.2.3")).toThrow(/another product/);
  writeFileSync(
    path.join(version, "manifest.json"),
    JSON.stringify({ ...manifest, brand: { id: "frogg", applicationId: "app.frogg.frogg" } }),
  );
  expect(() => readBundleManifest(version)).toThrow(/another product/);
  writeFileSync(
    path.join(version, "manifest.json"),
    JSON.stringify({
      ...manifest,
      brand: { id: brand.id, applicationId: brand.applicationId },
      fingerprint: "cosmetic-change",
    }),
  );
  expect(readBundleManifest(version).version).toBe("1.2.3");
  expect(() => setCurrentVersion(root, "1.2.3")).not.toThrow();
});

test("disabled custom updates make no requests and inherit no Frogg endpoints", async () => {
  const source = resolveReleaseSource({
    FROGG_RELEASE_BASE: "https://github.com/frogg-app/frogg/releases",
  });
  expect(source.apiUrl).toBe("");
  expect(source.releaseBase).toBe("");
  const fetchImpl = vi.fn();
  await expect(fetchReleases(source, "acme", fetchImpl)).rejects.toThrow(/disabled/);
  expect(fetchImpl).not.toHaveBeenCalled();
});

test("CLI settings read the brand's own variables, not the upstream names", async () => {
  const { pairingQrEnabled } = await import("./pair.js");
  const { resolveNonInteractiveVoiceDefault } = await import("../onboard.js");
  const { resolveNonInteractiveAutostart } = await import("../onboard-autostart.js");
  const { resolveHubOrigin, resolveHubCredential } = await import("../hub/authority.js");
  const credentials = { active: () => null, get: () => null } as never;

  expect(pairingQrEnabled({ FROGG_PAIRING_QR: "0" })).toBe(true);
  expect(pairingQrEnabled({ ACME_PAIRING_QR: "0" })).toBe(false);
  expect(resolveNonInteractiveVoiceDefault({ ACME_VOICE: "0", FROGG_VOICE: "1" })).toBe(false);
  expect(resolveNonInteractiveAutostart({ FROGG_AUTOSTART: "1" })).toBeNull();
  expect(resolveNonInteractiveAutostart({ ACME_AUTOSTART: "1" })).toBe(true);
  expect(() =>
    resolveHubOrigin({ options: {}, env: { FROGG_HUB_URL: "https://x" }, credentials }),
  ).toThrow(/ACME_HUB_URL/);
  expect(
    resolveHubCredential({
      options: {},
      env: { ACME_HUB_API_KEY: "k" },
      credentials,
      origin: "https://x",
    }),
  ).toBe("k");
  // The dynamic imports pull in the onboarding and Hub command graphs.
}, 60_000);

test("the execution-service unit flag is written and read under the brand prefix", () => {
  const input = {
    platform: "linux" as const,
    homeDir: "/user",
    command: { program: "/bin/acme", args: ["daemon", "start"] },
    listen: "127.0.0.1:10099",
  };
  const plan = resolveServicePlan({ ...input, env: { ACME_EXECUTION_SERVICE: "1" } });
  expect(plan.file?.contents).toContain("Environment=ACME_EXECUTION_SERVICE=1");
  expect(plan.file?.contents).toContain("KillMode=process");
  expect(plan.file?.contents).not.toContain("FROGG_");
  const foreign = resolveServicePlan({ ...input, env: { FROGG_EXECUTION_SERVICE: "1" } });
  expect(foreign.file?.contents).not.toContain("EXECUTION_SERVICE");
});

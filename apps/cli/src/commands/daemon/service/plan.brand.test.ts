import path from "node:path";
import { expect, test, vi } from "vitest";

// Non-FROGG prefix: under the stock brand a hardcoded FROGG_ name is
// indistinguishable from `${brand.envPrefix}_…`.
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

import {
  DEFAULT_SERVICE_LISTEN,
  LEGACY_WINDOWS_TASK_NAME,
  WINDOWS_RUN_VALUE,
  resolveServicePlan,
  type ServicePlanInput,
} from "./plan.js";

const HOME_DIR = path.join("/scratch", "home", "dev");

function planInput(overrides: Partial<ServicePlanInput> = {}): ServicePlanInput {
  return {
    platform: "linux",
    homeDir: HOME_DIR,
    env: { PATH: "/usr/bin:/bin" },
    command: { program: "/opt/acme/bin/acme", args: ["daemon", "start", "--foreground"] },
    listen: "127.0.0.1:10099",
    froggHome: path.join(HOME_DIR, ".acme"),
    pathPrepend: "/opt/acme/bin",
    ...overrides,
  };
}

test("branded service default listen is the brand's loopback bind", () => {
  expect(DEFAULT_SERVICE_LISTEN).toBe("127.0.0.1:10099");
});

test("systemd unit uses the brand env prefix for listen and web UI", () => {
  const contents = resolveServicePlan(planInput({ webUi: true })).file?.contents ?? "";
  expect(contents).toContain("Environment=ACME_LISTEN=127.0.0.1:10099");
  expect(contents).toContain("Environment=ACME_WEB_UI_ENABLED=true");
  expect(contents).not.toMatch(/FROGG_(LISTEN|WEB_UI_ENABLED)/);
});

test("a new service leaves the web client off", () => {
  for (const platform of ["linux", "darwin"] as const) {
    const contents = resolveServicePlan(planInput({ platform })).file?.contents ?? "";
    expect(contents).toContain("ACME_LISTEN");
    expect(contents).not.toContain("WEB_UI_ENABLED");
  }
});

test("launchd plist uses the brand env prefix for listen and web UI", () => {
  const contents =
    resolveServicePlan(planInput({ platform: "darwin", webUi: true })).file?.contents ?? "";
  expect(contents).toContain("<key>ACME_LISTEN</key><string>127.0.0.1:10099</string>");
  expect(contents).toContain("<key>ACME_WEB_UI_ENABLED</key><string>true</string>");
  expect(contents).not.toMatch(/FROGG_(LISTEN|WEB_UI_ENABLED)/);
});

test("Windows login registration is named from the brand, without spaces", () => {
  expect(WINDOWS_RUN_VALUE).toBe("acme-daemon");
  expect(LEGACY_WINDOWS_TASK_NAME).toBe("Acme Studio Daemon");
  const plan = resolveServicePlan(planInput({ platform: "win32" }));
  expect(plan.label).toBe("acme-daemon");
  expect(plan.file?.path).toBe(path.join(HOME_DIR, ".acme", "service", "acme-daemon.cmd"));
  expect(plan.file?.contents).toContain("rem Starts the Acme Studio daemon");
});

test("systemd unit description is the brand's service description", () => {
  const contents = resolveServicePlan(planInput()).file?.contents ?? "";
  expect(contents).toContain("Description=Acme Studio daemon (Acme Studio)\n");
});

import { Command } from "commander";
import { expect, test, vi } from "vitest";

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
      distribution: { gitlab: { project: "studio/acme" }, updates: "disabled" },
    }),
  };
});

import { addDaemonLifecycleCommands } from "./index.js";

test("a brand that ships without updates has no update command", () => {
  const program = addDaemonLifecycleCommands(new Command());
  const names = program.commands.map((command) => command.name());
  expect(names).toContain("status");
  expect(names).not.toContain("update");
});

import { spawn, spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, test } from "vitest";
import { gracefulStopScript } from "./graceful-stop.js";
import { assertServiceCommandAllowed } from "./unit-guard.js";

/** The unit this test process appears to run in: its cgroup's last part, or none. */
const ownUnit = (() => {
  try {
    const last = readFileSync("/proc/self/cgroup", "utf8").trim().split("/").at(-1) ?? "";
    return last.endsWith(".service") ? last : null;
  } catch {
    return null;
  }
})();

/** Runs the script against a fake systemctl naming a child of this process as MainPID. */
async function runAgainstChild(unit: string): Promise<boolean> {
  const dir = mkdtempSync(path.join(tmpdir(), "graceful-stop-"));
  const child = spawn("sleep", ["30"], { stdio: "ignore" });
  const exited = new Promise<void>((resolve) => child.once("exit", () => resolve()));
  try {
    const tool = path.join(dir, "systemctl");
    writeFileSync(tool, `#!/bin/sh\necho ${child.pid}\n`);
    chmodSync(tool, 0o755);
    const env = { ...process.env, PATH: `${dir}:/usr/bin:/bin` };
    const script = spawn("/bin/sh", ["-c", gracefulStopScript(unit)], { env, stdio: "ignore" });
    await new Promise((resolve) => script.once("exit", resolve));
    await new Promise((resolve) => setTimeout(resolve, 50));
    return child.signalCode === "SIGTERM";
  } finally {
    child.kill("SIGKILL");
    await exited;
    rmSync(dir, { recursive: true, force: true });
  }
}

describe.skipIf(process.platform !== "linux")("gracefulStopScript", () => {
  test("is valid shell", () => {
    expect(spawnSync("/bin/sh", ["-n", "-c", gracefulStopScript("frogg-x")]).status).toBe(0);
  });

  test("has nothing systemd-run would expand", () => {
    expect(gracefulStopScript("frogg-x")).not.toContain("${");
  });

  test("leaves a main process alone that systemd started itself", async () => {
    expect(await runAgainstChild("frogg-not-this-unit")).toBe(false);
  });

  test.skipIf(!ownUnit)("stops a main process whose parent is in the unit", async () => {
    expect(await runAgainstChild(ownUnit ?? "")).toBe(true);
  });

  test("never runs for real under test", () => {
    expect(() =>
      assertServiceCommandAllowed("/bin/sh", ["-c", gracefulStopScript("frogg-x")]),
    ).toThrow(/Refusing/);
  });
});

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync } from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { agentEnvironment } from "../src/agents.ts";

const client = path.join(import.meta.dirname, "../client");
const { flags, local } = createRequire(import.meta.url)("../client/browser.cjs") as {
  flags(args: string[]): string[];
  local(options: Record<string, unknown>): string[];
};

test("agents' Node programs load the add-on from the data folder, whatever it is called", async () => {
  const data = path.join(mkdtempSync(path.join(os.tmpdir(), "frogg-agents-")), 'a "b" \\c');
  const env = await agentEnvironment(client, data, 7001);
  assert.equal(env.FROGG_BROWSER_URL, "ws://127.0.0.1:7001/");
  assert.ok(existsSync(path.join(data, "agents/files.cjs")));
  const code = "console.log(Object.keys(require.cache).some((f) => f.endsWith('browser.cjs')))";
  for (const args of [
    ["-e", code],
    ["--input-type=module", "-e", "console.log(1)"],
  ]) {
    const r = spawnSync(process.execPath, args, {
      env: { PATH: process.env.PATH, ...env },
      encoding: "utf8",
    });
    assert.deepEqual([r.status, r.stderr], [0, ""]);
    assert.match(r.stdout, /true|1/);
  }
});

test("keeps a browser here when it needs something only this machine has", () => {
  const home = "/home/x/.cache/ms-playwright";
  for (const ok of [
    {},
    { headless: true, args: ["--no-sandbox"], timeout: 5 },
    { channel: "chromium" },
    { executablePath: undefined },
    { executablePath: "/usr/bin/chromium" },
    { executablePath: `${home}/chromium-1260/chrome-linux64/chrome` },
    { executablePath: `${home}/chromium_headless_shell-1260/chrome-linux/headless_shell` },
  ])
    assert.deepEqual(local(ok), [], JSON.stringify(ok));
  for (const no of [
    { headless: false },
    { channel: "chrome" },
    { executablePath: "/opt/mine/chrome" },
    { executablePath: `${home}/firefox-1/firefox` },
    { proxy: { server: "x" } },
    { args: ["--user-data-dir=/tmp/x"] },
    { downloadsPath: "/tmp" },
  ])
    assert.equal(local(no).length, 1, JSON.stringify(no));
});

test("draws with the graphics card only for scripts that say so", () => {
  const software = ["--use-gl=angle", "--use-angle=swiftshader", "--force-color-profile=srgb"];
  assert.deepEqual(flags(software), software);
  const gpu = flags([...software, "--frogg-worker-gpu"]);
  assert.ok(gpu.includes("--enable-gpu") && gpu.includes("--force-color-profile=srgb"));
  assert.ok(!gpu.some((a) => /use-angle|use-gl|frogg/.test(a)));
});

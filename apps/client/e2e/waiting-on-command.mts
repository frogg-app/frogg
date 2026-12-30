// A session whose turn is over but whose background command still runs says so, with how long, in
// the chat header and the session list; its commands have plain names, and opening one shows the
// command itself. A real daemon with the mock provider (plugins-rig.mts), which runs no background
// commands, so the page's socket reports one in `backgroundWork`.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/waiting-on-command.mts
//
// Env: PAGES_DAEMON_PORT (6887), PAGES_WEB_PORT (6888), PAGES_DIST, SHOTS (a directory).
import assert from "node:assert/strict";
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T } from "./plugins-rig.mjs";

const COMMAND =
  "cd /srv/app && timeout 900 node server/stay.test.mjs && node server/guests.test.mjs 2>&1 | tail -20";
const LOOP = "for i in $(seq 100); do sleep 15; grep -q DONE /tmp/suite/result && break; done";
const shell = (callId: string, command: string, output: string) => ({
  item: {
    type: "tool_call",
    callId,
    name: "Bash",
    status: "completed",
    error: null,
    detail: { type: "shell", command, output },
  },
});
const ITEMS = [
  shell("c1", COMMAND, "Command running in background with ID: bash_one1"),
  shell("c2", LOOP, "Command running in background with ID: bash_two2"),
  { item: { type: "assistant_message", text: "The tests are running." } },
];

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6887),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6888),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const c = new DaemonClient({
      url: `ws://127.0.0.1:${host.port}/ws`,
      clientId: "e2e-waiting",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (to, options) =>
        new WebSocket(to, options?.protocols, { headers: options?.headers }) as never,
    });
    await c.connect();
    const cwd = path.join(scratch, "work", "talk");
    mkdirSync(cwd, { recursive: true });
    await c.addProject(cwd);
    await c.createAgent({
      provider: "mock",
      model: "ten-second-stream",
      cwd,
      title: "Long tests",
      initialPrompt: `emit timeline items: ${JSON.stringify(ITEMS)}`,
    });

    const page = await (await context()).newPage();
    const since = new Date(Date.now() - 14 * 60_000).toISOString();
    await page.routeWebSocket(/\/ws/, (ws) => {
      const server = ws.connectToServer();
      server.onMessage((m) =>
        ws.send(
          typeof m === "string"
            ? m.replace(
                /"backgroundWork":\{[^}]*\}/g,
                `"backgroundWork":{"subagents":0,"tasks":2,"agents":0,"tasksSince":"${since}"}`,
              )
            : m,
        ),
      );
    });
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await pairFirst(page, url, host);
    const shot = async (name: string) => {
      if (process.env.SHOTS) await page.screenshot({ path: path.join(process.env.SHOTS, name) });
    };

    await page.getByText("Long tests").filter({ visible: true }).first().click({ timeout: T });
    const head = page.locator(".chat-sub");
    await head.getByText("Waiting on 2 commands").waitFor({ timeout: T });
    assert.match(await head.innerText(), /14m \d\ds/);
    await page.getByText("waiting 14m").filter({ visible: true }).first().waitFor({ timeout: T });

    const row = page.locator(".sw-item").filter({ hasText: "Run the tests stay, guests" });
    const bar = page.locator(".subwork-bar");
    if ((await bar.getAttribute("aria-expanded")) === "false") await bar.click();
    await row.waitFor({ timeout: T });
    await page
      .locator(".sw-item")
      .filter({ hasText: "Wait for “DONE” in suite/result" })
      .waitFor({ timeout: T });
    await shot("waiting.png");
    await row.click();
    assert.equal(await page.locator(".subdetail-detail").innerText(), COMMAND);
    await shot("command.png");
    assert.deepEqual(errors, []);
    await c.close();
    console.log("ok: waiting on a command");
  },
);

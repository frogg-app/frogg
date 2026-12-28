// OS notifications for sessions plugins start, before and after switching them off in Settings ›
// Notifications: raised while on, silent while off, the owner's own sessions unaffected. A real
// daemon with the mock provider, see plugins-rig.mts; the page records what it would show.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/plugin-alerts.mts
//
// Env: PAGES_DAEMON_PORT (6889), PAGES_WEB_PORT (6891), PAGES_DIST, PAGES_SHOTS.
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T, until } from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS;
if (shots) mkdirSync(shots, { recursive: true });

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6889),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6891),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${host.port}/ws`,
      clientId: "e2e-alerts",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (u, options) =>
        new WebSocket(u, options?.protocols, { headers: options?.headers }) as never,
    });
    await client.connect();
    const cwd = path.join(scratch, "work");
    mkdirSync(cwd, { recursive: true });
    await client.addProject(cwd);

    const page = await (await context()).newPage();
    // Text, as tsx rewrites a class in a function in a way the page can't run. Alerts are for when
    // the app is not in front, hence hasFocus.
    await page.addInitScript({
      content: `
        window.raised = [];
        window.Notification = class {
          static permission = "granted";
          static requestPermission = async () => "granted";
          constructor(title) { window.raised.push(title); }
        };
        document.hasFocus = () => false;`,
    });
    await pairFirst(page, url, host);
    // The defaults hold alerts overnight; the walk must not depend on the clock.
    await page.locator('[aria-label="Settings"]').filter({ visible: true }).first().click();
    await page.getByText("Notifications", { exact: true }).first().click();
    await page.locator('[data-set-row="Quiet hours"]').waitFor({ timeout: T });
    for (const i of [0, 1]) {
      const field = page.locator('[data-set-row="Quiet hours"] input').nth(i);
      await field.fill("00:00");
      await field.press("Tab");
    }

    const raised = () =>
      page.evaluate(() => (window as unknown as { raised: string[] }).raised.slice());
    const sees = (title: string) =>
      until(title, async () => (await raised()).some((t) => t.includes(title)));
    const start = (title: string, labels = {}) =>
      client.createAgent({ provider: "mock", cwd, title, labels, initialPrompt: "sleep 1" });
    const bot = { "frogg.createdBy": "plugin:frogg.discord" };

    await start("Bot loud", bot);
    await sees("Bot loud");
    console.log("· on: a plugin's session notifies");

    const row = page.locator('[data-set-row="Plugin sessions"]');
    await row.scrollIntoViewIfNeeded();
    await row.locator('[aria-label="Plugin sessions: Desktop"]').click();
    if (shots) await page.screenshot({ path: path.join(shots, "plugin-alerts-off.png") });

    const quiet = await start("Bot quiet", bot);
    await start("Bot child", { "frogg.parent-agent-id": quiet.id });
    await client.waitForFinish(quiet.id, T);
    await start("My own");
    await sees("My own");
    // Its own event may trail the one just seen.
    await page.waitForTimeout(1_500);
    const wrong = (await raised()).filter((t) => /Bot (quiet|child)/.test(t));
    if (wrong.length) throw new Error(`raised while off: ${wrong}`);
    console.log("· off: silent, and the owner's own session still notifies");
    await client.close();
  },
);

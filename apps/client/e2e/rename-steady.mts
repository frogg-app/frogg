// A name being typed into "Rename session" survives updates to that session and to others. A real
// daemon with the mock provider, see plugins-rig.mts.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/rename-steady.mts
//
// Env: PAGES_DAEMON_PORT (6875), PAGES_WEB_PORT (6876), PAGES_DIST.
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, until, type Host } from "./plugins-rig.mjs";

async function connect(host: Host) {
  const client = new DaemonClient({
    url: `ws://127.0.0.1:${host.port}/ws`,
    clientId: `e2e-${host.port}`,
    clientType: "cli",
    password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
    webSocketFactory: (url, options) =>
      new WebSocket(url, options?.protocols, { headers: options?.headers }) as never,
  });
  await client.connect();
  return client;
}

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6875),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6876),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const c = await connect(host);
    const cwd = path.join(scratch, "work", "names");
    mkdirSync(cwd, { recursive: true });
    await c.addProject(cwd);
    const own = (title: string) =>
      c.createAgent({ provider: "mock", cwd, title, initialPrompt: "hello" });
    await own("First name");
    const other = await own("Other one");

    const page = await (await context()).newPage();
    await pairFirst(page, url, host);
    await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    const row = (title: string) => page.locator(".srow2").filter({ hasText: title }).first();
    await row("First name").click({ button: "right" });
    await page
      .getByText(/^Rename/)
      .first()
      .click();
    const field = page.getByPlaceholder("Session title");
    await until(
      "the field starts with the title",
      async () => (await field.inputValue()) === "First name",
    );
    await field.fill("Half typed");
    // Another session changes, and the list shows it, so the update reached the page.
    await c.updateAgent(other.id, { name: "Other renamed" });
    await row("Other renamed").waitFor();
    await page.waitForTimeout(500);
    const kept = await field.inputValue();
    if (kept !== "Half typed") throw new Error(`typed name was replaced by "${kept}"`);
    console.log("· typed name survives an update");
    await field.press("Enter");
    await row("Half typed").waitFor();
    console.log("· and saves");
    await c.close();
  },
);

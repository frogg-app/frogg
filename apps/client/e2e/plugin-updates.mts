// Plugin updates on the Plugins page: the prompt, Update all, a version that does not start, a
// linked folder that moves to the published version, and a source that can't be reached (see
// plugins-rig.mts).
//
//   UPDATES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/plugin-updates.mts
//
// Env: UPDATES_DIST (client bundle), UPDATES_DAEMON_PORT (6897), UPDATES_WEB_PORT (6898).
import { existsSync, mkdirSync, readFileSync, renameSync } from "node:fs";
import path from "node:path";
import type { Page } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { writeFixturePlugin } from "../../../packages/server/src/server/plugins/test-fixtures.js";
import { button, card, dialog, openPlugins, pairFirst, run, seg, T } from "./plugins-rig.mjs";

const shots = process.env.UPDATES_SHOTS;
if (shots) mkdirSync(shots, { recursive: true });
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};
const plugin = (id: string, version: string, capabilities = ["rpc"], code?: string) => ({
  id: `fx.${id}`,
  version,
  scope: "daemon" as const,
  capabilities,
  code: code ?? "export default function activate() {}",
});

await run(
  {
    daemonPort: Number(process.env.UPDATES_DAEMON_PORT ?? 6897),
    webPort: Number(process.env.UPDATES_WEB_PORT ?? 6898),
    dist: process.env.UPDATES_DIST,
  },
  async ({ url, host, repo, scratch, context }) => {
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${host.port}/ws`,
      clientId: "e2e-updates",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (to, options) =>
        new WebSocket(to, options?.protocols, { headers: options?.headers }) as never,
    });
    await client.connect();
    const ids = ["plain", "asks", "broken"];
    await repo.publish(ids.map((id) => plugin(id, "1.0.0")));
    await client.pluginsReposAdd({ url: repo.url });
    for (const id of ids)
      await client.pluginsInstall({
        id: `fx.${id}`,
        repoUrl: repo.url,
        grantedCapabilities: ["rpc"],
      });
    const link = await writeFixturePlugin(path.join(scratch, "linked"), plugin("linked", "0.9.0"));
    await client.pluginsDevLink(link);

    const ctx = await context();
    const page = await ctx.newPage();
    await pairFirst(page, url, host);
    await openPlugins(page);
    await card(page, "Fixture fx.linked").waitFor({ timeout: T });
    const bar = page.locator(".pl-updates");
    if (await bar.count()) throw new Error("asks for updates with none due");
    await seg(page, "Updates").click();
    await bar.getByText("Every plugin is up to date.").waitFor({ timeout: T });
    await bar.getByText("Checks every hour").waitFor({ timeout: T });
    await shot(page, "none-due");

    await repo.publish([
      plugin("plain", "1.1.0"),
      plugin("asks", "1.1.0", ["rpc", "network"]),
      plugin("broken", "1.1.0", ["rpc"], "export default () => { throw new Error('no start'); }"),
      plugin("linked", "1.0.0"),
    ]);
    await button(page, "Check now").click();
    await bar.getByText("4 plugin updates are ready.").waitFor({ timeout: T });
    await shot(page, "due");
    await seg(page, "Installed").click();
    await shot(page, "prompt");
    await bar.getByRole("button", { name: "Review" }).click();

    await bar.getByRole("button", { name: "Update all" }).click();
    await page.getByText("Plugins updated: 1").first().waitFor({ timeout: T });
    await page
      .getByText("Plugins that ask for new permissions: 1.")
      .first()
      .waitFor({ timeout: T });
    const broken = card(page, "Fixture fx.broken");
    await broken
      .getByText(/The last update failed: 1\.1\.0 did not start, so 1\.0\.0 is back/)
      .waitFor({ timeout: T });
    await bar.getByText("3 plugin updates are ready.").waitFor({ timeout: T });
    await shot(page, "after-all");

    await card(page, "Fixture fx.asks").getByRole("button", { name: "Update 1.1.0" }).click();
    await dialog(page).getByRole("button", { name: "Grant and update" }).click();
    await card(page, "Fixture fx.asks").waitFor({ state: "detached", timeout: T });

    await card(page, "Fixture fx.linked")
      .getByRole("button", { name: "Use published 1.0.0" })
      .click();
    await shot(page, "use-published");
    await dialog(page).getByRole("button", { name: "Grant and switch" }).click();
    await card(page, "Fixture fx.linked").waitFor({ state: "detached", timeout: T });
    const { plugins } = await client.pluginsList();
    const now = Object.fromEntries(
      plugins.map((p) => [p.id, `${p.version} ${p.source} ${p.status}`]),
    );
    const want = {
      "fx.asks": "1.1.0 user active",
      "fx.broken": "1.0.0 user active",
      "fx.linked": "1.0.0 user active",
      "fx.plain": "1.1.0 user active",
    };
    if (JSON.stringify(now) !== JSON.stringify(want)) throw new Error(JSON.stringify(now));
    if (!existsSync(path.join(link, "frogg-plugin.json"))) throw new Error("the folder is gone");

    // The source goes away: what is known stays, and the page says it couldn't look.
    for (const f of ["index.json", "index.v2.json"]) {
      const file = path.join(repo.outDir, f);
      if (existsSync(file)) renameSync(file, `${file}.gone`);
    }
    await button(page, "Check now").click();
    await page.getByText(/Couldn't read Fixture repo/).waitFor({ timeout: T });
    await bar.getByText("1 plugin update is ready.").waitFor({ timeout: T });
    await shot(page, "unreachable");

    const phone = await (await context(true, await ctx.storageState())).newPage();
    await phone.goto(url);
    await phone.locator(".tab").first().waitFor({ timeout: T });
    await openPlugins(phone);
    await seg(phone, "Updates").click();
    await phone.locator(".pl-updates").waitFor({ timeout: T });
    const wide = await phone.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth,
    );
    if (wide) throw new Error("the phone page scrolls sideways");
    await shot(phone, "phone");
    await client.close();
    console.log("ok");
  },
);

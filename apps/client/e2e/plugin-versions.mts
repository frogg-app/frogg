// Picks an older version of a plugin on its page, keeps it there, and lets it update again
// (see plugins-rig.mts).
//
//   VERSIONS_SHOTS=/tmp/shots node --import tsx apps/client/e2e/plugin-versions.mts
//
// Env: VERSIONS_DIST (client bundle), VERSIONS_DAEMON_PORT (6891), VERSIONS_WEB_PORT (6892).
import { mkdirSync } from "node:fs";
import path from "node:path";
import type { Page } from "playwright";
import { button, card, dialog, openPlugins, pairFirst, run, seg, T } from "./plugins-rig.mjs";

const shots = process.env.VERSIONS_SHOTS;
if (shots) mkdirSync(shots, { recursive: true });
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};
const plugin = (version: string) => ({
  id: "fx.versions",
  version,
  scope: "daemon" as const,
  capabilities: ["rpc"],
  code: "export default function activate() {}",
});

await run(
  {
    daemonPort: Number(process.env.VERSIONS_DAEMON_PORT ?? 6891),
    webPort: Number(process.env.VERSIONS_WEB_PORT ?? 6892),
    dist: process.env.VERSIONS_DIST,
  },
  async ({ url, host, repo, context }) => {
    for (const v of ["1.0.0", "1.9.0", "1.10.0"]) await repo.publish([plugin(v)]);
    const ctx = await context();
    const page = await ctx.newPage();
    await pairFirst(page, url, host);
    await openPlugins(page);
    await button(page, "Add source").click();
    await page.getByPlaceholder(/plugin repository URL/).fill(repo.url);
    await page.getByRole("button", { name: "Add source" }).last().click();
    await page.getByText("Fixture repo").first().waitFor({ timeout: T });
    await openPlugins(page);
    await seg(page, "Browse").click();
    await card(page, "Fixture fx.versions").getByRole("button", { name: "Install" }).click();
    await dialog(page).getByRole("button", { name: "Grant and install" }).click();
    await card(page, "Fixture fx.versions").getByText("Installed 1.10.0").waitFor({ timeout: T });
    await seg(page, "Installed").click();
    await card(page, "Fixture fx.versions").click();

    const row = page.locator(".pl-kv").filter({ hasText: /^Version/ });
    const keep = page.getByRole("switch", { name: "Stay on this version" });
    const kept = (on: boolean) =>
      page.locator(`[role=switch][aria-label="Stay on this version"][aria-checked=${on}]`);
    const move = async (from: string, to: string) => {
      await row.getByRole("button", { name: from }).click();
      await shot(page, `pick-${to}`);
      await page.getByRole("option", { name: to, exact: true }).click();
      await shot(page, `ask-${to}`);
      await dialog(page).getByRole("button", { name: "Switch" }).click();
      await row.getByRole("button", { name: to }).waitFor({ timeout: T });
    };
    await kept(false).waitFor({ timeout: T });
    await move("1.10.0", "1.0.0");
    await kept(true).waitFor({ timeout: T });
    const update = page.getByText("Version 1.10.0 is available.");
    if (await update.count()) throw new Error("offers an update while it stays");
    await shot(page, "kept");
    await keep.click();
    await update.waitFor({ timeout: T });
    await kept(false).waitFor({ timeout: T });
    await shot(page, "let-go");
    await move("1.0.0", "1.10.0");
    await kept(false).waitFor({ timeout: T });

    const phone = await (await context(true, await ctx.storageState())).newPage();
    await phone.goto(url);
    await phone.locator(".tab").first().waitFor({ timeout: T });
    await openPlugins(phone);
    await card(phone, "Fixture fx.versions").click();
    await phone.getByText("Stay on this version").waitFor({ timeout: T });
    await shot(phone, "phone");
    console.log("ok");
  },
);

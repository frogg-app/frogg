// Walks the Build tools list of Frogg Workers, with its real rows and a fixture behind the buttons:
// pick a tool, accept its terms, install it, remove it. Desktop and phone (see plugins-rig.mts).
//
//   DETAILS_SHOTS=/tmp/shots node --import tsx apps/client/e2e/plugin-list-details.mts
//
// Env: DETAILS_DIST (client bundle), DETAILS_DAEMON_PORT (6893), DETAILS_WEB_PORT (6894).
import { mkdirSync } from "node:fs";
import path from "node:path";
import type { Page } from "playwright";
import { CATALOGUE } from "../../../plugins/workers/src/catalogue.js";
import { toolItems } from "../../../plugins/workers/src/view.js";
import { button, card, dialog, openPlugins, pairFirst, run, seg, T } from "./plugins-rig.mjs";

const shots = process.env.DETAILS_SHOTS;
if (shots) mkdirSync(shots, { recursive: true });
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};

/** The rows as the plugin draws them while .NET is in each state. */
const rows = (asks: boolean, have: boolean) =>
  toolItems(
    Object.entries(CATALOGUE.windows).map(([name, tool]) => ({
      name,
      tool,
      asks: name === "dotnet" ? asks : false,
      have: name === "git" || (name === "dotnet" && have) ? tool.version : null,
    })),
  );
const STATES = { open: rows(true, false), accepted: rows(false, false), have: rows(false, true) };
const TERMS = CATALOGUE.windows.dotnet.terms!;

await run(
  {
    daemonPort: Number(process.env.DETAILS_DAEMON_PORT ?? 6893),
    webPort: Number(process.env.DETAILS_WEB_PORT ?? 6894),
    dist: process.env.DETAILS_DIST,
  },
  async ({ url, host, repo, context }) => {
    await repo.publish([
      {
        id: "fx.tools",
        version: "1.0.0",
        scope: "daemon",
        capabilities: ["rpc", "ui.contribute"],
        contributes: { panels: [{ id: "tools", title: "Tools for sandboxes", kind: "list" }] },
        code: `export default function activate(ctx) {
        const states = ${JSON.stringify(STATES)};
        let now = "open";
        ctx.rpc.handle("panel.tools.render", () => ({ kind: "list", items: states[now] }));
        ctx.rpc.handle("tools.accept", (p) => {
          if (p.terms !== ${JSON.stringify(TERMS.id)}) throw new Error("wrong terms");
          now = "accepted";
          return {};
        });
        ctx.rpc.handle("tools.add", (p) => {
          if (now !== "accepted" || p.name !== "dotnet") throw new Error("not accepted");
          now = "have";
          return {};
        });
        ctx.rpc.handle("tools.remove", () => { now = "accepted"; return {}; });
      }`,
      },
    ]);
    const desktop = await context();
    const page = await desktop.newPage();
    await pairFirst(page, url, host);
    await openPlugins(page);
    await button(page, "Add source").click();
    await page.getByPlaceholder(/plugin repository URL/).fill(repo.url);
    await page.getByRole("button", { name: "Add source" }).last().click();
    await page.getByText("Fixture repo").first().waitFor({ timeout: T });
    await openPlugins(page);
    await seg(page, "Browse").click();
    await card(page, "Fixture fx.tools").getByRole("button", { name: "Install" }).click();
    await dialog(page).getByRole("button", { name: "Grant and install" }).click();
    await card(page, "Fixture fx.tools").getByText("Installed 1.0.0").waitFor({ timeout: T });
    await seg(page, "Installed").click();
    await card(page, "Fixture fx.tools").click();
    await seg(page, "Panels & commands").click();

    const row = page.locator(".pn-plugin-item").filter({ hasText: ".NET 10" });
    const pane = page.locator(".pl-split-detail");
    const act = (name: string) => pane.getByRole("button", { name, exact: true });
    const none = async (name: string) => {
      if (await act(name).count()) throw new Error(`${name} shows too early`);
    };
    await row.waitFor({ timeout: T });
    // The first one shows until another is picked.
    await pane.getByText("Git for Windows").first().waitFor({ timeout: T });
    if (!(await row.evaluate((e) => e.classList.contains("attention"))))
      throw new Error("not marked");
    await shot(page, "1-first");
    await none(`Accept ${TERMS.by}'s terms`);
    await row.click();
    await pane.getByText(TERMS.title).waitFor({ timeout: T });
    await none("Install");
    await shot(page, "2-terms");
    await act(`Accept ${TERMS.by}'s terms`).click();
    // The list is drawn again, and the row stays picked.
    await act("Install").waitFor({ timeout: T });
    await shot(page, "3-accepted");
    await act("Install").click();
    await act("Remove").waitFor({ timeout: T });
    await act("Reinstall").waitFor({ timeout: T });
    await shot(page, "4-installed");
    await act("Remove").click();
    await act("Press again to remove").click();
    await act("Install").waitFor({ timeout: T });

    const phone = await (await context(true, await desktop.storageState())).newPage();
    await phone.goto(url);
    await phone.locator(".tab").first().waitFor({ timeout: T });
    await openPlugins(phone);
    await card(phone, "Fixture fx.tools").click();
    await seg(phone, "Panels & commands").click();
    const git = phone.locator(".pn-plugin-item").filter({ hasText: "git · 100 MB" });
    await git.waitFor({ timeout: T });
    await shot(phone, "5-phone-list");
    await git.click();
    await phone
      .locator(".pl-split-detail")
      .getByRole("button", { name: "Remove" })
      .waitFor({ timeout: T });
    await shot(phone, "6-phone-detail");
    await phone.getByRole("button", { name: "All items" }).click();
    await git.waitFor({ timeout: T });
    console.log("ok");
  },
);

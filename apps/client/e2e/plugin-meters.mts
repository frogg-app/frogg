// The Workers list of Frogg Workers with its bars, from the plugin's real rows. They move without
// drawing the list again: a button waiting for its second press stays. Desktop and phone.
//
//   METERS_SHOTS=/tmp/shots node --import tsx apps/client/e2e/plugin-meters.mts
//
// Env: METERS_DIST (client bundle), METERS_DAEMON_PORT (6895), METERS_WEB_PORT (6896).
import { mkdirSync } from "node:fs";
import path from "node:path";
import type { Page } from "playwright";
import { panelItems, type Computer, type Usage } from "../../../plugins/workers/src/view.js";
import {
  button,
  card,
  dialog,
  openPlugins,
  pairFirst,
  run,
  seg,
  T,
  until,
} from "./plugins-rig.mjs";

const shots = process.env.METERS_SHOTS;
if (shots) mkdirSync(shots, { recursive: true });
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};

const worker = (code: string, name: string, usage: Usage, over: Partial<Computer>): Computer => ({
  code,
  name,
  usage,
  os: "windows",
  version: "0.6.0",
  state: "approved",
  connected: true,
  slots: 4,
  jobs: 0,
  builds: true,
  ci: true,
  why: "PC is idle",
  ...over,
});
/** The rows with the first worker's CPU at `cpu`. */
const day = (from: string) => Array.from({ length: 48 }, (_, i) => Number(from[i] ?? 0));
const sent: Record<string, number[]> = {
  "gv7db-tsmq5": day("000000001342530001002468753102200000131425364213"),
};
const rows = (cpu: number) =>
  panelItems(
    [
      worker(
        "gv7db-tsmq5",
        "TUNA",
        { cpu, gpu: 41, memory: [19_400, 32_600], disk: [1_310_000, 1_907_000] },
        { jobs: 3, load: [cpu, 70, 95] },
      ),
      worker(
        "k2m9x-w4hpa",
        "OFFICE",
        { cpu: 6, gpu: null, memory: [14_300, 16_200], disk: [462_000, 476_000] },
        { why: "PC is in use" },
      ),
    ],
    "0.6.0",
    (code) => sent[code] ?? day(""),
  );

await run(
  {
    daemonPort: Number(process.env.METERS_DAEMON_PORT ?? 6895),
    webPort: Number(process.env.METERS_WEB_PORT ?? 6896),
    dist: process.env.METERS_DIST,
  },
  async ({ url, host, repo, context }) => {
    await repo.publish([
      {
        id: "fx.workers",
        version: "1.0.0",
        scope: "daemon",
        capabilities: ["rpc", "ui.contribute"],
        contributes: { panels: [{ id: "workers", title: "Workers", kind: "list" }] },
        code: `export default function activate(ctx) {
        const states = ${JSON.stringify([rows(78), rows(52)])};
        let n = 0;
        ctx.rpc.handle("panel.workers.render", () => {
          setTimeout(() => ctx.ui.refreshPanel("workers"), 700);
          return { kind: "list", items: states[n++ % 2] };
        });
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
    await card(page, "Fixture fx.workers").getByRole("button", { name: "Install" }).click();
    await dialog(page).getByRole("button", { name: "Grant and install" }).click();
    await card(page, "Fixture fx.workers").getByText("Installed 1.0.0").waitFor({ timeout: T });
    await seg(page, "Installed").click();
    await card(page, "Fixture fx.workers").click();
    await seg(page, "Panels & commands").click();

    const row = page.locator(".pn-plugin-item").filter({ hasText: "TUNA" });
    const cpu = row.getByRole("meter", { name: "CPU" });
    await cpu.waitFor({ timeout: T });
    if ((await row.getByRole("meter").count()) !== 4) throw new Error("not four bars");
    const other = page.locator(".pn-plugin-item").filter({ hasText: "OFFICE" });
    if ((await other.getByRole("meter").count()) !== 3) throw new Error("a bar for an unknown GPU");
    for (const [of, text] of [
      [row, "Jobs: 94 in the last 24 hours"],
      [other, "Jobs: 0 in the last 24 hours"],
    ] as const)
      await of.getByRole("img", { name: text }).waitFor({ timeout: T });
    await shot(page, "1-desktop");

    await row.getByRole("button", { name: "Remove" }).click();
    for (const value of ["78", "52", "78"])
      await until(
        `CPU at ${value}`,
        async () => (await cpu.getAttribute("aria-valuenow")) === value,
      );
    if (!(await row.getByRole("button", { name: "Press again to remove" }).count()))
      throw new Error("the button forgot its first press");

    const phone = await (await context(true, await desktop.storageState())).newPage();
    await phone.goto(url);
    await phone.locator(".tab").first().waitFor({ timeout: T });
    await openPlugins(phone);
    await card(phone, "Fixture fx.workers").click();
    await seg(phone, "Panels & commands").click();
    await phone.getByRole("meter").first().waitFor({ timeout: T });
    await shot(phone, "2-phone");
    console.log("ok");
  },
);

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
import type { WorkerJob } from "../../../plugins/workers/src/jobs.js";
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
  settings: { name: "", paused: false, browsers: true, builds: true, ci: true },
  offers: { slots: 4, builds: true, ci: false },
  sandbox: { known: true, mayTurnOff: true },
  ...over,
});
/** The rows with the first worker's CPU at `cpu`. */
const day = (from: string) => Array.from({ length: 48 }, (_, i) => Number(from[i] ?? 0));
const sent: Record<string, number[]> = {
  "gv7db-tsmq5": day("000000001342530001002468753102200000131425364213"),
};
const HALF_HOUR = 30 * 60_000;
const start = (Math.floor(Date.now() / HALF_HOUR) - 47) * HALF_HOUR;
const ago = (minutes: number) => Date.now() - minutes * 60_000;
const ran = { id: "", worker: "gv7db-tsmq5", ok: true };
const ranJobs: WorkerJob[] = [
  {
    ...ran,
    id: "1",
    kind: "ci",
    title: "frogg-app/frogg: CI, windows-tests",
    source: "GitHub Actions",
    run: "ab12",
    started: ago(4),
  },
  {
    ...ran,
    id: "2",
    kind: "browser",
    title: "plugin-meters.mts",
    source: "frogg",
    agent: true,
    started: ago(2),
  },
  {
    ...ran,
    id: "3",
    kind: "build",
    title: "cargo build",
    source: "frogg",
    started: ago(30),
    ended: ago(26.5),
  },
  {
    ...ran,
    id: "4",
    kind: "browser",
    title: "smoke.mts",
    source: "site",
    started: ago(1700),
    ended: ago(1699),
    ok: false,
    result: "PC is in use",
  },
];
const rows = (cpu: number) =>
  panelItems(
    [
      worker(
        "gv7db-tsmq5",
        "TUNA",
        { cpu, gpu: 41, memory: [19_400, 32_600], disk: [1_310_000, 1_907_000] },
        {
          jobs: 3,
          load: [cpu, 70, 95],
          own: {
            known: true,
            values: {
              inUseCpuPercent: 75,
              idleCpuPercent: 95,
              idleMinutes: 5,
              acceptBuilds: 1,
              acceptCi: 1,
              inUseBrowsers: 3,
              idleBrowsers: 8,
              sandboxMemoryMb: 12_288,
              packCacheMb: 3000,
              busyCpuPercent: 70,
              busyMemoryPercent: 80,
              busyGpuPercent: 50,
              runOnBattery: 0,
            },
          },
        },
      ),
      worker(
        "k2m9x-w4hpa",
        "OFFICE",
        { cpu: 6, gpu: null, memory: [14_300, 16_200], disk: [462_000, 476_000] },
        { why: "PC is in use" },
      ),
      worker(
        "upd8a-aaaaa",
        "DEN",
        { cpu: 3, gpu: 4, memory: [14_300, 16_200], disk: [262_000, 476_000] },
        {
          version: "0.5.9",
          canUpdate: true,
          update: `Downloading 0.6.0 (${cpu * 5} of 582 MB)`,
        },
      ),
      worker(
        "upd8b-bbbbb",
        "ATTIC",
        { cpu: 3, gpu: null, memory: [14_300, 16_200], disk: [262_000, 476_000] },
        { version: "0.5.8", canUpdate: true, update: "Getting the update" },
      ),
    ],
    "0.6.0",
    (code) => ({ values: sent[code] ?? day(""), start, step: HALF_HOUR }),
    (code) => (code === "gv7db-tsmq5" ? ranJobs : []),
    () => 582_646_676,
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
        ctx.rpc.handle("workers.settings", ({ code, values }) => {
          if (code !== "gv7db-tsmq5" || values.name !== "Den" || values["pc.inUseCpuPercent"] !== 80 || values["pc.acceptCi"] !== false || values["pc.idleBrowsers"] !== "8") throw new Error("wrong settings");
          for (const s of states) s.find((i) => i.id === code).title = "Den";
          return { ok: true };
        });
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
    // An update on its way has a bar of the whole width, and no button to press again.
    for (const [name, text] of [
      ["DEN", / of 582 MB · \d+%$/],
      ["ATTIC", /^Downloading 582 MB$/],
    ] as const) {
      const of = page.locator(".pn-plugin-item").filter({ hasText: name });
      const bar = of.locator(".pn-meter-full");
      if (!text.test((await bar.locator(".pn-meter-text").innerText()).trim()))
        throw new Error(`${name}: wrong progress`);
      const [wide, all] = [await bar.boundingBox(), await of.locator(".pn-meters").boundingBox()];
      if (!wide || !all || wide.width < all.width - 1) throw new Error(`${name}: a narrow bar`);
      if (await of.getByRole("button", { name: /^Update/ }).count())
        throw new Error(`${name}: can be pressed again`);
    }
    await shot(page, "1-desktop");

    // Pointing at the line tells the time and the jobs there, also while the bars move.
    const line = row.locator(".pn-meter-wide");
    const text = line.locator(".pn-meter-text");
    const box = await line.boundingBox();
    if (!box) throw new Error("no line");
    for (const [i, count] of [
      [24, 7],
      [47, 3],
    ]) {
      await page.mouse.move(box.x + (box.width * i) / 47 - 1, box.y + box.height - 8);
      const shown = new RegExp(`\\d:[03]0( [AP]M)?–\\d+:[03]0( [AP]M)? · ${count}$`);
      await until(`${count} jobs at ${i}`, async () => shown.test((await text.innerText()).trim()));
      await page.waitForTimeout(900);
      if (!shown.test((await text.innerText()).trim())) throw new Error("the time went away");
      await shot(page, `1-desktop-point-${i}`);
    }
    await page.mouse.move(0, 0);
    await until("the day again", async () => (await text.innerText()).includes("24 hours"));

    await row.getByRole("button", { name: "Remove" }).click();
    for (const value of ["78", "52", "78"])
      await until(
        `CPU at ${value}`,
        async () => (await cpu.getAttribute("aria-valuenow")) === value,
      );
    if (!(await row.getByRole("button", { name: "Press again to remove" }).count()))
      throw new Error("the button forgot its first press");

    // A click on a worker opens it. What is typed there stays while the bars move.
    await row.locator(".pn-plugin-item-text").click();
    const open = page.getByRole("dialog");
    await open.getByText("frogg-app/frogg: CI, windows-tests").waitFor({ timeout: T });
    if ((await open.locator(".pl-dialog-row").count()) !== 4) throw new Error("not four jobs");
    await shot(page, "3-dialog");
    const name = open.getByRole("textbox", { name: "Name" });
    await name.fill("Den");
    await page.waitForTimeout(1600);
    if ((await name.inputValue()) !== "Den") throw new Error("the form was drawn again");
    // The PC's own settings, changed from here.
    await open.getByText("Most CPU Frogg may use on that PC").waitFor({ timeout: T });
    const limit = open.getByRole("slider", { name: "While it is in use" });
    await limit.focus();
    await page.keyboard.press("ArrowRight");
    if ((await limit.getAttribute("aria-valuetext")) !== "80%")
      throw new Error("the slider stayed");
    await open.getByRole("switch", { name: "Run CI jobs" }).click();
    await limit.scrollIntoViewIfNeeded();
    await shot(page, "7-own-settings");
    await open.getByRole("button", { name: "Save" }).click();
    await open.getByText("Saved.").waitFor({ timeout: T });
    await open.locator(".sheet-title", { hasText: "Den" }).waitFor({ timeout: T });
    await open.getByRole("button", { name: "Save" }).scrollIntoViewIfNeeded();
    await shot(page, "4-dialog-saved");
    await open.getByRole("button", { name: "Turn sandbox off" }).click();
    await open.getByRole("button", { name: /full access to that PC/ }).waitFor({ timeout: T });
    await shot(page, "6-sandbox");
    await page.keyboard.press("Escape");
    await open.waitFor({ state: "detached", timeout: T });

    const phone = await (await context(true, await desktop.storageState())).newPage();
    await phone.goto(url);
    await phone.locator(".tab").first().waitFor({ timeout: T });
    await openPlugins(phone);
    await card(phone, "Fixture fx.workers").click();
    await seg(phone, "Panels & commands").click();
    await phone.getByRole("meter").first().waitFor({ timeout: T });
    await shot(phone, "2-phone");
    await phone.locator(".pn-plugin-item-open").last().click();
    await phone.getByRole("dialog").waitFor({ timeout: T });
    await shot(phone, "5-phone-dialog");
    await phone.getByRole("slider", { name: "While it is in use" }).scrollIntoViewIfNeeded();
    await shot(phone, "8-phone-own-settings");
    console.log("ok");
  },
);

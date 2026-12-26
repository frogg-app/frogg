// Pinned sessions list in a Pinned group of their own, first in the list whatever the grouping
// and above every host's section. Two real daemons with the mock provider, see plugins-rig.mts.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/pinned-sessions.mts
//
// Env: PAGES_DAEMON_PORT (6895, and the one after it), PAGES_WEB_PORT (6897), PAGES_DIST,
// PAGES_SHOTS (screenshot directory).
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import type { Page } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T, until, type Host } from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const daemonPort = Number(process.env.PAGES_DAEMON_PORT ?? 6895);
const hostEnv = { FROGG_NODE_ENV: "development" };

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

/** Group headings and row titles, top to bottom; host headings read "@name". */
const outline = (page: Page) =>
  page.locator(".slist .panel-scroll").evaluate((list) =>
    [...list.querySelectorAll(".host-head, .sgroup-head, .proj-head, .srow2")].map((e) => {
      if (e.matches(".host-head")) return "@host";
      if (e.matches(".srow2")) return `- ${e.querySelector(".srow2-title")?.textContent?.trim()}`;
      return (e.querySelector(".t-label, .proj-name")?.textContent ?? "").trim();
    }),
  );
async function reads(page: Page, what: string, want: (rows: string[]) => boolean) {
  let last: string[] = [];
  await until(what, async () => want((last = await outline(page)))).catch(() => {
    throw new Error(`${what}: got ${JSON.stringify(last)}`);
  });
  console.log(`· ${what}: ${JSON.stringify(last)}`);
}
const starts = (rows: string[], want: string[]) =>
  JSON.stringify(rows.slice(0, want.length)) === JSON.stringify(want) &&
  want.filter((w) => w.startsWith("-")).every((w) => rows.filter((r) => r === w).length === 1);
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};
async function menu(page: Page, title: string, item: string) {
  await page.locator(".srow2").filter({ hasText: title }).first().click({ button: "right" });
  await page.getByText(item, { exact: true }).click();
}
async function group(page: Page, by: string) {
  await page.evaluate((next) => {
    const key = "frogg-next:session-list";
    const s = JSON.parse(localStorage.getItem(key) ?? "{}");
    sessionStorage.setItem("next", JSON.stringify({ ...s, prefs: { ...s.prefs, group: next } }));
  }, by);
  const next = await page.evaluate(() => sessionStorage.getItem("next")!);
  const url = page.url();
  // The running app would write its own state back on the way out.
  await page.goto(new URL("/favicon.svg", url).href);
  await page.evaluate((v) => localStorage.setItem("frogg-next:session-list", v), next);
  await page.goto(url);
  await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
}

await run(
  {
    daemonPort,
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6897),
    dist: process.env.PAGES_DIST,
    hostEnv,
  },
  async ({ url, host: a, scratch, context, addHost }) => {
    const b = await addHost(daemonPort + 1, hostEnv);
    const [onA, onB] = await Promise.all([connect(a), connect(b)]);
    const own = async (c: typeof onA, project: string, title: string, prompt = "hello") => {
      const cwd = path.join(scratch, "work", project, title.replaceAll(" ", "-"));
      mkdirSync(cwd, { recursive: true });
      await c.addProject(cwd);
      return c.createAgent({ provider: "mock", cwd, title, initialPrompt: prompt });
    };
    await own(onA, "acme", "Old one");
    await own(onA, "acme", "Middle one");
    await own(onA, "beta", "Asks", "request permission");
    const far = await own(onB, "far", "Far one");
    await own(onB, "far", "Far two");

    const page = await (await context()).newPage();
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await pairFirst(page, url, a);
    await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    await reads(page, "nothing pinned, no group", (r) => r.length > 3 && !r.includes("Pinned"));

    for (const by of ["attention", "project", "labels"]) {
      await group(page, by);
      await reads(page, `by ${by}, unpinned`, (r) => r.includes("- Old one"));
      await menu(page, "Old one", "Pin to top");
      await reads(page, `by ${by}, pinned leads`, (r) =>
        starts(r, ["Pinned", "- Old one", "@host"]),
      );
      await shot(page, `pinned-${by}`);
      await menu(page, "Old one", "Unpin");
      await reads(page, `by ${by}, unpinned again`, (r) => !r.includes("Pinned"));
    }

    await group(page, "attention");
    await menu(page, "Old one", "Pin to top");
    await reads(page, "pinned", (r) => starts(r, ["Pinned", "- Old one"]));
    const ws = (await onB.fetchWorkspaces()).entries.find((w) => w.id === far.workspaceId);
    if (!ws) throw new Error("no workspace for Far one");
    await onB.setWorkspacePinned(ws.id, true);
    await page.goto(`${url}&pair=${encodeURIComponent(b.pairUrl)}`);
    const add = page.getByRole("button", { name: /Add and authorize|Add host|Connect/ }).first();
    await add.waitFor({ timeout: T });
    await add.click();
    await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    const both = (r: string[]) =>
      r[0] === "Pinned" &&
      JSON.stringify(r.slice(1, 3).toSorted()) === '["- Far one","- Old one"]' &&
      r.filter((x) => x === "@host").length === 2;
    await reads(page, "both hosts' pins lead", both);
    await shot(page, "pinned-two-hosts");
    // Opening a row makes its host the active one; the other host's pin stays.
    for (const t of ["Far two", "Middle one"]) {
      await page.locator(".srow2").filter({ hasText: t }).first().click();
      await page.waitForTimeout(1000);
      await reads(page, `still both after opening ${t}`, both);
    }
    await page.reload();
    await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    await reads(page, "both after a reload", both);
    if (errors.length) throw new Error(errors.join("\n"));
    await Promise.all([onA.close(), onB.close()]);
  },
);

// Walks the sessions plugins start: hidden from the main list by default, counted under it, and
// shown on the plugin's own Sessions tab, on a desktop and a phone and across two hosts. Real
// daemons with the mock provider, see plugins-rig.mts.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/plugin-sessions.mts
//
// Env: PAGES_DAEMON_PORT (6885, and the one after it), PAGES_WEB_PORT (6887), PAGES_DIST,
// PAGES_SHOTS (screenshot directory).
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import type { Locator, Page } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { writeFixturePlugin } from "../../../packages/server/src/server/plugins/test-fixtures.js";
import { card, openPlugins, pairFirst, run, seg, T, until, type Host } from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const daemonPort = Number(process.env.PAGES_DAEMON_PORT ?? 6885);
const hostEnv = { FROGG_NODE_ENV: "development" };

const BOT = `export default (ctx) => {
  ctx.rpc.handle("spawn", async ({ cwd, title, prompt, model }) => {
    const w = (await ctx.workspaces.list()).find((w) => w.cwd === cwd);
    return ctx.agents.create({ workspaceId: w.id, provider: "mock", model, title, prompt, actor: "test:1" });
  });
};`;

/** Runs in the page: whether anything matching reaches past the right edge. */
function widerThanWindow(selector: string) {
  return [...document.querySelectorAll(selector)].some(
    (e) => e.getBoundingClientRect().right > innerWidth + 1,
  );
}

let current = "start";
const problems: string[] = [];
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(`[${current}] ${what}`);
};
const step = async (name: string, body: () => Promise<void>) => {
  current = name;
  console.log(`· ${name}`);
  await body();
  check(problems.length === 0, `errors:\n${problems.join("\n")}`);
};
function watch(page: Page) {
  page.on("console", (m) => {
    if (m.type() === "error" && !m.location().url.endsWith("/index.v2.json"))
      problems.push(`[${current}] ${m.text()}`);
  });
  page.on("pageerror", (e) => problems.push(`[${current}] ${e.message}`));
}
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};

async function session(host: Host) {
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

/** The main list, as opposed to a plugin's Sessions tab, which reuses its look. */
const list = (page: Page) => page.locator(".slist:not(.pl-sessions)");
const tab = (page: Page) => page.getByTestId("plugin-sessions");
const note = (page: Page) => page.locator(".slist-plugins");
/** Titles of the rows shown; each row holds two looks and one is hidden. */
const titles = (where: Locator) =>
  where
    .locator(".srow2:not(.srow2-sub)")
    .evaluateAll((rows) =>
      rows.map((r) => (r.querySelector(".srow2-title")?.textContent ?? "").trim()),
    );
async function shows(what: string, where: Locator, want: string[]) {
  let last: string[] = [];
  const same = async () =>
    JSON.stringify((last = await titles(where)).toSorted()) === JSON.stringify(want.toSorted());
  await until(what, same).catch(() => {
    throw new Error(`[${current}] ${what}: wanted ${want}, got ${last}`);
  });
}
async function says(what: Locator, text: string | RegExp) {
  await what
    .filter({ hasText: text })
    .first()
    .waitFor({ timeout: T })
    .catch(async () => {
      throw new Error(`[${current}] wanted ${text}, got ${await what.allInnerTexts()}`);
    });
}
const sessionsTool = async (page: Page) => {
  const phone = page.locator(".tab").filter({ hasText: "Sessions" });
  if (await phone.count()) return phone.click();
  await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
};
async function pluginMode(page: Page, mode: string) {
  await page.getByRole("button", { name: "Display options" }).click();
  const line = page.locator(".display-pop .pop-line").filter({ hasText: "Plugin sessions" });
  await line.locator(".seg-opt").filter({ hasText: mode }).click();
  await line.locator(".seg-opt.on").filter({ hasText: mode }).waitFor();
  await page.keyboard.press("Escape");
}

await run(
  {
    daemonPort,
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6887),
    dist: process.env.PAGES_DIST,
    hostEnv,
  },
  async ({ url, host: a, scratch, context, addHost }) => {
    const b = await addHost(daemonPort + 1, hostEnv);
    const [onA, onB] = await Promise.all([session(a), session(b)]);
    const dir = (name: string) => {
      const d = path.join(scratch, "work", name);
      mkdirSync(d, { recursive: true });
      return d;
    };
    const [acme, bots, beta] = [dir("acme"), dir("bots-only"), dir("beta")];
    const link = async (c: typeof onA, id: string, code: string, capabilities: string[]) => {
      const spec = { id, version: "1.0.0", apiVersion: 2, code, capabilities };
      await c.pluginsDevLink(await writeFixturePlugin(path.join(scratch, `dev-${id}`), spec));
    };
    const spawn = async (
      c: typeof onA,
      cwd: string,
      title: string,
      prompt = "hello",
      model?: string,
    ) => {
      const params = { cwd, title, prompt, model };
      const r = await c.pluginsRpcCall({ pluginId: "fx.bot", method: "spawn", params });
      return (r.result as { id: string }).id;
    };
    const own = (c: typeof onA, cwd: string, title: string, labels = {}, prompt = "hello") =>
      c.createAgent({ provider: "mock", cwd, title, labels, initialPrompt: prompt });
    const caps = ["rpc", "workspaces.read", "agent.read", "agent.manage"];

    const ctx = await context();
    const page = await ctx.newPage();
    watch(page);

    await step("set up", async () => {
      for (const d of [acme, bots]) await onA.addProject(d);
      await onB.addProject(beta);
      await own(onA, acme, "My feature");
      await own(onA, acme, "My bugfix");
      const seed = await own(onA, bots, "Seed");
      await own(onB, beta, "Seed B");
      await link(onA, "fx.bot", BOT, caps);
      await onA.pluginsSetRemoteControl("fx.bot", true);
      await link(onA, "fx.plain", "export default () => {};", ["rpc"]);
      await link(onB, "fx.bot", BOT, caps);
      await onB.pluginsSetRemoteControl("fx.bot", true);
      await pairFirst(page, url, a);
      for (const t of ["Bot one", "Bot two"]) await spawn(onA, acme, t);
      await spawn(onA, bots, "Bot three");
      await onA.archiveAgent(seed.id);
    });

    await step("an old list moves to Hide once; Group chosen later stays", async () => {
      await page.evaluate(() =>
        localStorage.setItem(
          "frogg-next:session-list",
          JSON.stringify({ prefs: { plugins: "group", group: "project" }, hidden: [] }),
        ),
      );
      // The running app would write its own state back on the way out.
      await page.goto("about:blank");
      await page.goto(url);
      await sessionsTool(page);
      await shows("own sessions", list(page), ["My feature", "My bugfix"]);
      await says(note(page), "3 plugin sessions hidden");
      check(!(await note(page).innerText()).includes("need"), "nothing needs the owner yet");
      await pluginMode(page, "Group");
      await shows("grouped", list(page), [
        "My feature",
        "My bugfix",
        "Bot one",
        "Bot two",
        "Bot three",
      ]);
      check((await note(page).count()) === 0, "says something is hidden when nothing is");
      await page.reload();
      await sessionsTool(page);
      await says(list(page), "Bot three");
      await pluginMode(page, "Hide");
      await shows("hidden again", list(page), ["My feature", "My bugfix"]);
    });

    await step("a project with only plugin sessions says so", async () => {
      const g = list(page).locator(".sgroup").filter({ hasText: "bots-only" });
      await says(g, "1 plugin session hidden");
    });

    await step("the Plugins icon has a ring only while a plugin session works", async () => {
      const ringOn = page.locator('[aria-label="Plugins"] .work-ring.on');
      const long = "five-minute-stream";
      const mine = await onA.createAgent({
        provider: "mock",
        model: long,
        cwd: acme,
        title: "Mine",
      });
      await onA.sendAgentMessage(mine.id, "hello");
      const row = list(page).locator('.srow2[data-st="working"]').filter({ hasText: "Mine" });
      await row.waitFor({ timeout: T });
      await page.locator(".work-ring").waitFor({ state: "attached", timeout: T });
      check((await ringOn.count()) === 0, "a ring for the owner's own session");
      await onA.archiveAgent(mine.id);
      const id = await spawn(onA, acme, "Bot works", "hello", long);
      await ringOn.waitFor({ timeout: T });
      await shot(page, "ring-desktop");
      // The cards say which plugin it is.
      await openPlugins(page);
      const busy = card(page, "Fixture fx.bot");
      await busy.locator(".pl-ico .work-ring.on").waitFor({ timeout: T });
      await says(busy.locator(".pl-chip.work"), "1 working");
      const plain = card(page, "Fixture fx.plain");
      check((await plain.locator(".work-ring.on, .pl-chip.work").count()) === 0, "fx.plain works");
      await shot(page, "cards-working-desktop");
      // The chip goes straight to the plugin's sessions.
      await busy.locator(".pl-chip.work").click();
      await says(tab(page).locator(".srow2"), "Bot works");
      await page.locator(".pl-head .work-ring.on").waitFor({ timeout: T });
      await shot(page, "detail-working-desktop");
      await openPlugins(page);
      await onA.cancelAgent(id);
      await busy.locator(".pl-chip.work").waitFor({ state: "detached", timeout: T });
      check((await busy.locator(".work-ring.on").count()) === 0, "a ring left on the card");
      await ringOn.waitFor({ state: "detached", timeout: T });
      await onA.archiveAgent(id);
      await sessionsTool(page);
    });

    let asks = "";
    await step("what needs you shows without opening anything", async () => {
      asks = await spawn(onA, acme, "Bot asks", "request permission");
      await says(note(page), "4 plugin sessions hidden");
      await says(note(page), "1 needs attention");
      await spawn(onA, acme, "Bot fails", "emit a turn failure");
      await says(note(page), "2 need attention");
      await shows("still not in the list", list(page), ["My feature", "My bugfix"]);
      const badge = (tool: string) =>
        page.locator(`[aria-label="${tool}"] .badge`).filter({ visible: true });
      if (await page.locator(".ri, .rail").count()) {
        await says(badge("Plugins"), "2");
        await says(badge("Inbox"), "2");
        check((await badge("Sessions").count()) === 0, "Sessions counts what it does not list");
      }
      await shot(page, "main-hidden-desktop");
    });

    await step("filter and Ctrl+K still find them", async () => {
      await page.keyboard.press("/");
      await page.keyboard.type("Bot t");
      await shows("filtered", list(page), ["Bot two", "Bot three"]);
      await shot(page, "main-search-desktop");
      await page.keyboard.press("Escape");
      await page.keyboard.press("Control+k");
      const rows = page.locator(".palette-row");
      await says(rows, "My feature");
      check((await rows.filter({ hasText: "Bot" }).count()) === 0, "unasked for in Ctrl+K");
      await page.keyboard.type("Bot one");
      await says(rows, "Bot one");
      await shot(page, "palette-desktop");
      await page.keyboard.press("Escape");
    });

    await step("j and k stay with the owner's sessions", async () => {
      const seen = new Set<string>();
      await page.locator(".palette-layer").waitFor({ state: "detached" });
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      for (let i = 0; i < 5; i++) {
        await page.keyboard.press(i % 2 ? "k" : "j");
        await page.waitForTimeout(150);
        seen.add((await list(page).locator(".srow2.on .srow2-title").first().innerText()).trim());
      }
      check(seen.size === 2, `walked ${[...seen]}`);
    });

    await step("the note opens the plugin's Sessions tab", async () => {
      await own(onA, acme, "Bot helper", { "frogg.parent-agent-id": asks }, "request permission");
      await note(page).click();
      await shows("the plugin's own", tab(page), [
        "Bot one",
        "Bot two",
        "Bot three",
        "Bot asks",
        "Bot helper",
        "Bot fails",
      ]);
      const nested = tab(page).locator(".srow2.nested");
      check((await titles(tab(page))).indexOf("Bot helper") > 0, "the helper leads");
      await says(nested, "Bot helper");
      const t = seg(page, "Sessions");
      check((await t.innerText()).replace(/\s+/g, " ").includes("· 5"), await t.innerText());
      await says(t.locator(".seg-badge"), "3");
      await shot(page, "plugin-tab-desktop");
    });

    await step("rows have the main list's menu and open the session", async () => {
      await tab(page).locator(".srow2").filter({ hasText: "Bot one" }).click({ button: "right" });
      await page.getByText("Rename…").waitFor();
      await shot(page, "plugin-tab-menu-desktop");
      await page.keyboard.press("Escape");
      await tab(page).locator(".srow2").filter({ hasText: "Bot asks" }).first().click();
      await page.getByText("Waiting for you").waitFor({ timeout: T });
      // Still in Plugins, beside a list of this plugin's sessions only.
      const pane = page.getByTestId("plugin-sessions-pane");
      await pane.waitFor({ timeout: T });
      check(
        (await page.locator(".slist-scope", { hasText: "All projects" }).count()) === 0,
        "in Sessions",
      );
      await says(pane.locator(".srow2.on"), "Bot asks");
      check(!(await titles(pane)).includes("My feature"), "the pane lists the owner's sessions");
      await shot(page, "session-open-desktop");
      await pane.locator(".srow2").filter({ hasText: "Bot two" }).first().click();
      await says(pane.locator(".srow2.on"), "Bot two");
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      await page.keyboard.press("/");
      await page.keyboard.type("asks");
      await shows("filtered pane", pane, ["Bot asks", "Bot helper"]);
      await page.keyboard.press("Escape");
      // The head leads to the plugin's Sessions tab, and browser-style back returns.
      await pane.locator(".slist-scope").click();
      await seg(page, "Sessions").waitFor({ timeout: T });
      await tab(page).locator(".srow2").filter({ hasText: "Bot asks" }).first().click();
      await page.getByText("Waiting for you").waitFor({ timeout: T });
      // From one of its sessions, j walks the plugin's.
      await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
      await page.keyboard.press("j");
      await page.getByText("Waiting for you").waitFor({ state: "detached", timeout: T });
      await pane.locator(".srow2.on").first().waitFor({ timeout: T });
    });

    await step("cards count; only plugins that can start agents have the tab", async () => {
      // The nav opens the list even with a plugin's page up.
      await openPlugins(page);
      await says(card(page, "Fixture fx.bot").locator(".pl-chip"), "5 sessions");
      // j opened the failed one, which counts no more.
      await says(card(page, "Fixture fx.bot").locator(".pl-chip"), "2 need attention");
      check((await page.locator(".pl-card.attention").count()) === 1, "one card stands out");
      check(!/session/i.test(await card(page, "Fixture fx.plain").innerText()), "fx.plain counts");
      await shot(page, "cards-desktop");
      await card(page, "Fixture fx.plain").click();
      await seg(page, "Overview").waitFor();
      check((await seg(page, "Sessions").count()) === 0, "a tab for a plugin that can't");
      // As Protofrogg does: a session with its label, made by an ordinary client.
      const s = await own(onA, acme, "Labelled", { "frogg.createdBy": "plugin:fx.plain" });
      await seg(page, "Sessions · 1").click();
      await shows("labelled", tab(page), ["Labelled"]);
      // The tab stays, empty, when its last session goes.
      await onA.archiveAgent(s.id);
      await tab(page).getByText("No sessions").waitFor({ timeout: T });
      await shot(page, "plugin-tab-empty-desktop");
    });

    await step("answering clears it", async () => {
      await page.locator(".pl-crumb-back").click();
      await card(page, "Fixture fx.bot").locator(".pl-chip").filter({ hasText: "need" }).click();
      const row = tab(page).locator(".srow2").filter({ hasText: "Bot asks" }).first();
      await row.click();
      await page
        .getByRole("button", { name: /^(Allow|Approve)/ })
        .first()
        .click();
      await openPlugins(page);
      await card(page, "Fixture fx.bot").click();
      await says(seg(page, "Sessions").locator(".seg-badge"), "1");
    });

    await step("sessions on another host open there", async () => {
      await page.goto(`${url}&pair=${encodeURIComponent(b.pairUrl)}`);
      const add = page.getByRole("button", { name: /Add and authorize|Add host|Connect/ }).first();
      await add.or(list(page)).first().waitFor({ timeout: T });
      if (await add.count()) await add.click();
      await spawn(onB, beta, "Bot on B");
      await sessionsTool(page);
      await says(note(page), "6 plugin sessions hidden");
      await note(page).click();
      const rows = page.locator(".pop .pop-item, .menu .pop-item");
      check((await rows.count()) === 2, `offers ${await rows.allInnerTexts()}`);
      await shot(page, "note-menu-desktop");
      await rows.filter({ hasText: "1 session" }).click();
      await shows("host B's", tab(page), ["Bot on B"]);
    });

    const state = await ctx.storageState();
    await step("phone", async () => {
      const phone = await (await context(true, state)).newPage();
      watch(phone);
      await phone.goto(url);
      await phone.locator(".tab").first().waitFor({ timeout: T });
      await sessionsTool(phone);
      await says(note(phone), "6 plugin sessions hidden");
      await shot(phone, "main-hidden-phone");
      await note(phone).click();
      await phone.locator(".pop-item").filter({ hasText: "5 sessions" }).click();
      await says(tab(phone), "Bot two");
      const wide = await phone.evaluate(widerThanWindow, ".pl-sessions *");
      check(!wide, "the tab is wider than the phone");
      await shot(phone, "plugin-tab-phone");
      // A phone pushes the session over the tab, and back uncovers it.
      await tab(phone).locator(".srow2").filter({ hasText: "Bot two" }).first().click();
      await phone.locator(".tab").first().waitFor({ state: "detached", timeout: T });
      await shot(phone, "session-open-phone");
      await phone.goBack();
      await says(tab(phone), "Bot two");
      await phone.locator(".pl-crumb-back").click();
      await says(card(phone, "Fixture fx.bot").locator(".pl-chip"), "5 sessions");
      await shot(phone, "cards-phone");
      await spawn(onA, acme, "Bot works", "hello", "five-minute-stream");
      await phone.locator(".tab").filter({ hasText: "More" }).click();
      await phone.locator(".tm-row .work-ring.on").waitFor({ timeout: T });
      await says(phone.locator(".tm-row").filter({ hasText: "Plugins" }).locator(".badge"), /\d/);
      await shot(phone, "more-phone");
    });
    console.log("plugin sessions: ok");
  },
);

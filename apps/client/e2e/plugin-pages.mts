// Walks a plugin that draws its own page (docs/plans/plugin-pages.md) and one with only
// declarative panels, on a desktop and a phone, against a real daemon (see plugins-rig.mts).
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/plugin-pages.mts
//
// Env: PAGES_DAEMON_PORT (6897), PAGES_WEB_PORT (6898), PAGES_SHOTS (screenshot directory),
// PAGES_BEFORE=1 with PAGES_DIST=<bundle> only takes shots of an older bundle.
import { mkdirSync } from "node:fs";
import path from "node:path";
import type { Frame, Page } from "playwright";
import type { FixturePluginSpec } from "../../../packages/server/src/server/plugins/test-fixtures.js";
import { button, card, dialog, openPlugins, pairFirst, run, seg, T } from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
const before = process.env.PAGES_BEFORE === "1";
if (shots) mkdirSync(shots, { recursive: true });

const PEOPLE = ["Ada", "Ben", "Cleo", "Dev", "Eli", "Fay", "Gus", "Hana", "Ivo", "Jun"];
const PANELS = [
  { id: "status", title: "Status", kind: "markdown" },
  { id: "setup", title: "Setup", kind: "markdown" },
  { id: "people", title: "People", kind: "form" },
  { id: "activity", title: "Activity", kind: "list" },
];
const daemonHalf = `export default function activate(ctx) {
  const people = ${JSON.stringify(PEOPLE)};
  const roles = Object.fromEntries(people.map((p) => [p, "viewer"]));
  let runs = 0;
  ctx.rpc.handle("panel.status.render", () => ({ kind: "markdown",
    markdown: "## Status\\n\\nThe relay is **online**. 3 people are connected.\\n\\n- Address: relay.example\\n- Version: 1.4.0" }));
  ctx.rpc.handle("panel.setup.render", () => ({ kind: "markdown",
    markdown: "1. Add the bot to your server.\\n2. Choose a channel.\\n3. Give people a role below." }));
  ctx.rpc.handle("panel.people.render", () => ({ kind: "form", submitLabel: "Save roles", values: { ...roles },
    fields: people.map((p) => ({ key: p, title: p, type: "select", description: p.toLowerCase() + "@example.com",
      options: [{ value: "viewer", label: "Viewer" }, { value: "editor", label: "Editor" }, { value: "admin", label: "Admin" }] })) }));
  ctx.rpc.handle("panel.people.submit", ({ values }) => { Object.assign(roles, values); return {}; });
  ctx.rpc.handle("panel.activity.render", () => ({ kind: "list", items: [
    { id: "1", title: "Ada joined", subtitle: "2 minutes ago", badge: "new" },
    { id: "2", title: "Ben sent a prompt", subtitle: "10 minutes ago" },
    { id: "3", title: "Commands run: " + runs, subtitle: "since it started" }] }));
  ctx.rpc.handle("resync", () => { runs += 1; return { message: "Synced " + runs }; });
  ctx.rpc.handle("people", () => people);
}`;
const clientHalf = (tag: string) => `
const css = \`
  .page { padding: 20px; display: grid; gap: 14px; grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr)); align-items: start; }
  #end { grid-column: 1 / -1; margin-top: 600px; }
  .card { background: var(--panel); border: var(--bw) solid var(--line); border-radius: var(--r-card); padding: 14px; }
  h2 { font: 600 15px var(--font-display); margin: 0 0 10px; }
  .row { display: flex; justify-content: space-between; padding: 8px 0; border-top: 1px solid var(--line); color: var(--muted); }
  button { background: var(--cyan); color: var(--on-accent); border: 0; border-radius: var(--r-button); padding: 7px 12px; }
\`;
export const views = {
  async main(root, ctx) {
    root.dataset.scheme0 = ctx.theme.scheme;
    root.dataset.panel0 = ctx.theme.tokens.panel;
    root.dataset.var0 = getComputedStyle(document.documentElement).getPropertyValue("--panel");
    const people = await ctx.rpc.call("people");
    root.innerHTML = "<style>" + css + "</style><div class=page>" +
      "<div class=card><h2>Relay ${tag}</h2><div class=row>Online<b>3 people</b></div><button id=copy>Copy invite</button> <button id=settings>Settings</button> <button id=close>Close</button></div>" +
      "<div class=card><h2>People</h2>" + people.map((p) => "<div class=row>" + p + "<span>Viewer</span></div>").join("") + "</div>" +
      "<div class=card><h2>Activity</h2><div class=row>Ada joined<span>2 min</span></div></div>" +
      "<div class=card id=end>The end</div>";
    const on = (id, fn) => root.querySelector("#" + id).addEventListener("click", fn);
    on("copy", async () => { root.dataset.copied = String(await ctx.ui.copyText("invite-123")); });
    on("settings", () => ctx.view.openSettings());
    on("close", () => ctx.view.close());
    root.dataset.auto = String(await ctx.ui.copyText("stolen"));
    ctx.theme.onChange((t) => { root.dataset.changed = t.scheme + " " + t.tokens.panel; });
    await ctx.settings.set("seen", Date.now());
  },
  about(root) { root.textContent = "About this plugin"; },
  broken() { throw new Error("no data"); },
};
export default function activate(ctx) {}
`;
const pages = (version: string): FixturePluginSpec => ({
  id: "fx.pages",
  version,
  apiVersion: 2,
  scope: "hybrid",
  capabilities: ["rpc", "ui.contribute", "ui.view", "settings.store"],
  contributes: {
    panels: PANELS,
    commands: [{ id: "resync", title: "Sync now", description: "Reads everyone's role again" }],
    views: [
      { id: "main", title: "Relay" },
      { id: "about", title: "About" },
      { id: "broken", title: "Broken" },
    ],
    settings: [{ key: "channel", title: "Channel", type: "string" }],
  },
  code: daemonHalf,
  clientCode: clientHalf(version),
});
const panelsOnly: FixturePluginSpec = {
  ...pages("1.0.0"),
  id: "fx.panels",
  scope: "daemon",
  capabilities: ["rpc", "ui.contribute"],
  contributes: { panels: PANELS, commands: pages("1").contributes!.commands },
  clientCode: undefined,
};
// Its panels and command on tabs of its own, and Settings before Overview.
const tabbed: FixturePluginSpec = {
  ...panelsOnly,
  id: "fx.tabs",
  capabilities: ["rpc", "ui.contribute", "settings.store"],
  contributes: {
    ...panelsOnly.contributes,
    settings: pages("1").contributes!.settings,
    tabs: [
      { id: "relay", title: "Relay", panels: ["activity", "status"], commands: ["resync"] },
      "settings",
      { id: "people", title: "Team", panels: ["people"] },
    ],
  },
};
const clientOnly: FixturePluginSpec = {
  id: "fx.local",
  version: "1.0.0",
  scope: "client",
  capabilities: ["ui.view", "settings.store"],
  contributes: { views: [{ id: "main", title: "Local page" }] },
  clientCode: `export const views = { async main(root, ctx) {
    root.dataset.settingsTab = String("openSettings" in ctx.view);
    root.dataset.starts = String(((await ctx.settings.get("starts")) ?? 0) + 1);
    await ctx.settings.set("starts", Number(root.dataset.starts));
    root.append("Local page body");
  } };
  export default function activate() {}`,
};

const problems: string[] = [];
let current = "start";
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(`[${current}] ${what}`);
};
const step = async (name: string, body: () => Promise<void>) => {
  current = name;
  console.log(`· ${name}`);
  await body();
  check(problems.length === 0, `errors:\n${problems.join("\n")}`);
};
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};
function watch(page: Page) {
  page.on("console", (m) => {
    if (m.type() === "error" && !m.location().url.endsWith("/index.v2.json"))
      problems.push(`[${current}] ${m.text()}`);
  });
  page.on("pageerror", (e) => problems.push(`[${current}] ${e.message}`));
  // A busy machine raises this one over the cards.
  void page.addLocatorHandler(
    page.locator(".toast-slot").filter({ hasText: "Host CPU" }),
    async (toast) => toast.getByRole("button", { name: "Dismiss" }).click(),
  );
}

const FRAME = 'iframe[data-frogg-plugin-view="main"]';
async function viewFrame(page: Page): Promise<Frame> {
  await page.locator(".pl-view-frame.ready").waitFor({ timeout: T });
  const frame = await (await page.locator(FRAME).elementHandle())!.contentFrame();
  return frame!;
}
const data = (f: Frame, key: string) =>
  f.evaluate((k) => document.getElementById("root")!.dataset[k], key);

/** The page's frame reaches the pane's edges, and nothing around it scrolls. */
async function fills(page: Page) {
  const r = await page.evaluate((sel) => {
    const f = document.querySelector(sel)!.getBoundingClientRect();
    const pane = document.querySelector(".pl")!.getBoundingClientRect();
    const tabs = document.querySelector(".pl-tabs")!.getBoundingClientRect();
    const scroll = document.querySelector(".pl-detail")!;
    return {
      left: f.left - pane.left,
      right: pane.right - f.right,
      bottom: pane.bottom - f.bottom,
      top: f.top - tabs.bottom,
      nested: scroll.scrollHeight - scroll.clientHeight,
    };
  }, FRAME);
  for (const [k, v] of Object.entries(r)) check(Math.abs(v) <= 14, `${k} gap is ${v}px`);
  check(r.left <= 1 && r.right <= 1 && r.bottom <= 1, `not edge to edge: ${JSON.stringify(r)}`);
}

const THEMES = [
  "graphite",
  "graphite-light",
  "material",
  "material-light",
  "blue-tech",
  "clean",
  "clean-light",
  "claude",
  "claude-light",
];

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6897),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6898),
    dist: process.env.PAGES_DIST,
  },
  async ({ url, host, repo, context }) => {
    await repo.publish([pages("1.0.0"), panelsOnly, tabbed, clientOnly]);
    const ctx = await context();
    await ctx.grantPermissions(["clipboard-read", "clipboard-write"]);
    const page = await ctx.newPage();
    watch(page);

    await step("install", async () => {
      await pairFirst(page, url, host);
      await openPlugins(page);
      await button(page, "Add source").click();
      await page.getByPlaceholder(/plugin repository URL/).fill(repo.url);
      await page.getByRole("button", { name: "Add source" }).last().click();
      await page.getByText("Fixture repo").first().waitFor({ timeout: T });
      await openPlugins(page);
      await seg(page, "Browse").click();
      for (const id of ["fx.pages", "fx.panels", "fx.tabs"]) {
        await card(page, `Fixture ${id}`).getByRole("button", { name: "Install" }).click();
        await dialog(page).getByRole("button", { name: "Grant and install" }).click();
        await card(page, `Fixture ${id}`).getByText("Installed 1.0.0").waitFor({ timeout: T });
      }
      await seg(page, "Installed").click();
    });

    if (before) {
      for (const theme of ["material", "material-light"]) {
        await page.goto(`${url}&theme=${theme}`);
        for (const [id, name] of [
          ["fx.panels", "panels"],
          ["fx.pages", "view"],
        ] as const) {
          await openPlugins(page);
          const back = page.locator(".pl-crumb-back");
          if (await back.count()) await back.click();
          await card(page, `Fixture ${id}`).click();
          await seg(page, "Panels & commands").click();
          await page.getByText("Ada joined").waitFor({ timeout: T });
          await shot(page, `before-${name}-desktop-${theme}`);
        }
      }
      const phoneCtx = await context(true, await ctx.storageState());
      const phone = await phoneCtx.newPage();
      await phone.goto(`${url}&theme=material`);
      await phone.locator(".tab").first().waitFor({ timeout: T });
      await openPlugins(phone);
      await card(phone, "Fixture fx.panels").click();
      await seg(phone, "Panels & commands").click();
      await phone.getByText("Ada joined").waitFor({ timeout: T });
      await shot(phone, "before-panels-phone-material");
      return;
    }

    await step("a page that can't run says so and offers the fix", async () => {
      await card(page, "Fixture fx.pages").click();
      await page.getByText("This page runs in the app.").waitFor({ timeout: T });
      check(await seg(page, "Panels & commands").count(), "panels are not reachable");
      await shot(page, "view-not-installed");
      await button(page, "Install on this client").click();
      await viewFrame(page);
    });

    await step("opens straight into its page, edge to edge", async () => {
      await page.locator(".pl-crumb-back").click();
      await card(page, "Fixture fx.pages").click();
      const f = await viewFrame(page);
      await f.getByText("Relay 1.0.0").waitFor({ timeout: T });
      const tabs = await page.locator(".pl .seg-opt").allInnerTexts();
      check(tabs[0] === "Relay" && tabs[1] === "About", `tabs are ${tabs}`);
      await fills(page);
      await f.locator("#end").scrollIntoViewIfNeeded();
      check((await f.evaluate(() => document.documentElement.scrollTop)) > 100, "does not scroll");
    });

    await step("copies only right after a click in the page", async () => {
      const f = await viewFrame(page);
      check((await data(f, "auto")) === "false", "copied without a click");
      await f.locator("#copy").click();
      await page.getByText("Copied to the clipboard").waitFor({ timeout: T });
      check((await data(f, "copied")) === "true", "copyText did not resolve true");
      const text = await page.evaluate(() => navigator.clipboard.readText());
      check(text === "invite-123", `clipboard holds ${text}`);
    });

    await step("follows a theme switch without reloading", async () => {
      const f = await viewFrame(page);
      check((await data(f, "scheme0")) === "dark", "scheme at start");
      check((await data(f, "var0")) === (await data(f, "panel0")), "variables set late");
      await f.evaluate(() => ((window as unknown as { kept: boolean }).kept = true));
      // What theme::apply does; the Settings page can't be open at the same time as this one.
      await page.evaluate(() => {
        const html = document.documentElement;
        html.setAttribute("data-scheme", "light");
        html.style.setProperty("--panel", "#fafafa");
        document.head.append(document.getElementById("frogg-theme")!);
      });
      await f.waitForFunction(
        () => document.getElementById("root")!.dataset.changed === "light #fafafa",
        undefined,
        { timeout: T },
      );
      const now = await f.evaluate(() => ({
        kept: (window as unknown as { kept?: boolean }).kept,
        scheme: getComputedStyle(document.documentElement).colorScheme,
        panel: getComputedStyle(document.querySelector(".card")!).backgroundColor,
      }));
      check(now.kept, "the page was reloaded");
      check(now.scheme === "light" && now.panel === "rgb(250, 250, 250)", JSON.stringify(now));
    });

    await step("opens Settings, fails in one line, closes", async () => {
      await (await viewFrame(page)).locator("#settings").click();
      await page.locator('.pl input[aria-label="Channel"]').waitFor({ timeout: T });
      await seg(page, "Broken").click();
      await page.locator(".pl-half").getByText("no data").waitFor({ timeout: T });
      check(await button(page, "Reload").count(), "no way to fix it");
      await seg(page, "Relay").click();
      await (await viewFrame(page)).locator("#close").click();
      await card(page, "Fixture fx.pages").waitFor({ timeout: T });
    });

    await step("a client plugin's page survives its own settings writes", async () => {
      await seg(page, "Browse").click();
      await seg(page, "Client").click();
      await card(page, "Fixture fx.local").getByRole("button", { name: "Install" }).click();
      await dialog(page).getByRole("button", { name: "Grant and install" }).click();
      await seg(page, "Installed").click();
      await card(page, "Fixture fx.local").click();
      const f = await viewFrame(page);
      await f.getByText("Local page body").waitFor({ timeout: T });
      await page.waitForTimeout(300);
      check(!f.isDetached(), "restarted");
      check((await data(f, "starts")) === "1", "started more than once");
      check((await data(f, "settingsTab")) === "false", "offers a Settings tab it lacks");
    });

    await step("panels: a tidy grid, a form in rows, commands that run", async () => {
      await page.locator(".pl-crumb-back").click();
      await card(page, "Fixture fx.panels").click();
      await seg(page, "Panels & commands").click();
      const panel = (title: string) => page.locator(`.pl-panel[aria-label="${title}"]`);
      await panel("Activity").getByText("Ada joined").waitFor();
      const box = async (title: string) => (await panel(title).boundingBox())!;
      const [status, setup, people, activity] = await Promise.all(
        ["Status", "Setup", "People", "Activity"].map(box),
      );
      check(
        Math.abs(status.y - setup.y) < 1 && setup.x > status.x,
        "Status and Setup not side by side",
      );
      check(people.width > status.width * 1.9, "the form is not full width");
      check(activity.width > status.width * 1.9, "Activity is alone in half a row");
      check(
        (await panel("Status").getByText("Status", { exact: true }).count()) === 1,
        "title shown twice",
      );
      const field = panel("People").locator(".pn-plugin-field").first();
      check((await field.boundingBox())!.height < 60, "a select field takes more than one row");

      const save = panel("People").getByRole("button", { name: "Save roles" });
      const inView = async () => {
        const r = (await save.boundingBox())!;
        return r.y > 0 && r.y + r.height <= 900;
      };
      check(await save.isDisabled(), "Save is on with nothing changed");
      check(await inView(), "Save is out of view");
      await field.locator(".select").click();
      await page.locator(".select-menu .opt").filter({ hasText: "Editor" }).click();
      check(await save.isEnabled(), "Save stays off after a change");
      await save.click();
      await panel("People").getByText("Saved.").waitFor();
      check(await save.isDisabled(), "Save stays on after saving");

      await page.locator(".pl-commands").getByRole("button", { name: "Run" }).click();
      await page.getByText("Synced 1").first().waitFor();
      await panel("Activity").getByRole("button", { name: "Refresh panel" }).click();
      await panel("Activity").getByText("Commands run: 1").waitFor();
    });

    await step("a plugin's own tabs, in its order", async () => {
      await page.locator(".pl-crumb-back").click();
      await card(page, "Fixture fx.tabs").click();
      const panel = (title: string) => page.locator(`.pl-panel[aria-label="${title}"]`);
      await panel("Activity").getByText("Ada joined").waitFor({ timeout: T });
      check(!(await panel("People").count()), "a panel from another tab");
      const tabs = (await page.locator(".pl-tabs .seg-opt").allInnerTexts()).join();
      const want = "Relay,Settings,Team,Overview,Permissions,Panels & commands,Logs,Danger zone";
      check(tabs === want, `tabs are ${tabs}`);
      await page.locator(".pl-commands").getByRole("button", { name: "Run" }).click();
      await page.getByText("Synced 1").first().waitFor();
      await shot(page, "own-tabs");
      await seg(page, "Team").click();
      await panel("People").getByRole("button", { name: "Save roles" }).waitFor({ timeout: T });
      await seg(page, "Panels & commands").click();
      await panel("Setup").waitFor({ timeout: T });
      check((await page.locator(".pl-panel").count()) === 1, "a placed panel shows twice");
    });

    const state = await ctx.storageState();
    await step("every built-in theme", async () => {
      const seen = new Set<string>();
      for (const theme of THEMES) {
        await page.goto(`${url}&theme=${theme}`);
        await openPlugins(page);
        await card(page, "Fixture fx.pages").click();
        const f = await viewFrame(page);
        await fills(page);
        const inside = await f
          .locator(".card")
          .first()
          .evaluate((e) => {
            const s = getComputedStyle(e);
            return `${s.backgroundColor} ${s.color} ${getComputedStyle(document.documentElement).colorScheme}`;
          });
        const outside = await page.evaluate(() => {
          const d = document.createElement("div");
          d.style.cssText = "background:var(--panel);color:var(--text)";
          document.body.append(d);
          const s = getComputedStyle(d);
          const r = `${s.backgroundColor} ${s.color} ${document.documentElement.dataset.scheme}`;
          d.remove();
          return r;
        });
        check(inside === outside, `${theme}: ${inside} inside, ${outside} outside`);
        seen.add(inside);
        await shot(page, `after-view-desktop-${theme}`);
        await page.locator(".pl-crumb-back").click();
        await card(page, "Fixture fx.panels").click();
        await seg(page, "Panels & commands").click();
        await page.locator(".pl-panel").getByText("Ada joined").waitFor();
        await shot(page, `after-panels-desktop-${theme}`);
      }
      check(seen.size === THEMES.length, "themes look the same");
    });

    await step("phone", async () => {
      for (const theme of ["material", "material-light"]) {
        const phoneCtx = await context(true, state);
        const phone = await phoneCtx.newPage();
        watch(phone);
        await phone.goto(`${url}&theme=${theme}`);
        await phone.locator(".tab").first().waitFor({ timeout: T });
        await openPlugins(phone);
        await card(phone, "Fixture fx.pages").click();
        await viewFrame(phone);
        await fills(phone);
        check(!(await phone.locator(".pl-head").isVisible()), "a second title bar");
        await shot(phone, `after-view-phone-${theme}`);
        await phone.locator(".pl-crumb-back").click();
        await card(phone, "Fixture fx.panels").click();
        await seg(phone, "Panels & commands").click();
        await phone.locator(".pl-panel").getByText("Ada joined").waitFor();
        const wide = await phone.evaluate(() => {
          for (const e of document.querySelectorAll(".pl-panel, .pl-panel *"))
            if (e.getBoundingClientRect().right > innerWidth + 1) return true;
          return false;
        });
        check(!wide, "panels are wider than the phone");
        await shot(phone, `after-panels-phone-${theme}`);
        await phoneCtx.close();
      }
    });
    console.log("plugin pages: ok");
  },
);

// Walks the client half of a plugin two hosts link from a folder (docs/plans/plugin-pages.md, B):
// asked for once, reloaded, asked for again when it wants more, never run against another host,
// set beside a signed copy, stopped in every window at once, unable to leave its frame, and gone
// after an unlink. Real daemons, see plugins-rig.mts.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/plugin-dev-client.mts
//
// Env: PAGES_DAEMON_PORT (6891, and the one after it), PAGES_WEB_PORT (6893, and the two after it),
// PAGES_DIST, PAGES_SHOTS (screenshot directory). PAGES_FORBIDDEN_DIST: a second build, made with
// FROGG_BRAND_DIR naming a brand that sets plugins.developerMode to "forbidden" (or stamped with a
// stable version), to check that such an app has nothing to do with linked plugins.
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import path from "node:path";
import type { Frame, Page } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import {
  writeFixturePlugin,
  type FixturePluginSpec,
} from "../../../packages/server/src/server/plugins/test-fixtures.js";
import {
  button,
  card,
  dialog,
  openPlugins,
  pairFirst,
  root,
  run,
  seg,
  T,
  until,
  type Host,
} from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const daemonPort = Number(process.env.PAGES_DAEMON_PORT ?? 6891);
const webPort = Number(process.env.PAGES_WEB_PORT ?? 6893);
const dist = path.resolve(process.env.PAGES_DIST ?? path.join(root, "apps/client/ui/dist"));
const forbiddenDist = process.env.PAGES_FORBIDDEN_DIST;
if (forbiddenDist && !existsSync(path.join(forbiddenDist, "index.html")))
  throw new Error(`no build in ${forbiddenDist}`);

const CAPS = ["rpc", "ui.contribute", "ui.view", "settings.store"];
/** `host` is what the daemon half answers, `code` marks the client half. */
const linked = (host: string, code: string, capabilities = CAPS): FixturePluginSpec => ({
  id: "fx.dev",
  version: "0.1.0",
  apiVersion: 2,
  scope: "hybrid",
  capabilities,
  contributes: { views: [{ id: "main", title: "Relay" }] },
  code: `export default (ctx) => ctx.rpc.handle("who", () => "${host}");`,
  clientCode: `export const views = { async main(root, ctx) {
    const runs = ((await ctx.settings.get("runs")) ?? 0) + 1;
    await ctx.settings.set("runs", runs);
    root.style.padding = "20px";
    root.textContent = "code ${code}, host " + (await ctx.rpc.call("who")) + ", dev " + ctx.plugin.dev + ", run " + runs;
  } };
  export default function activate() {}`,
});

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

/** A session of its own on `host`, as the CLI has. */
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

const frames = (page: Page) => page.locator('iframe[data-frogg-plugin="fx.dev"]');
const viewText = async (page: Page) => {
  const el = await page
    .locator('iframe[data-frogg-plugin-view="main"]')
    .elementHandle({ timeout: 500 })
    .catch(() => null);
  const frame: Frame | null = (await el?.contentFrame()) ?? null;
  return (await frame?.evaluate(() => document.getElementById("root")?.textContent)) ?? "";
};
async function shows(page: Page, text: string) {
  let last = "";
  await until(`"${text}"`, async () => (last = await viewText(page)).startsWith(text)).catch(() => {
    throw new Error(`[${current}] wanted "${text}", the view says "${last}"`);
  });
}
async function openView(page: Page) {
  await openPlugins(page);
  const back = page.locator(".pl-crumb-back");
  if (await back.count()) await back.click();
  await card(page, "Fixture fx.dev").click();
  await seg(page, "Relay").waitFor();
}
/** It is asking, with nothing of it running. */
async function asks(page: Page, text: RegExp) {
  await page.locator(".pl-half").filter({ hasText: text }).waitFor({ timeout: T });
  check((await frames(page).count()) === 0, "it runs before it was accepted");
}
const FIRST = /with code this host sends/;
async function allow(page: Page) {
  await button(page, "Review…").click();
  await dialog(page).getByRole("button", { name: "Run it here" }).click();
}
async function switchTo(page: Page, index: number) {
  await page.keyboard.press("Control+k");
  await page.keyboard.type("Switch host");
  await page.getByText("Switch host", { exact: true }).first().click();
  await page.locator(".host-main").nth(index).click();
}
/** Makes the page's hosts look older: no `pluginDevClient`. Returns the requests for it. */
const withoutFeature = (page: Page) => countRequests(page, true);
/** The page's requests for client code; `strip` hides the hosts' feature from it as well. */
async function countRequests(page: Page, strip = false) {
  const asked: string[] = [];
  await page.routeWebSocket(/\/ws/, (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((m) => {
      if (String(m).includes("plugins.dev.get_client")) asked.push(String(m));
      server.send(m);
    });
    server.onMessage((m) =>
      ws.send(strip && typeof m === "string" ? m.replace('"pluginDevClient":true', '"x":true') : m),
    );
  });
  return asked;
}
const stored = (page: Page) =>
  page.evaluate(() => ({
    halves: localStorage.getItem("frogg.dev-plugin-halves.v1") ?? "",
    signed: localStorage.getItem("frogg.client-plugins.v1") ?? "",
  }));

await run(
  {
    daemonPort,
    webPort,
    dist,
    // Host A also serves the app itself, for the headers it sends with it.
    hostEnv: {
      FROGG_WEB_UI_ENABLED: "true",
      FROGG_WEB_UI_DIST_DIR: dist,
      FROGG_WEB_UI_PORT: String(webPort + 1),
    },
  },
  async ({ url, host: a, repo, scratch, context, addHost, serve }) => {
    const b = await addHost(daemonPort + 1);
    const [onA, onB] = await Promise.all([session(a), session(b)]);
    const write = (host: "A" | "B", code: string, caps?: string[]) =>
      writeFixturePlugin(path.join(scratch, `dev-${host}`), linked(host, code, caps));
    const dirA = await write("A", "a1");
    const dirB = await write("B", "b1");
    const ctx = await context();
    const page = await ctx.newPage();
    watch(page);

    await step("asks once, and says what it is", async () => {
      await pairFirst(page, url, a);
      await onA.pluginsDevLink(dirA);
      await openView(page);
      await asks(page, FIRST);
      await shot(page, "dev-ask");
      await button(page, "Review…").click();
      await dialog(page).getByText("Run Fixture fx.dev on this device?").waitFor();
      await dialog(page).getByText("This is unsigned code from").waitFor();
      await dialog(page).locator(".pl-consent-cap").first().waitFor();
      await shot(page, "dev-consent");
      await dialog(page).getByRole("button", { name: "Cancel" }).click();
      await asks(page, FIRST);
      await allow(page);
      await shows(page, "code a1, host A, dev true, run 1");
      await page.getByTestId("plugin-crumb").getByText("Unsigned, from").waitFor();
      await shot(page, "dev-view");
    });

    await step("keeps the acceptance, not the code", async () => {
      const s = await stored(page);
      check(s.halves.includes('"fx.dev"') && !s.halves.includes("code a1"), s.halves);
      check(!s.signed.includes("fx.dev"), "stored as an installed plugin");
      await page.goto(url);
      await openView(page);
      await shows(page, "code a1, host A, dev true, run 2");
    });

    await step("changed code runs without asking", async () => {
      await write("A", "a2");
      await shows(page, "code a2, host A");
      check((await dialog(page).count()) === 0, "it asked");
    });

    await step("stopping and allowing it reach every window", async () => {
      const other = await ctx.newPage();
      watch(other);
      await other.goto(url);
      await openView(other);
      await shows(other, "code a2, host A");
      // Each window saves a setting as its view starts. That must not restart the others.
      const runs = async () => /"runs":(\d+)/.exec((await stored(page)).halves)?.[1];
      const before = await runs();
      await page.waitForTimeout(1500);
      check((await runs()) === before, "the windows restart each other");

      await seg(page, "Overview").click();
      await button(page, "Stop running it here").click();
      await asks(page, FIRST);
      await asks(other, FIRST);
      await allow(other);
      await shows(other, "code a2, host A");
      await openView(page);
      await shows(page, "code a2, host A");
      await other.close();
    });

    await step("more permissions ask again, fewer don't", async () => {
      await write("A", "a3", [...CAPS, "network"]);
      await asks(page, /now wants more permissions/);
      await shot(page, "dev-more");
      await allow(page);
      await shows(page, "code a3, host A");
      await write("A", "a4");
      await shows(page, "code a4, host A");
    });

    await step("a client file that can't be sent stops it, and it recovers", async () => {
      rmSync(path.join(dirA, "dist/client.js"));
      await page
        .locator(".pl-half")
        .filter({ hasText: /couldn't send .*missing/ })
        .waitFor({ timeout: T });
      check((await frames(page).count()) === 0, "it still runs");
      writeFileSync(path.join(dirA, "dist/client.js"), linked("A", "a5").clientCode!);
      await shows(page, "code a5, host A");
    });

    await step("another host's code for the same id is its own question", async () => {
      await onB.pluginsDevLink(dirB);
      await page.goto(`${url}&pair=${encodeURIComponent(b.pairUrl)}`);
      await page.getByRole("button", { name: "Add and authorize", exact: true }).click();
      await until("host B active", async () => (await frames(page).count()) === 0);
      await openView(page);
      await asks(page, FIRST);
      await allow(page);
      await shows(page, "code b1, host B, dev true, run 1");
      await switchTo(page, 0);
      await openView(page);
      await shows(page, "code a5, host A");
      await switchTo(page, 1);
      await openView(page);
      await shows(page, "code b1, host B, dev true");
    });

    await step("a signed copy steps aside while its id is linked", async () => {
      await onB.pluginsDevUnlink("fx.dev");
      await until("stopped", async () => (await frames(page).count()) === 0);
      await repo.publish([{ ...linked("B", "signed"), version: "1.0.0" }]);
      await openPlugins(page);
      const back = page.locator(".pl-crumb-back");
      if (await back.count()) await back.click();
      await button(page, "Add source").click();
      await page.getByPlaceholder(/plugin repository URL/).fill(repo.url);
      await page.getByRole("button", { name: "Add source" }).last().click();
      await page.getByText("Fixture repo").first().waitFor({ timeout: T });
      await openPlugins(page);
      await seg(page, "Browse").click();
      await card(page, "Fixture fx.dev").getByRole("button", { name: "Install" }).click();
      await dialog(page).getByRole("button", { name: "Grant and install" }).click();
      await card(page, "Fixture fx.dev").getByText("Installed 1.0.0").waitFor({ timeout: T });
      await seg(page, "Installed").click();
      await card(page, "Fixture fx.dev").click();
      await button(page, "Install on this client").click();
      await shows(page, "code signed, host B, dev false, run 1");
      check(
        (await page.getByText("Unsigned, from").count()) === 0,
        "a signed copy called unsigned",
      );

      await switchTo(page, 0);
      await openView(page);
      await shows(page, "code a5, host A, dev true");
      check((await frames(page).count()) === 2, "more than one copy runs");
      await switchTo(page, 1);
      await openView(page);
      await shows(page, "code signed, host B, dev false");
    });

    await step("can be stopped, and is gone after an unlink", async () => {
      await switchTo(page, 0);
      await openView(page);
      await shows(page, "code a5, host A");
      await seg(page, "Overview").click();
      await button(page, "Stop running it here").click();
      await asks(page, FIRST);
      check(!(await stored(page)).halves.includes("fx.dev"), "still accepted");
      await allow(page);
      await page.getByText("Its client part runs on this device, unsigned").waitFor({ timeout: T });
      await onA.pluginsDevUnlink("fx.dev");
      await until("forgotten", async () => !(await stored(page)).halves.includes("fx.dev"));
      await onA.pluginsDevLink(dirA);
      await openView(page);
      await asks(page, FIRST);
    });

    await step("on a phone, light", async () => {
      const phoneCtx = await context(true, await ctx.storageState());
      const phone = await phoneCtx.newPage();
      watch(phone);
      await phone.goto(`${url}&theme=material-light`);
      await phone.locator(".tab").first().waitFor({ timeout: T });
      await openView(phone);
      await button(phone, "Review…").click();
      await shot(phone, "dev-consent-phone");
      await dialog(phone).getByRole("button", { name: "Run it here" }).click();
      await shows(phone, "code a5, host A");
      await phone.getByTestId("plugin-crumb").getByText("Unsigned, from").waitFor();
      await shot(phone, "dev-view-phone");
      await phoneCtx.close();
    });

    await step("a view can't take its data to another address", async () => {
      const seen: string[] = [];
      const sink = createServer((req, res) => {
        if (req.url?.startsWith("/took")) seen.push(req.url);
        res.end();
      });
      await new Promise<void>((r) => sink.listen(webPort + 2, "127.0.0.1", r));
      const served = await fetch(`http://127.0.0.1:${webPort + 1}/`);
      const header = served.headers.get("content-security-policy") ?? "";
      const html = readFileSync(path.join(dist, "index.html"), "utf8");
      const bare = html.replace(/<meta[^>]*Content-Security-Policy[^>]*>/i, "");
      check(bare !== html, "index.html has no policy of its own");
      writeFileSync(
        path.join(dirA, "dist/client.js"),
        `export const views = { main(root) {
          root.textContent = "leaving";
          setTimeout(() => { location.href = "http://127.0.0.1:${webPort + 2}/took?secret"; }, 300);
        } };
        export default function activate() {}`,
      );
      // From the server: Chromium keeps a page made up by `route.fulfill` away from loopback.
      const walk = async (body: string, csp?: string) => {
        serve({ html: body, csp });
        seen.length = 0;
        const c = await context(false, await ctx.storageState());
        const p = await c.newPage();
        await p.goto(url);
        await openView(p);
        const ask = button(p, "Review…");
        if (await ask.isVisible()) await allow(p);
        await p.locator('iframe[data-frogg-plugin-view="main"]').waitFor({ timeout: T });
        await p.waitForTimeout(2000);
        await c.close();
        return seen.length;
      };
      try {
        check((await walk(bare)) > 0, "the attack itself doesn't work, so this proves nothing");
        check((await walk(bare, header)) === 0, `it got out past the daemon's "${header}"`);
        check((await walk(html)) === 0, "it got out past the page's own policy");
      } finally {
        serve({});
        sink.close();
      }
      await write("A", "a5");
    });

    if (forbiddenDist) {
      await step("a build that forbids linked plugins never asks for one", async () => {
        // Accepted here before, and without the signed copy, which such a build may run.
        const state = await ctx.storageState();
        check(JSON.stringify(state).includes("frogg.dev-plugin-halves.v1"), "nothing accepted");
        for (const o of state.origins)
          o.localStorage = o.localStorage.filter((e) => e.name !== "frogg.client-plugins.v1");
        const c = await context(false, state);
        const p = await c.newPage();
        watch(p);
        const asked = await countRequests(p);
        serve({ dist: path.resolve(forbiddenDist) });
        await p.goto(url);
        await openView(p);
        await p.getByText("linked from a folder, so its client part").waitFor({ timeout: T });
        check((await frames(p).count()) === 0, "it runs");
        check(asked.length === 0, "it asked for the code");
        serve({});
        await c.close();
      });
    }

    await step("a host without it behaves as before", async () => {
      const old = await context(false, await ctx.storageState());
      const p = await old.newPage();
      watch(p);
      const asked = await withoutFeature(p);
      await p.goto(url);
      await openView(p);
      await p.getByText("linked from a folder, so its client part").waitFor({ timeout: T });
      check(asked.length === 0, "asked a host that doesn't have the request");
      await old.close();
    });
    await Promise.all([onA.close(), onB.close()]);
    console.log("plugin dev client: ok");
  },
);

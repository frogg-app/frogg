// An open chat follows the conversation, and says when it can't: shrinking content and taps don't
// stop it, scrolling up does, and a cut connection or a failed load shows and heals. A real daemon
// with the mock provider, see plugins-rig.mts; the page's sockets run through this script.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/chat-follow.mts [phone]
//
// Env: PAGES_DAEMON_PORT (6875), PAGES_WEB_PORT (6877), PAGES_DIST, PAGES_SHOTS.
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import type { Page, WebSocketRoute } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T, until, type Host } from "./plugins-rig.mjs";

const phone = process.argv.includes("phone");
const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });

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

/** The page's link to the daemon: `down` refuses it, `failTail` answers that many tail fetches with
 * an error, `holdTail` makes them wait this long (ms), as a busy host does. */
const net = { down: false, failTail: 0, holdTail: 0, live: new Set<WebSocketRoute>() };
async function route(page: Page, port: number) {
  await page.routeWebSocket(new RegExp(`:${port}/`), (ws) => {
    if (net.down) return void ws.close();
    net.live.add(ws);
    const server = ws.connectToServer();
    ws.onMessage((m) => {
      if (typeof m === "string" && net.failTail > 0 && m.includes("fetch_agent_timeline_request")) {
        net.failTail--;
        m = m.replace(/"agentId":"[^"]+"/, '"agentId":"gone"');
      }
      const out = m;
      const hold = typeof m === "string" && m.includes("fetch_agent_timeline_request");
      if (hold && net.holdTail) setTimeout(() => server.send(out), net.holdTail);
      else server.send(m);
    });
  });
}
async function cut() {
  net.down = true;
  for (const ws of net.live) await ws.close();
  net.live.clear();
}

const gap = (page: Page) =>
  page
    .locator(".chat-main .chat-scroll")
    .evaluate((e) => Math.round(e.scrollHeight - e.scrollTop - e.clientHeight));
const strip = (page: Page) => page.locator(".sync-strip");
const latest = (page: Page) => page.locator(".tl-latest");
const shot = async (page: Page, name: string) => {
  if (shots)
    await page.screenshot({ path: path.join(shots, `${phone ? "phone-" : ""}${name}.png`) });
};
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(what);
  console.log(`· ${what}`);
};

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6875),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6877),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const c = await connect(host);
    const cwd = path.join(scratch, "work", "talk");
    mkdirSync(cwd, { recursive: true });
    await c.addProject(cwd);
    const say = (n: number, tag: string) =>
      `emit timeline items: ${JSON.stringify(
        Array.from({ length: n }, (_, i) => ({
          item: {
            type: "assistant_message",
            text: `\n\n${tag} ${i}\n\n${"Some words to fill the line. ".repeat(12)}\n\n`,
          },
        })),
      )}`;
    const agent = await c.createAgent({
      provider: "mock",
      cwd,
      title: "Talk",
      initialPrompt: say(15, "first"),
    });
    const more = async (n: number, tag: string) => {
      await c.sendAgentMessage(agent.id, say(n, tag));
    };
    // The first run is walked on a desktop; a phone takes over what it saved.
    const first = await context();
    const setup = await first.newPage();
    await pairFirst(setup, url, host);
    const state = await first.storageState();
    await first.close();
    const page = await (await context(phone, state)).newPage();
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await route(page, host.port);
    await page.goto(url);
    const tab = page.locator(".tab").filter({ hasText: "Sessions" });
    if (phone) await tab.click();
    else await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    await page.locator(".srow2").filter({ hasText: "Talk" }).first().click();
    const sees = (t: string) =>
      page.locator(".chat-body").getByText(t, { exact: true }).last().waitFor({ timeout: T });
    const atEnd = (what: string) => until(what, async () => (await gap(page)) <= 1);

    await sees("first 14");
    await atEnd("opens at the end");
    check((await latest(page).count()) === 0, "opens at the end");

    // Content shrinks (the browser moves the view up) and grows past the pin distance at once.
    for (let i = 0; i < 5; i++) {
      await page.locator(".chat-main .chat-body").evaluate((body) => {
        const el = body.parentElement!;
        const rows = [...body.children] as HTMLElement[];
        const last = rows.slice(-6);
        for (const r of last) r.style.display = "none";
        void el.scrollTop; // lays out, so the view is moved up now
        for (const r of last) r.style.display = "";
        const pad = document.createElement("div");
        pad.style.cssText = "height:300px;flex:none";
        body.append(pad);
        setTimeout(() => pad.remove(), 120);
      });
      await page.waitForTimeout(200);
    }
    await atEnd("shrinking content");
    await page.locator(".chat-main .chat-scroll").click({ position: { x: 20, y: 200 } });
    await more(4, "second");
    await sees("second 3");
    await atEnd("follows after shrinking and a click");
    check((await latest(page).count()) === 0, "still follows after shrinking content and a click");

    // Scrolling up stops it, the button brings it back.
    await page.locator(".chat-main .chat-scroll").hover();
    await page.mouse.wheel(0, -900);
    await latest(page).waitFor({ timeout: T });
    const top = () => page.locator(".chat-main .chat-scroll").evaluate((e) => e.scrollTop);
    await page.waitForTimeout(400);
    const held = await top();
    await more(3, "third");
    await page.locator(".tl-latest.fresh").waitFor({ timeout: T });
    check(
      Math.abs((await top()) - held) <= 2,
      "scrolled up, the view holds still and says there is more",
    );
    await shot(page, "new-messages");
    await latest(page).click();
    await atEnd("jump to latest");
    await latest(page).waitFor({ state: "detached" });

    // Cut off: it says so, and on return it catches up and stays at the end.
    await cut();
    await strip(page).filter({ hasText: "Reconnecting to" }).waitFor({ timeout: T });
    await shot(page, "reconnecting");
    await more(8, "missed");
    net.failTail = 2;
    net.down = false;
    await strip(page).getByRole("button", { name: "Retry" }).click();
    await strip(page).filter({ hasText: "did not load" }).waitFor({ timeout: T });
    await shot(page, "failed");
    check(true, "says it is cut off, then that loading failed");
    await sees("missed 7");
    await strip(page).filter({ hasText: "up to date" }).waitFor({ timeout: T });
    await atEnd("caught up at the end");
    await shot(page, "up-to-date");
    await strip(page).waitFor({ state: "detached", timeout: T });
    check(true, "tries again by itself, catches up at the end, and the strip goes");
    await more(2, "live");
    await sees("live 1");
    await atEnd("live again");

    // Away while it writes, then it thinks: coming back shows it all without waiting for output.
    const row = (t: string) => page.locator(".srow2").filter({ hasText: t }).first();
    const other = await c.createAgent({
      provider: "mock",
      cwd,
      title: "Other",
      initialPrompt: "hi",
    });
    for (const [hold, tag] of [
      [0, "away"],
      [3000, "slow"],
    ] as const) {
      if (phone) await page.getByRole("button", { name: "Back" }).click();
      await row("Other").click();
      await page.locator(".chat-title").filter({ hasText: "Other" }).waitFor({ timeout: T });
      await more(8, tag);
      await until("written", async () => (await c.fetchAgent(agent.id))?.agent.status === "idle");
      await c.sendAgentMessage(agent.id, "wait for interrupt");
      net.holdTail = hold;
      if (phone) await page.getByRole("button", { name: "Back" }).click();
      await row("Talk").click();
      if (hold) {
        await strip(page).filter({ hasText: "Loading the latest" }).waitFor({ timeout: 2000 });
        await shot(page, "loading");
      }
      const from = Date.now();
      await sees(`${tag} 7`);
      await page.locator(".tl-thinking").waitFor({ timeout: 2000 });
      await atEnd(`${tag}: at the end`);
      check(
        Date.now() - from < hold + 2000,
        `${tag}: all there in ${Date.now() - from} ms while it thinks`,
      );
      await shot(page, `thinking-${tag}`);
      net.holdTail = 0;
      await c.cancelAgent(agent.id);
    }
    check(other.id, "switching back works");

    check(errors.length === 0, `no page errors ${errors.join("\n")}`);
    await c.close();
  },
);

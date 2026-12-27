// The floating CI card on a phone: it rests at the top centre under the status line, opens
// downward, and dragging it moves only the card, not the chat behind it. The daemon's own CI watch
// answer is filled in on its way to the page. See plugins-rig.mts.
//
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/ci-pill.mts
//
// Env: PAGES_DAEMON_PORT (6885), PAGES_WEB_PORT (6887), PAGES_DIST, PAGES_SHOTS.
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T } from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(what);
  console.log(`· ${what}`);
};
const job = (id: string, status: string) => ({ id, name: `job ${id}`, status, steps: [] });
const RUNS = [
  {
    id: "r1",
    provider: "github",
    pipeline: "Frogg Next",
    status: "in_progress",
    headSha: "51c8e807c6",
    startedAt: new Date(Date.now() - 600_000).toISOString(),
    jobs: [job("a", "success"), job("b", "in_progress"), job("c", "queued")],
  },
];

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6885),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6887),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const c = new DaemonClient({
      url: `ws://127.0.0.1:${host.port}/ws`,
      clientId: "e2e-ci-pill",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (u, o) => new WebSocket(u, o?.protocols, { headers: o?.headers }) as never,
    });
    await c.connect();
    const cwd = path.join(scratch, "work", "talk");
    mkdirSync(cwd, { recursive: true });
    await c.addProject(cwd);
    await c.createAgent({ provider: "mock", cwd, title: "Talk", initialPrompt: "hi" });

    const first = await context();
    const setup = await first.newPage();
    await pairFirst(setup, url, host);
    const state = await first.storageState();
    await first.close();
    const ctx = await context(true, state);
    await ctx.routeWebSocket(/\/ws/, (ws) => {
      const server = ws.connectToServer();
      server.onMessage((m) => {
        const watch = typeof m === "string" && m.includes("checkout.ci.watch_runs.response");
        ws.send(watch ? m.replace(/"runs":\[\]/, `"runs":${JSON.stringify(RUNS)}`) : m);
      });
    });
    const page = await ctx.newPage();
    await page.goto(url);
    await page.locator(".tab").filter({ hasText: "Sessions" }).click();
    await page.locator(".srow2").filter({ hasText: "Talk" }).first().click();
    const card = page.locator(".ci-card");
    await card.waitFor({ timeout: T });
    await page.waitForTimeout(600);
    const box = async (sel: string) => {
      const b = await page.locator(sel).first().boundingBox();
      if (!b) throw new Error(`no ${sel}`);
      return b;
    };
    const shot = async (name: string) => {
      if (shots) await page.screenshot({ path: path.join(shots, `ci-pill-${name}.png`) });
    };
    const rest = await box(".ci-card");
    const wrap = await box(".chat-scroll-wrap");
    check(Math.abs(rest.x + rest.width / 2 - 195) < 1, "it rests in the centre");
    check(Math.abs(rest.y - wrap.y - 8) < 1, "just under the status line");
    await shot("rest");
    await card.getByRole("button", { name: "Details" }).click();
    await page.waitForTimeout(400);
    const open = await box(".ci-card");
    check(Math.abs(open.y - rest.y) < 1 && open.height > rest.height + 40, "it opens downward");
    await shot("open");
    await card.getByRole("button", { name: "Hide", exact: true }).click();

    const cdp = await ctx.newCDPSession(page);
    /** Drags a finger right from a point; gives how far the chat went while it was down. */
    const drag = async (x: number, y: number, dx: number) => {
      const touch = (type: string, at?: number) =>
        cdp.send("Input.dispatchTouchEvent", {
          type: type as "touchStart",
          touchPoints: at === undefined ? [] : [{ x: at, y }],
        });
      await touch("touchStart", x);
      for (let i = 1; i <= 10; i++) {
        await touch("touchMove", x + (dx * i) / 10);
        await page.waitForTimeout(30);
      }
      const moved = (await box(".swipe-slide")).x;
      await shot(`drag-${x}`);
      await touch("touchEnd");
      await page.waitForTimeout(500);
      return moved;
    };
    const y = rest.y + rest.height / 2;
    check((await drag(rest.x + 10, y, 70)) === 0, "dragging it leaves the chat where it is");
    const after = await box(".ci-card");
    check(Math.abs(after.x - rest.x - 70) < 2, "and moves the card");
    check((await drag(195, 500, 70)) > 40, "a swipe on the chat still goes back");
    await c.close();
  },
);

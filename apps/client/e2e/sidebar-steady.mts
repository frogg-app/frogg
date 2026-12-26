// The session list holds still while an agent and its subagents work: no row is made again or
// moved, and only the times and counts change. A real daemon with the mock provider, see
// plugins-rig.mts. Also restarts that daemon in place and expects the page back on its own.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/sidebar-steady.mts
//
// Env: PAGES_DAEMON_PORT (6885), PAGES_WEB_PORT (6886), PAGES_DIST, WATCH_MS (12000).
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T, until, type Host } from "./plugins-rig.mjs";

const WATCH_MS = Number(process.env.WATCH_MS ?? 12_000);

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

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6885),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6886),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const c = await connect(host);
    const cwd = path.join(scratch, "work", "talk");
    mkdirSync(cwd, { recursive: true });
    await c.addProject(cwd);
    const start = (title: string, model: string, parent?: string) =>
      c.createAgent({
        provider: "mock",
        model,
        cwd,
        title,
        initialPrompt: "Go",
        ...(parent ? { labels: { "frogg.parent-agent-id": parent } } : {}),
      });
    await start("Quiet one", "ten-second-stream");
    const lead = await start("Lead", "one-minute-stream");
    await start("Second lead", "one-minute-stream");
    for (const n of [1, 2]) await start(`Helper ${n}`, "one-minute-stream", lead.id);
    const busy = await start("Helper 3", "ten-second-stream", lead.id);

    const page = await (await context()).newPage();
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await pairFirst(page, url, host);
    await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    await page.locator(".srow2").filter({ hasText: "Lead" }).first().waitFor({ timeout: T });
    // Past the ten-second one's end, which may move its row.
    await page.waitForTimeout(12_000);

    // Updates that change nothing you can see, and a helper that keeps finishing and starting.
    const stop = new AbortController();
    let sent = 0;
    const churn = (async () => {
      while (!stop.signal.aborted) {
        await c.updateAgent(lead.id, { labels: { tick: String(sent++) } });
        if (sent % 10 === 0) await c.sendAgentMessage(busy.id, "hi");
        await new Promise((r) => setTimeout(r, 100));
      }
    })();
    // The helper is back in the list by now; a finished one is not listed.
    await page.waitForTimeout(3_000);
    const seen = await page.evaluate(async (ms) => {
      const list = document.querySelector(".slist")!;
      // No named functions in here: tsx wraps them in a helper the page does not have.
      const before = [...list.querySelectorAll(".srow2")];
      const tops = before.map((r) => Math.round(r.getBoundingClientRect().top));
      const kinds: Record<string, number> = {};
      let moved = 0;
      const watch = new MutationObserver((all) => {
        for (const m of all) {
          const el = m.target instanceof Element ? m.target : m.target.parentElement;
          const what = m.type === "attributes" ? `@${m.attributeName}` : m.type;
          const key = `${what} ${el?.tagName.toLowerCase()}.${el?.getAttribute("class") ?? ""}`;
          kinds[key] = (kinds[key] ?? 0) + 1;
        }
      });
      watch.observe(list, {
        subtree: true,
        childList: true,
        characterData: true,
        attributes: true,
      });
      const end = performance.now() + ms;
      while (performance.now() < end) {
        await new Promise(requestAnimationFrame);
        const now = [...list.querySelectorAll(".srow2")].map((r) =>
          Math.round(r.getBoundingClientRect().top),
        );
        if (now.join() !== tops.join()) moved++;
      }
      watch.disconnect();
      const after = [...list.querySelectorAll(".srow2")];
      return {
        rows: before.length,
        same: after.length === before.length && after.every((r, i) => r === before[i]),
        moved,
        kinds,
      };
    }, WATCH_MS);
    stop.abort();
    await churn;
    console.log(`${sent} updates sent`);
    console.log(JSON.stringify(seen, null, 2));
    if ((await c.fetchAgent(lead.id))?.agent.status !== "running") throw new Error("not working");
    if (!seen.same) throw new Error("rows were made again");
    const icon = Object.keys(seen.kinds).filter((k) => k.endsWith("glyph-working"));
    if (icon.some((k) => seen.kinds[k] > sent / 2)) throw new Error("status icons are redrawn");
    if (seen.moved) throw new Error(`rows moved in ${seen.moved} frames`);
    // The list was listening all along.
    await c.updateAgent(lead.id, { name: "Renamed" });
    await page.locator(".srow2").filter({ hasText: "Renamed" }).first().waitFor({ timeout: T });
    console.log("· the list holds still while subagents work");

    const health = async () => (await fetch(`http://127.0.0.1:${host.port}/api/health`)).ok;
    await c.restartServer("e2e");
    await until("goes away", async () => !(await health().catch(() => false)));
    await until("comes back", health);
    await c.close();
    const again = await connect(host);
    await again.createAgent({
      provider: "mock",
      model: "ten-second-stream",
      cwd,
      title: "Afterwards",
      initialPrompt: "Go",
    });
    await page
      .locator(".srow2")
      .filter({ hasText: "Afterwards" })
      .first()
      .waitFor({ timeout: 30_000 });
    console.log("· restarts in place, and the page comes back by itself");
    await again.close();
    if (errors.length) throw new Error(errors.join("\n"));
  },
);

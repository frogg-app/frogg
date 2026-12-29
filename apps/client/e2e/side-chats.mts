// Side chats in a browser: `/btw` while the session works opens a floating window on a fork of it,
// which can be dragged, resized and piled up, survives a reload, is in no list, and leaves nothing
// on the host once closed. Runs the Rust daemon of this checkout on a scratch FROGG_HOME.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   SIDE_SHOTS=/tmp/side-chats node --import tsx apps/client/e2e/side-chats.mts
//
// With SIDE_CLAUDE_DIR (a signed-in Claude config folder) it forks a real Claude turn instead of
// the mock's. SIDE_DAEMON_PORT (6881), SIDE_WEB_PORT (6883) and SIDE_DIST as needed.
import { mkdirSync, readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import type { Locator, Page } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T, until } from "./plugins-rig.mjs";

const shots = process.env.SIDE_SHOTS ? path.resolve(process.env.SIDE_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const claude = process.env.SIDE_CLAUDE_DIR;
const REPLY = claude ? 90_000 : T;
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};
/** Every file under `dir` whose name has `part`. */
const files = (dir: string, part: string) =>
  readdirSync(dir, { recursive: true, encoding: "utf8" }).filter((f) => f.includes(part));

/** The second window opens in front; a click brings the first one there. */
async function piles(first: Locator, z: () => Promise<number[]>) {
  let [a, b] = await z();
  if (b <= a) throw new Error("the new window is not in front");
  await first.locator(".side-chat-head").click({ position: { x: 40, y: 10 } });
  [a, b] = await z();
  if (a <= b) throw new Error("a click does not bring a window to the front");
}

async function onAPhone(phone: Page, url: string) {
  await phone.goto(url);
  await phone.locator(".srow2").filter({ hasText: "Build the shop" }).first().click();
  const box2 = phone.locator(".chat > .chat-main .composer textarea.composer-input").first();
  await box2.fill("/btw");
  await phone.locator(".slash-opt").filter({ hasText: "/btw" }).waitFor({ timeout: T });
  await box2.fill("/btw ");
  await phone.locator(".chat .send:not(.stop)").first().click();
  await phone.locator(".side-chat.phone .composer").waitFor({ timeout: T });
  await shot(phone, "4-phone");
  await phone.getByLabel("Close and delete this side chat").click();
  await phone.locator(".side-chat").waitFor({ state: "detached", timeout: T });
}

await run(
  {
    daemonPort: Number(process.env.SIDE_DAEMON_PORT ?? 6881),
    webPort: Number(process.env.SIDE_WEB_PORT ?? 6883),
    dist: process.env.SIDE_DIST,
    hostEnv: {
      FROGG_NODE_ENV: "development",
      CLAUDE_CONFIG_DIR: claude && path.resolve(claude),
    },
  },
  async ({ url, host, scratch, context }) => {
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${host.port}/ws`,
      clientId: "e2e-side",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (to, options) =>
        new WebSocket(to, options?.protocols, { headers: options?.headers }) as never,
    });
    await client.connect();
    const cwd = path.join(scratch, "work", "side-shop");
    mkdirSync(cwd, { recursive: true });
    await client.addProject(cwd);
    const page = await (await context()).newPage();
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    await pairFirst(page, url, host);
    const main = await client.createAgent({
      ...(claude
        ? { provider: "claude", model: "haiku", modeId: "bypassPermissions" }
        : { provider: "mock" }),
      cwd,
      title: "Build the shop",
      initialPrompt: claude
        ? "The code word is PELICAN. Run `sleep 45` with the Bash tool in the foreground, then say done."
        : "say hello world",
    });
    await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    await page.locator(".srow2").filter({ hasText: "Build the shop" }).first().click();
    const composer = page.locator(".main .composer textarea.composer-input");
    await composer.waitFor({ timeout: T });
    const status = async () => (await client.fetchAgent(main.id))?.agent.status;
    // The mock gets the chat as text, and would do again what the session was asked: only a real
    // provider can be asked while the session works.
    if (claude) await page.getByText("sleep 45").first().waitFor({ timeout: REPLY });

    await composer.fill("/btw");
    await page.locator(".slash-opt").filter({ hasText: "/btw" }).waitFor({ timeout: T });
    await shot(page, "1-command");
    await composer.fill(
      claude ? "/btw What is the code word? One word." : "/btw say hello world again",
    );
    await composer.press("Enter");
    const windows = page.locator(".side-chat");
    const first = windows.nth(0);
    const reply = claude ? /PELICAN/i : /hello world/i;
    await first.locator(".composer").waitFor({ timeout: T });
    const answer = first.locator(".chat-body").getByText(reply).last();
    if (claude) await answer.waitFor({ timeout: REPLY });
    else {
      await until("a reply", async () => {
        const text = await first.locator(".chat-body").innerText();
        return (text.match(/hello world/gi) ?? []).length > 1;
      });
    }
    if (claude && (await status()) !== "running")
      throw new Error("the session's own turn was disturbed");
    const text = await first.innerText();
    if (
      text.includes("<side-chat>") ||
      text.includes("chat-history-summary") ||
      text.includes("sleep 45")
    )
      throw new Error(`the window shows more than its own chat: ${text}`);
    console.log("· /btw answers in a window beside the session");
    await shot(page, "2-answer");

    const mainText = await page.locator(".main .chat-body").innerText();
    if (/again|One word/.test(mainText)) throw new Error("the question reached the session");
    const listed = (await client.fetchAgents()).entries.map((e) => e.agent.title);
    if (listed.length !== 1) throw new Error(`listed: ${JSON.stringify(listed)}`);
    if ((await page.locator(".srow2").count()) !== 1) throw new Error("the list shows a side chat");
    console.log("· it is in no list");

    const box = async () => (await first.boundingBox())!;
    const drag = async (from: { x: number; y: number }, dx: number, dy: number) => {
      await page.mouse.move(from.x, from.y);
      await page.mouse.down();
      await page.mouse.move(from.x + dx, from.y + dy, { steps: 5 });
      await page.mouse.up();
    };
    const near = (a: number, b: number) => Math.abs(a - b) < 2;
    const was = await box();
    await drag({ x: was.x + 60, y: was.y + 18 }, -300, 60);
    const moved = await box();
    if (!near(moved.x, was.x - 300) || !near(moved.y, was.y + 60)) throw new Error("not dragged");
    await drag({ x: moved.x, y: moved.y + 200 }, -80, 0);
    const wide = await box();
    if (!near(wide.width, was.width + 80) || !near(wide.x, moved.x - 80))
      throw new Error("not resized");
    console.log("· dragged and resized");

    await page.locator('.main [aria-label="Session actions"]').click();
    await page.getByText("Side chat", { exact: true }).last().click();
    await windows.nth(1).locator(".composer").waitFor({ timeout: T });
    const z = () => windows.evaluateAll((l) => l.map((w) => Number(getComputedStyle(w).zIndex)));
    await piles(first, z);
    await shot(page, "3-two");

    await page.reload();
    await windows.nth(1).locator(".composer").waitFor({ timeout: T });
    const back = await box();
    if (!near(back.x, wide.x) || !near(back.width, wide.width)) throw new Error("place forgotten");
    await first.locator(".chat-body").getByText(reply).first().waitFor({ timeout: T });
    console.log("· both are back after a reload");

    const ids = await page.evaluate(() =>
      (JSON.parse(localStorage.getItem("frogg.next.side-chats")!) as { agent: string }[]).map(
        (w) => w.agent,
      ),
    );
    const handles = await Promise.all(
      ids.map(async (id) => (await client.fetchAgent(id))?.agent.persistence?.sessionId ?? "none"),
    );
    if (!ids.every((id) => files(host.home, id).length > 0)) throw new Error("nothing on disk?");
    const transcripts = claude ? path.join(path.resolve(claude), "projects") : null;
    if (transcripts && !handles.every((h) => files(transcripts, h).length === 1))
      throw new Error("no forked transcript");
    for (let left = 2; left > 0; left--) {
      await windows.first().getByLabel("Close and delete this side chat").click();
      await until("the window closes", async () => (await windows.count()) === left - 1);
    }
    await until("nothing is left on disk", async () => {
      const left = ids.flatMap((id) => files(host.home, id));
      const copies = transcripts ? handles.flatMap((h) => files(transcripts, h)) : [];
      return left.length + copies.length === 0;
    });
    if (!(await client.fetchAgent(main.id))) throw new Error("the session is gone too");
    console.log("· closed, and nothing is left on the host");

    await onAPhone(await (await context(true, await page.context().storageState())).newPage(), url);
    if (errors.length) throw new Error(errors.join("\n"));
    await client.close();
  },
);

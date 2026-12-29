// Approvals in plain words, tool calls that always open to something, the image viewer's dismiss
// and copy, and the branch clean-up dialog. A real daemon with the mock provider, see
// plugins-rig.mts; the mock always asks to run `echo mock`, so the walk swaps in other commands as
// they reach the page.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/approvals.mts [phone]
//
// Env: PAGES_DAEMON_PORT (6885), PAGES_WEB_PORT (6887), PAGES_DIST, PAGES_SHOTS.
import { mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import type { Page } from "playwright";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T, until } from "./plugins-rig.mjs";

const phone = process.argv.includes("phone");
const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(shots, `${phone ? "phone" : "desktop"}-${name}.png`) });
};
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(what);
  console.log(`· ${what}`);
};

const LOOK = `F=/home/dev/.claude/projects/-home-dev-app/7dfd14f2-3b7c/tool-results/br8hnlf9f.txt
grep "said" $F | grep -E "\\.said|'said'" | cut -c1-600 | head -30; echo ==; sed -n '186,189p' site/hub/style.css; tail -60 $F | cut -c1-400; grep -n "conversation(" site/hub/chat.js; ls plugin/test node_modules | head -40`;
const SCRIPT = `cd ~/.cache/shots; cat > sheets.mjs <<'E'
import { chromium } from "playwright-core";
const page = await (await chromium.launch()).newPage();
await page.setContent(fs.readFileSync("a.html", "utf8"));
await page.screenshot({ path: "/tmp/a.jpg" });
E
node sheets.mjs; ls /tmp/*.jpg; git status`;
const DELETE = "cd /home/user && rm -rf project3 && git push origin main";

/** Swaps the mock's command, and says why the request was made, wherever a request is in `v`. */
function swap(v: unknown, command: string, metadata: object | null): void {
  if (!v || typeof v !== "object") return;
  const o = v as Record<string, unknown>;
  const input = o.input as Record<string, unknown> | undefined;
  if (input?.command === "echo mock") {
    input.command = command;
    if (metadata && o.kind === "tool") o.metadata = metadata;
  }
  for (const x of Object.values(o)) swap(x, command, metadata);
}

/** Text with no output, by the kind of call. */
const CALLS: [string, string, Record<string, unknown>, string][] = [
  [
    "running",
    "running",
    { type: "shell", command: "set -e\ngit add -A; git commit -qm 'All of it'" },
    "Still running",
  ],
  ["silent", "completed", { type: "shell", command: "mkdir -p out" }, "no output"],
  [
    "read",
    "completed",
    { type: "read", filePath: "/srv/app/src/main.rs", offset: 10, limit: 20 },
    "lines 10–29",
  ],
  ["search", "completed", { type: "search", query: "needle", toolName: "grep" }, "Nothing found"],
  [
    "agent",
    "completed",
    { type: "sub_agent", description: "Look into it", log: "" },
    "Look into it",
  ],
  ["fetch", "running", { type: "fetch", url: "https://example.com/a" }, "https://example.com/a"],
  ["odd", "completed", { type: "unknown", input: null, output: null }, "nothing to show"],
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
      clientId: "e2e-approvals",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (u, o) => new WebSocket(u, o?.protocols, { headers: o?.headers }) as never,
    });
    await c.connect();
    const cwd = path.join(scratch, "work", "talk");
    mkdirSync(cwd, { recursive: true });
    await c.addProject(cwd);
    const make = (title: string, initialPrompt: string) =>
      c.createAgent({ provider: "mock", cwd, title, initialPrompt });
    await make("Looks around", "request permission");
    await make("Deletes", "request permission");
    const talk = await make("Talk", "hi");
    const first = await context();
    const setup = await first.newPage();
    await pairFirst(setup, url, host);
    const state = await first.storageState();
    await first.close();
    const ctx = await context(phone, state);
    await ctx.grantPermissions(["clipboard-read", "clipboard-write"]);
    let command = LOOK;
    let metadata: object | null = null;
    await ctx.routeWebSocket(/\/ws/, (ws) => {
      const server = ws.connectToServer();
      server.onMessage((m) => {
        if (typeof m !== "string") return ws.send(m);
        if (!m.includes('"echo mock"')) return ws.send(m);
        const frame = JSON.parse(m);
        swap(frame, command, metadata);
        ws.send(JSON.stringify(frame));
      });
    });
    const page = await ctx.newPage();
    const errors: string[] = [];
    page.on("pageerror", (e) => errors.push(e.message));
    page.on("console", (m) => m.text().includes("panicked") && errors.push(m.text().slice(0, 600)));
    const open = async (title: string) => {
      await page.goto(url);
      if (phone) await page.locator(".tab").filter({ hasText: "Sessions" }).click();
      else await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
      const row = page.locator(".srow2").filter({ hasText: title }).first();
      await row.waitFor({ timeout: T });
      return row;
    };

    const card = page.locator(".chat-main .perm");
    const title = card.locator(".perm-title");
    let row = await open("Looks around");
    await shot(page, "list");
    await row.click();
    await title.waitFor({ timeout: T });
    check((await title.innerText()) === "Read and search files", "a long look-around has one line");
    check((await card.locator(".perm-steps li").count()) === 5, "and its parts");
    check((await card.locator(".perm-raw").count()) === 0, "the command is folded");
    await shot(page, "approval-reads");
    await card.getByRole("button", { name: "Show command" }).click();
    check((await card.locator(".perm-raw").innerText()).includes("cut -c1-600"), "and opens");
    await shot(page, "approval-open");

    check((await card.locator(".perm-why").count()) === 0, "no reason given, none made up");

    command = SCRIPT;
    metadata = { reasonType: "classifier", reason: "Runs a script it just wrote" };
    await (await open("Looks around")).click();
    await card.locator(".perm-why").waitFor({ timeout: T });
    check(
      (await card.locator(".perm-why").innerText()).includes("Runs a script it just wrote"),
      "the card says why it asks",
    );
    check(
      (await card.locator(".perm-script").innerText()).includes(
        "opens a browser, takes screenshots and reads files",
      ),
      "and what the script does",
    );
    await shot(page, "approval-script");

    metadata = null;
    command = DELETE;
    row = await open("Deletes");
    await row.click();
    await title.waitFor({ timeout: T });
    check(
      (await title.innerText()) === "Delete /home/user/project3",
      "a delete is named by what goes",
    );
    await shot(page, "approval-delete");
    await (
      phone
        ? page.locator(".chat-main, body").getByLabel("Back").first()
        : page.locator('[aria-label="Inbox"]').filter({ visible: true }).first()
    ).click();
    if (phone) await page.locator(".tab").filter({ hasText: "Inbox" }).click();
    await page.getByText("Mock asks: Delete /home/user/project3").first().waitFor({ timeout: T });
    check(true, "the inbox says it too");
    await (await open("Deletes")).click();
    await card.getByRole("button", { name: "Approve" }).click();
    await card.waitFor({ state: "detached", timeout: T });
    check(true, "approving still works");

    await c.sendAgentMessage(
      talk.id,
      `emit timeline items: ${JSON.stringify([
        ...CALLS.map(([id, status, detail]) => ({
          item: { type: "tool_call", callId: id, name: id, status, detail, error: null },
        })),
        { count: 12, item: { type: "wait", ms: 5000 } },
      ])}`,
    );
    await (await open("Talk")).click();
    const calls = page.locator(".chat-main .tool");
    await until("the calls", async () => (await calls.count()) >= CALLS.length);
    for (const [i, [id, , , want]] of CALLS.entries()) {
      const call = calls.nth(i);
      await call.locator(".tool-row").click();
      const body = call.locator(".tool-body");
      await body.waitFor();
      await page.waitForTimeout(300);
      const text = await body.innerText();
      const box = await body.boundingBox();
      check(text.includes(want) && (box?.height ?? 0) > 30, `opening "${id}" shows: ${want}`);
      if (id === "silent") await shot(page, "calls");
    }

    await c.cancelAgent(talk.id);
    // A picture far taller than the window, so its box has gaps at the sides.
    await c.sendAgentMessage(talk.id, "hello there", {
      images: [
        {
          mimeType: "image/png",
          data: await page.evaluate(() => {
            const k = document.createElement("canvas");
            k.width = 900;
            k.height = 2400;
            const x = k.getContext("2d");
            if (x) {
              x.fillStyle = "#3a6";
              x.fillRect(0, 0, 900, 2400);
            }
            return k.toDataURL("image/png").split(",")[1];
          }),
        },
      ],
    });
    const thumb = page.locator(".chat-main .tl-user-img-wrap img, .chat-main .tl-user-img").last();
    await thumb.waitFor({ timeout: T });
    const box = page.locator(".lightbox");
    const enlarge = async () => {
      await thumb.click();
      await box.waitFor();
      await page.waitForTimeout(400);
    };
    await enlarge();
    const mid = page.viewportSize() ?? { width: 0, height: 0 };
    await page.mouse.click(mid.width / 2, mid.height / 2);
    check((await box.count()) === 1, "a click on the picture keeps it open");
    await shot(page, "image");
    await page.mouse.click(phone ? 40 : 400, mid.height / 2);
    await box.waitFor({ state: "detached", timeout: 2000 });
    check(true, "a click in the gap beside it closes it");

    await enlarge();
    await page.mouse.click(mid.width / 2, mid.height / 2, { button: "right" });
    const item = page.getByText("Copy image", { exact: true });
    await item.waitFor();
    await shot(page, "image-menu");
    await page.keyboard.press("Escape");
    await item.waitFor({ state: "detached" });
    check((await box.count()) === 1, "Esc closes the menu, not the picture");
    await page.mouse.click(mid.width / 2, mid.height / 2, { button: "right" });
    await item.click();
    await page.getByText("Image copied").waitFor({ timeout: T });
    const copied = await page.evaluate(async () => {
      const [i] = await navigator.clipboard.read();
      const b = await createImageBitmap(await i.getType("image/png"));
      return `${b.width}x${b.height}`;
    });
    check(copied === "900x2400", "the picture is on the clipboard at full size");

    await page.goto(`${url}&mock=branches`);
    const del = page.getByRole("button", { name: "Delete selected" });
    if (
      !(await del.waitFor({ timeout: 8000 }).then(
        () => true,
        () => false,
      )) &&
      phone
    ) {
      await page.getByText("Branches", { exact: true }).first().click();
      await del.waitFor({ timeout: T });
    }
    await shot(page, "branches");
    await page.locator(".br-ghead").first().click();
    if (await del.isDisabled()) await page.locator(".br-ghead").first().click();
    await del.click();
    const yes = page.locator(".pn-confirm").getByRole("button", { name: /Delete|Continue/ });
    await yes.waitFor();
    await page.waitForTimeout(400);
    const at = await yes.boundingBox();
    check(at && at.y + at.height <= mid.height, "the confirm button is on screen at once");
    await shot(page, "branches-confirm");
    await yes.click();
    const both = page.getByRole("button", { name: "Delete, including remote" });
    await both.waitFor();
    await shot(page, "branches-remote");
    await both.click();
    await page.getByText(/^Deleted \d+/).waitFor({ timeout: T });
    check(true, "both questions answered, it deletes");
    check(errors.length === 0, `no page errors ${errors.join("\n")}`);
    await c.close();
  },
);

// "Install on this PC" in the Frogg Workers plugin's Add a computer panel, against a real daemon and
// a stand-in for the Windows shell: where it shows, what it sends (the pairing link, nothing else)
// and its states. The shell's own side is tested in src-tauri/src/worker_install.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   WORKER_SHOTS=/tmp/shots node --import tsx apps/client/e2e/worker-install.mts
import { mkdirSync } from "node:fs";
import path from "node:path";
import type { BrowserContext, Page } from "playwright";
import type { FixturePluginSpec } from "../../../packages/server/src/server/plugins/test-fixtures.js";
import { button, card, dialog, openPlugins, pairFirst, run, seg, T } from "./plugins-rig.mjs";

const shots = process.env.WORKER_SHOTS ? path.resolve(process.env.WORKER_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });

const LINK = `frogg-worker://10.0.0.2:6970/${"b".repeat(51)}a`;
const panel = (id: string): FixturePluginSpec => ({
  id,
  version: "1.0.0",
  scope: "daemon",
  capabilities: ["rpc", "ui.contribute"],
  contributes: { panels: [{ id: "add", title: "Add a computer", kind: "markdown" }] },
  code: `export default function activate(ctx) {
    ctx.rpc.handle("panel.add.render", () => ({ kind: "markdown", markdown: ${JSON.stringify(
      `1. Download it.\n\n2. Paste this pairing link:\n\n\`\`\`\n${LINK}\n\`\`\`\n\n3. Approve it.`,
    )} }));
  }`,
});

const WINDOWS =
  "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36 Edg/131.0";

/** The parts of the shell this walk needs; every other command answers null. */
function shell() {
  const w = window as unknown as Record<string, unknown>;
  const callbacks: ((m: unknown) => void)[] = [];
  const listeners: Record<string, number> = {};
  const idle = { status: "idle", percent: 0, version: "1.8.0-next.45" };
  w.workerCalls = [];
  w.workerState = (state: object) =>
    callbacks[listeners["frogg://worker-install"]]?.({ payload: { ...idle, ...state } });
  w.__TAURI_INTERNALS__ = {
    transformCallback: (f: (m: unknown) => void) => callbacks.push(f) - 1,
    invoke: async (cmd: string, args: Record<string, unknown>) => {
      if (cmd === "plugin:event|listen") listeners[String(args.event)] = Number(args.handler);
      if (cmd === "worker_install_state") return idle;
      if (cmd === "worker_install") (w.workerCalls as unknown[]).push(args);
      return null;
    },
  };
}

const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(what);
};
const shot = async (page: Page, name: string) => {
  if (!shots) return;
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
};
const open = async (page: Page, id: string) => {
  await openPlugins(page);
  await card(page, `Fixture ${id}`).click();
  const tab = seg(page, "Panels & commands");
  if (await tab.count()) await tab.click();
  await page
    .locator(".pl-panel")
    .getByText("Approve it.")
    .waitFor({ state: "attached", timeout: T }); // folded in the app
};
const install = (page: Page) => page.locator(".pl-worker").getByRole("button");

await run({ daemonPort: 6893, webPort: 6894 }, async ({ url, host, repo, browser, context }) => {
  await repo.publish([panel("frogg.workers"), panel("fx.other")]);
  const web = await context();
  const page = await web.newPage();
  await pairFirst(page, url, host);
  await openPlugins(page);
  await button(page, "Add source").click();
  await page.getByPlaceholder(/plugin repository URL/).fill(repo.url);
  await page.getByRole("button", { name: "Add source" }).last().click();
  await page.getByText("Fixture repo").first().waitFor({ timeout: T });
  await openPlugins(page);
  await seg(page, "Browse").click();
  for (const id of ["frogg.workers", "fx.other"]) {
    await card(page, `Fixture ${id}`).getByRole("button", { name: "Install" }).click();
    await dialog(page).getByRole("button", { name: "Grant and install" }).click();
    await card(page, `Fixture ${id}`).getByText("Installed 1.0.0").waitFor({ timeout: T });
  }
  await seg(page, "Installed").click();
  await open(page, "frogg.workers");
  check((await install(page).count()) === 0, "a browser offers to install");
  await shot(page, "browser");

  const desktop: BrowserContext = await browser.newContext({
    viewport: { width: 1280, height: 860 },
    userAgent: WINDOWS,
    storageState: await web.storageState(),
  });
  desktop.setDefaultTimeout(10_000);
  // tsx wraps named functions in its own helper, which the page doesn't have.
  await desktop.addInitScript("globalThis.__name = (f) => f;");
  await desktop.addInitScript(shell);
  const app = await desktop.newPage();
  const errors: string[] = [];
  app.on("pageerror", (e) => errors.push(e.message));
  await app.goto(url);
  await open(app, "fx.other");
  check((await install(app).count()) === 0, "another plugin gets the button");
  await app.locator(".pl-crumb-back").click();
  await open(app, "frogg.workers");
  await shot(app, "idle");

  const key = LINK.split("/").pop();
  await app.evaluate((v) => (window as never as { workerState(s: object): void }).workerState(v), {
    installed: true,
    running: true,
    have: "0.8.1",
    version: "0.8.5",
    outdated: true,
    paired: key,
  });
  await app.locator(".pl-worker").getByText("Its pairing and settings stay").waitFor();
  check((await install(app).innerText()).includes("Update Frogg Worker"), "no update button");
  await shot(app, "update");

  const here = { installed: true, running: true, have: "0.8.5", version: "0.8.5", checked: true };
  const stands = async (s: object, text: string, name: string) => {
    await app.evaluate(
      (v) => (window as never as { workerState(s: object): void }).workerState(v),
      { ...here, ...s },
    );
    await app.locator(".pl-worker").getByText(text, { exact: true }).waitFor();
    await shot(app, name);
  };
  await stands({ paired: key }, "Up to date", "current");
  check((await install(app).count()) === 0, "a button with nothing to do");
  await stands({ paired: key, checked: false }, "Paired", "paired");
  await stands({ paired: key, running: false }, "Start Frogg Worker", "start");
  await stands({ paired: "other" }, "Pair this PC", "pair");

  await install(app).click();
  const calls = await app.evaluate("workerCalls");
  check(JSON.stringify(calls) === JSON.stringify([{ link: LINK }]), JSON.stringify(calls));
  const state = async (s: object, text: string) => {
    await app.evaluate(
      (v) => (window as never as { workerState(s: object): void }).workerState(v),
      s,
    );
    await app.locator(".pl-worker").getByText(text).waitFor();
    await shot(app, `${Object.values(s).slice(0, 2).join("-")}`);
  };
  await state({ status: "confirming" }, "Answer the question");
  check(await install(app).isDisabled(), "can be pressed twice");
  await state({ status: "downloading", percent: 42 }, "42%");
  await state({ status: "installing" }, "Checking and installing");
  await state({ status: "error", code: "untrusted", detail: "bad" }, "signature check");
  check(await install(app).isEnabled(), "can't be tried again");
  await state({ status: "error", code: "missing" }, "available yet");
  await state({ status: "done" }, "icon by the clock");
  await state({ status: "done", detail: "gv7db-tsmq5" }, "if it shows the code gv7db-tsmq5");
  check(errors.length === 0, errors.join("\n"));
  console.log("worker install: ok");
});

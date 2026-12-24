// Drives the Plugins hub against a real daemon: the Rust daemon built from this checkout, with its
// own scratch FROGG_HOME, and a signed plugin repository served from this process. Walks install,
// consent, update, enable/disable, remote control, every detail tab, live logs, Settings › Plugins
// and uninstall, on a desktop and a phone viewport. Any console or page error fails the run.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   PLUGINS_SHOTS=/tmp/shots node --import tsx apps/client/e2e/plugins-live.mts
//
// Env: PLUGINS_DAEMON_PORT (6895), PLUGINS_WEB_PORT (6896), PLUGINS_SHOTS (screenshot directory).
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Page } from "playwright";
import {
  startFixtureRepo,
  type FixturePluginSpec,
} from "../../../packages/server/src/server/plugins/test-fixtures.js";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dist = path.join(root, "apps/client/ui/dist");
const daemonPort = Number(process.env.PLUGINS_DAEMON_PORT ?? 6895);
const webPort = Number(process.env.PLUGINS_WEB_PORT ?? 6896);
const shots = process.env.PLUGINS_SHOTS ? path.resolve(process.env.PLUGINS_SHOTS) : null;
const T = 15_000;
// The user's daemons: never dial them.
if ([9999, 9969].includes(daemonPort) || [9999, 9969].includes(webPort))
  throw new Error("reserved port");

const relay = (version: string, capabilities: string[]): FixturePluginSpec => ({
  id: "fx.relay",
  version,
  apiVersion: 2,
  capabilities,
  contributes: {
    commands: [{ id: "say", title: "Say hello" }],
    panels: [{ id: "threads", title: "Relay threads", kind: "list" }],
    settings: [
      {
        key: "channel",
        title: "Channel",
        type: "string",
        description: "Where to post",
      },
    ],
  },
  code: `export default function activate(ctx) {
    ctx.log.info("relay ready", { version: ${JSON.stringify(version)} });
    const timer = setInterval(() => ctx.log.debug("heartbeat"), 700);
    ctx.signal.addEventListener("abort", () => clearInterval(timer));
    ctx.rpc.handle("panel.threads.render", async () => {
      ctx.log.warn("panel rendered");
      return { kind: "list", items: [{ id: "a", title: "General", subtitle: "3 new messages" }] };
    });
    ctx.rpc.handle("say", async () => ({}));
  }`,
});
const caps = ["rpc", "ui.contribute", "settings.store", "agent.read", "agent.manage"];
const broken: FixturePluginSpec = {
  id: "fx.broken",
  version: "0.1.0",
  capabilities: ["rpc"],
  code: `export default function activate() { throw new Error("no token configured"); }`,
};
/** Slow to start, so a walk can leave while it installs. */
const late: FixturePluginSpec = {
  id: "fx.late",
  version: "1.0.0",
  capabilities: ["rpc"],
  code: `export default async function activate() { await new Promise((r) => setTimeout(r, 1500)); }`,
};
const clientOnly: FixturePluginSpec = {
  id: "fx.clock",
  version: "1.0.0",
  scope: "client",
  capabilities: ["ui.contribute"],
};

const problems: string[] = [];
let current = "start";
function check(ok: unknown, what: string) {
  if (!ok) throw new Error(`[${current}] ${what}`);
}
async function step(page: Page, name: string, body: () => Promise<void>) {
  current = name;
  console.log(`· ${name}`);
  try {
    await body();
  } finally {
    if (shots) {
      // Let entrance animations settle, so a shot shows the resting state.
      await page.waitForTimeout(350);
      await page
        .screenshot({
          path: path.join(shots, `${name.replace(/[^a-z0-9]+/gi, "-")}.png`),
        })
        .catch(() => undefined);
    }
  }
  check(problems.length === 0, `errors:\n${problems.join("\n")}`);
}
function watch(page: Page) {
  page.on("console", (m) => {
    // The client tries index.v2.json first; this repository has only index.json.
    if (m.location().url.endsWith("/index.v2.json")) return;
    if (m.type() === "error") problems.push(`[${current}] ${m.text()}`);
  });
  page.on("pageerror", (e) => problems.push(`[${current}] ${e.message}`));
}

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
  ".svg": "image/svg+xml",
};
const web = createServer((req, res) => {
  let file = path.join(dist, decodeURIComponent(new URL(req.url ?? "/", "http://x").pathname));
  if (!file.startsWith(dist) || !existsSync(file) || statSync(file).isDirectory())
    file = path.join(dist, "index.html");
  res.writeHead(200, {
    "content-type": MIME[path.extname(file)] ?? "application/octet-stream",
  });
  res.end(readFileSync(file));
});

function startDaemon(scratch: string, log: string[]): ChildProcess {
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    HOME: path.join(scratch, "home"),
  };
  for (const k of Object.keys(env)) if (k.startsWith("FROGG_")) delete env[k];
  Object.assign(env, {
    FROGG_HOME: path.join(scratch, "frogg"),
    FROGG_LISTEN: `127.0.0.1:${daemonPort}`,
    FROGG_RELAY_ENABLED: "0",
    FROGG_WEB_UI_ENABLED: "false",
    FROGG_VOICE: "false",
  });
  const child = spawn(
    path.join(root, "apps/daemon-rs/target/debug/frogg-daemond"),
    [
      "--supervise",
      "--no-worker",
      "--node",
      process.execPath,
      "--worker",
      path.join(root, "packages/server/dist/server/server/daemon-worker.js"),
    ],
    { cwd: scratch, env, stdio: ["ignore", "pipe", "pipe"], detached: true },
  );
  for (const s of [child.stdout, child.stderr])
    s?.on("data", (b: Buffer) => log.push(b.toString()));
  return child;
}

async function until(what: string, probe: () => Promise<boolean>, child?: ChildProcess) {
  const end = Date.now() + 60_000;
  while (Date.now() < end) {
    if (child && child.exitCode !== null) throw new Error(`${what}: exited ${child.exitCode}`);
    if (await probe().catch(() => false)) return;
    await new Promise((r) => setTimeout(r, 200));
  }
  throw new Error(`${what}: timed out`);
}

const card = (page: Page, name: string) => page.locator(".pl-card").filter({ hasText: name });
const seg = (page: Page, label: string | RegExp) =>
  page.locator(".pl .seg-opt").filter({ hasText: label }).first();
const button = (page: Page, name: string | RegExp) =>
  page.locator(".pl").getByRole("button", { name }).first();
const dialog = (page: Page) => page.locator(".pn-confirm");

/** No part of the hub may push the page or itself wider than the viewport. */
async function noOverflow(page: Page) {
  const wide = await page.evaluate(() => {
    const w = document.documentElement.clientWidth;
    return [...document.querySelectorAll<HTMLElement>(".pl, .pl *")]
      .filter((e) => {
        const r = e.getBoundingClientRect();
        // Content of a strip that scrolls sideways may extend past the edge.
        return r.width > 0 && r.right > w + 1 && !e.closest(".seg") && !e.closest(".pl-log");
      })
      .map((e) => `${e.className} right=${Math.round(e.getBoundingClientRect().right)} of ${w}`)
      .slice(0, 5);
  });
  check(wide.length === 0, `overflows: ${wide.join("; ")}`);
}

async function openPlugins(page: Page) {
  // The rail on desktop; the tool menu behind More on a phone.
  const more = page.locator(".tab").filter({ hasText: "More" });
  if (await more.count()) {
    await more.click();
    await page.locator(".tm-row").filter({ hasText: "Plugins" }).click();
  } else {
    await page.locator('[aria-label="Plugins"]').filter({ visible: true }).first().click();
  }
  await page.locator(".pl").waitFor({ timeout: T });
}

const scratch = await mkdtemp(path.join(os.tmpdir(), "frogg-plugins-live-"));
const out: string[] = [];
const repo = await startFixtureRepo();
let daemon: ChildProcess | null = null;
let failed = false;
try {
  if (shots) mkdirSync(shots, { recursive: true });
  mkdirSync(path.join(scratch, "frogg"));
  mkdirSync(path.join(scratch, "home"));
  writeFileSync(
    path.join(scratch, "frogg/config.json"),
    JSON.stringify({
      version: 1,
      daemon: { cors: { allowedOrigins: [`http://127.0.0.1:${webPort}`] } },
    }),
  );
  await repo.publish([relay("1.0.0", caps), broken, late, clientOnly]);
  await new Promise<void>((r) => web.listen(webPort, "127.0.0.1", r));
  daemon = startDaemon(scratch, out);
  const base = `http://127.0.0.1:${daemonPort}`;
  await until("daemon", async () => (await fetch(`${base}/api/health`)).ok, daemon);
  const offer = await fetch(`${base}/api/setup/offer`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  const pairUrl = ((await offer.json()) as { url: string }).url;

  const browser = await chromium.launch();
  try {
    const ctx = await browser.newContext({
      viewport: { width: 1440, height: 900 },
    });
    const page = await ctx.newPage();
    watch(page);
    const url = `http://127.0.0.1:${webPort}/?daemon=127.0.0.1:${daemonPort}`;

    await step(page, "01 pair", async () => {
      await page.goto(url);
      await page.getByText("Welcome to Frogg").waitFor({ timeout: 60_000 });
      await page.locator(".ob-choice").filter({ hasText: "Expert" }).click();
      await page.getByRole("button", { name: "Continue" }).click();
      await page.locator(".ob-choice").first().click();
      await page.getByRole("button", { name: "Continue" }).click();
      await page.getByRole("button", { name: "Pair with a code or link" }).click();
      const input = page.getByPlaceholder(/:\/\/pair/).first();
      await input.fill(pairUrl);
      await page.getByRole("button", { name: "Add and authorize", exact: true }).click();
      await input.waitFor({ state: "detached", timeout: T });
      await page.locator(".ob-state.ok").first().waitFor({ timeout: T });
      await page.getByRole("button", { name: "Skip setup" }).click();
      await page.locator(".ob-title").waitFor({ state: "detached", timeout: T });
    });

    await step(page, "02 empty hub", async () => {
      await openPlugins(page);
      await page.getByText("No plugins installed").waitFor({ timeout: T });
    });

    await step(page, "03 add source", async () => {
      await button(page, "Add source").click();
      await page.getByPlaceholder(/plugin repository URL/).fill(repo.url);
      await page.getByRole("button", { name: "Add source" }).last().click();
      await page.getByText("Fixture repo").first().waitFor({ timeout: T });
    });

    await step(page, "04 browse", async () => {
      await openPlugins(page);
      await seg(page, "Browse").click();
      await card(page, "Fixture fx.relay").waitFor({ timeout: T });
      check(
        await card(page, "Fixture fx.relay").getByText("Can use remote control").count(),
        "no remote control chip",
      );
      await noOverflow(page);
    });

    await step(page, "05 consent", async () => {
      await card(page, "Fixture fx.relay").getByRole("button", { name: "Install" }).click();
      await dialog(page).getByText("Acts on your behalf").waitFor({ timeout: T });
      await dialog(page).getByText("Start, stop and archive agents").waitFor();
      await dialog(page).getByText("Reads", { exact: true }).waitFor();
      await dialog(page).getByText("Remote control stays off until").waitFor();
    });

    await step(page, "06 installed", async () => {
      await dialog(page).getByRole("button", { name: "Grant and install" }).click();
      await card(page, "Fixture fx.relay").getByText("Installed 1.0.0").waitFor({ timeout: T });
      await card(page, "Fixture fx.broken").getByRole("button", { name: "Install" }).click();
      await dialog(page).getByRole("button", { name: "Grant and install" }).click();
      await card(page, "Fixture fx.broken").getByText("Installed 0.1.0").waitFor({ timeout: T });
      await seg(page, "Installed").click();
      await card(page, "Fixture fx.broken").getByText("Error").waitFor({ timeout: T });
      await card(page, "Fixture fx.relay").getByText("1 panel").waitFor({ timeout: T });
      await noOverflow(page);
    });

    await step(page, "07 keyboard open and overview", async () => {
      await card(page, "Fixture fx.relay").focus();
      await page.keyboard.press("Enter");
      await page.locator(".pl-kv").filter({ hasText: "Source" }).waitFor({ timeout: T });
      check(
        await page.locator(".pl-kv").filter({ hasText: repo.url }).count(),
        "source URL is missing",
      );
    });

    await step(page, "08 settings tab keeps unsaved edits", async () => {
      await seg(page, "Settings").click();
      const field = page.locator('.pl input[aria-label="Channel"]');
      await field.fill("#general");
      // A change elsewhere (another plugin) must not wipe the draft.
      const other = await page.evaluate(() => document.querySelector(".pl-detail") !== null);
      check(other, "left the page");
      await page.waitForTimeout(800);
      check((await field.inputValue()) === "#general", "the draft was lost");
      await button(page, "Save").click();
      await page.waitForTimeout(500);
      check((await field.inputValue()) === "#general", "the saved value is not shown");
    });

    await step(page, "09 remote control", async () => {
      await seg(page, "Permissions").click();
      await page.locator('.pl-perm-head [role="switch"]').click();
      await page.locator('.pl-perm-head [aria-checked="true"]').waitFor({ timeout: T });
      await seg(page, "Overview").click();
      await page.getByText("Remote control is on.").waitFor({ timeout: T });
      await button(page, "Review").click();
      await noOverflow(page);
    });

    await step(page, "10 panels", async () => {
      await seg(page, "Panels & commands").click();
      await page.getByText("Say hello").waitFor({ timeout: T });
      await page.getByText("3 new messages").waitFor({ timeout: T });
    });

    await step(page, "11 live logs", async () => {
      await seg(page, "Logs").click();
      await page
        .locator(".pl-log-row")
        .filter({ hasText: "relay ready" })
        .first()
        .waitFor({ timeout: T });
      await page
        .locator(".pl-log-row.warn")
        .filter({ hasText: "panel rendered" })
        .first()
        .waitFor();
      const rows = page.locator(".pl-log-row");
      const before = await rows.count();
      await until("new log lines", async () => (await rows.count()) >= before + 2);
      // It follows the tail.
      const gap = await page
        .locator(".pl-log")
        .evaluate((e) => e.scrollHeight - e.scrollTop - e.clientHeight);
      check(gap < 40, `not following the tail (${gap}px)`);
    });

    await step(page, "12 disable and enable", async () => {
      const toggle = page.locator('.pl-head [role="switch"]');
      await toggle.click();
      await page.locator('.pl-head [role="switch"][aria-checked="false"]').waitFor({ timeout: T });
      await page
        .locator(".pl-log-row")
        .filter({ hasText: "stopped" })
        .first()
        .waitFor({ timeout: T });
      await toggle.click();
      await page.locator('.pl-head [role="switch"][aria-checked="true"]').waitFor({ timeout: T });
    });

    await step(page, "13 update needs consent", async () => {
      await repo.publish([relay("1.1.0", [...caps, "network"])]);
      await page.locator(".pl-crumb-back").click();
      await page.locator(".pl-refresh").click();
      await seg(page, /Updates · 1/).waitFor({ timeout: T });
      await seg(page, /Updates/).click();
      await card(page, "Fixture fx.relay").getByRole("button", { name: "Update" }).click();
      await dialog(page).getByText("Version 1.1.0 asks for more").waitFor({ timeout: T });
      await dialog(page).getByText("Make network requests").waitFor();
      check(
        (await dialog(page).locator(".pl-consent-cap").count()) === 1,
        "should list only the new permission",
      );
    });

    await step(page, "14 updated", async () => {
      await dialog(page).getByRole("button", { name: "Grant and update" }).click();
      await page.getByText("Every plugin is up to date.").waitFor({ timeout: T });
      await seg(page, "Installed").click();
      await card(page, "Fixture fx.relay").getByText("v1.1.0").waitFor({ timeout: T });
    });

    await step(page, "15 settings policy", async () => {
      await button(page, "Add source").click();
      const rc = page.locator('[role="switch"][aria-label="Allow remote control"]');
      await rc.click();
      await page
        .locator('[role="switch"][aria-label="Allow remote control"][aria-checked="false"]')
        .waitFor({ timeout: T });
      await page.getByText("Installed plugins").first().scrollIntoViewIfNeeded();
    });

    await step(page, "16 owner switch wins", async () => {
      // Leaving the tool and coming back must keep working (the open page is app state).
      await openPlugins(page);
      await card(page, "Fixture fx.relay").click();
      await seg(page, "Permissions").click();
      await page.getByText("Remote control is off for all plugins").waitFor({ timeout: T });
      check(
        await page.locator('.pl-perm-head [role="switch"]').isDisabled(),
        "the switch should be disabled",
      );
    });

    await step(page, "17 client plugin", async () => {
      await page.locator(".pl-crumb-back").click();
      await seg(page, "Browse").click();
      await seg(page, "Client").click();
      await card(page, "Fixture fx.clock").getByRole("button", { name: "Install" }).click();
      await dialog(page).getByText("Runs sandboxed on this device").waitFor({ timeout: T });
      await dialog(page).getByRole("button", { name: "Grant and install" }).click();
      // Move on while it downloads: the install finishes without its view.
      await seg(page, "Installed").click();
      await card(page, "Fixture fx.relay").waitFor({ timeout: T });
      await card(page, "Fixture fx.clock").click();
      await seg(page, "Danger zone").click();
      await button(page, /Uninstall/).click();
      await dialog(page).getByRole("button", { name: "Uninstall" }).click();
      await card(page, "Fixture fx.clock").waitFor({
        state: "detached",
        timeout: T,
      });
    });

    await step(page, "18 leave during an install", async () => {
      await seg(page, "Browse").click();
      await seg(page, "Host").click();
      await card(page, "Fixture fx.late").getByRole("button", { name: "Install" }).click();
      await dialog(page).getByRole("button", { name: "Grant and install" }).click();
      await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
      await page.locator(".pl").waitFor({ state: "detached", timeout: T });
      await page.waitForTimeout(2_500); // it takes 1.5 s to start
      await openPlugins(page);
      await card(page, "Fixture fx.late").waitFor({ timeout: T });
    });

    const state = await ctx.storageState();
    const phoneCtx = await browser.newContext({
      viewport: { width: 390, height: 844 },
      storageState: state,
      hasTouch: true,
      isMobile: true,
    });
    const phone = await phoneCtx.newPage();
    watch(phone);
    await step(phone, "20 phone hub", async () => {
      await phone.goto(url);
      await phone.locator(".tab").first().waitFor({ timeout: 60_000 });
      await phone.waitForTimeout(1500);
      await openPlugins(phone);
      await card(phone, "Fixture fx.relay").waitFor({ timeout: T });
      await noOverflow(phone);
    });
    await step(phone, "21 phone browse", async () => {
      await seg(phone, "Browse").click();
      await card(phone, "Fixture fx.broken").waitFor({ timeout: T });
      await noOverflow(phone);
      await seg(phone, "Installed").click();
    });
    for (const [n, label] of [
      ["22", "Overview"],
      ["23", "Permissions"],
      ["24", "Logs"],
      ["25", "Danger zone"],
    ] as const) {
      await step(phone, `${n} phone ${label}`, async () => {
        if (n === "22") await card(phone, "Fixture fx.relay").click();
        await seg(phone, label).click();
        if (label === "Logs") await phone.locator(".pl-log-row").first().waitFor({ timeout: T });
        await noOverflow(phone);
      });
    }
    await phoneCtx.close();

    await step(page, "30 uninstall", async () => {
      await card(page, "Fixture fx.relay").click();
      await seg(page, "Danger zone").click();
      await button(page, /Uninstall/).click();
      await dialog(page).getByRole("button", { name: "Uninstall" }).click();
      await card(page, "Fixture fx.broken").waitFor({ timeout: T });
      await card(page, "Fixture fx.relay").waitFor({
        state: "detached",
        timeout: T,
      });
      check(!existsSync(path.join(scratch, "frogg/plugins/fx.relay")), "plugin files remain");
    });
    console.log("plugins hub: ok");
  } finally {
    await browser.close();
  }
} catch (err) {
  failed = true;
  console.error(err);
  if (problems.length) console.error(problems.join("\n"));
  console.error(out.join("").split("\n").slice(-25).join("\n"));
} finally {
  if (daemon?.pid && daemon.exitCode === null) {
    const gone = new Promise((r) => daemon!.once("exit", r));
    process.kill(-daemon.pid, "SIGTERM");
    const kill = setTimeout(() => process.kill(-daemon!.pid!, "SIGKILL"), 8_000);
    await gone;
    clearTimeout(kill);
  }
  web.close();
  await repo.close();
  await rm(scratch, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);

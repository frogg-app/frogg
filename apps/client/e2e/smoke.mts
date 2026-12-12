// Browser smoke test for the Rust client's WASM UI (apps/client/ui).
//
// Serves a built `ui/dist`, starts a throwaway dev daemon (mock provider, scratch FROGG_HOME) and
// walks the main screens in headless Chromium: onboarding and pairing → new session (folder
// browser, mock agent) → streamed reply → reopen from the list after a reload → every settings
// page → every panel, a file, a terminal, then the phone layout. Any console error, page error or
// WASM panic fails the run.
//
//   (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/smoke.mts
//
// Needs the server deps built (`npm run build:server-deps`). Env:
//   SMOKE_DIST          built UI (default apps/client/ui/dist)
//   SMOKE_DAEMON_PORT   daemon port (default 6795); SMOKE_WEB_PORT static server (default 6796)
//   SMOKE_DAEMON_ROOT   checkout whose packages/server runs the daemon (default this repo)
//   SMOKE_SHOTS         directory for screenshots of each step (optional)
//   SMOKE_THEME         theme id to start in (seeds the stored theme choice; optional)
//   SMOKE_LAYOUT        layout id for that theme (seeds the per-theme layout choice; optional)
//   SMOKE_GROUP         session list grouping: attention | project | labels (optional)
//   SMOKE_USAGE_FIXTURE=1  answer provider-usage reads with fixed 5-hour and weekly limits for the
//                       mock provider (it reports none), so shots show the usage meter filled
//   SMOKE_HEADED=1      watch it run
//   SMOKE_WARN=1        print console warnings (debug builds: untracked reads, disposed signals)
import { spawn, execFileSync, type ChildProcess } from "node:child_process";
import {
  createReadStream,
  existsSync,
  mkdirSync,
  readFileSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createHash } from "node:crypto";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Page } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dist = path.resolve(process.env.SMOKE_DIST ?? path.join(root, "apps/client/ui/dist"));
const daemonRoot = path.resolve(process.env.SMOKE_DAEMON_ROOT ?? root);
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6795);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6796);
const shots = process.env.SMOKE_SHOTS ? path.resolve(process.env.SMOKE_SHOTS) : null;
// The user's daemons: never dial them, whatever the environment says.
const FORBIDDEN = new Set([9999, 9969]);
const STEP_TIMEOUT = 20_000;
const REPO_NAME = "smoke-repo";
const STREAM_END = "(end of synthetic stream)";

if (FORBIDDEN.has(daemonPort) || FORBIDDEN.has(webPort)) throw new Error("reserved port");
if (!existsSync(path.join(dist, "index.html"))) {
  throw new Error(`${dist}/index.html missing: run \`trunk build\` in apps/client/ui first`);
}

const t0 = Date.now();
const log = (msg: string) =>
  console.log(`[smoke +${((Date.now() - t0) / 1000).toFixed(1)}s] ${msg}`);

async function portFree(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const s = net.createServer();
    s.once("error", () => resolve(false));
    s.listen(port, "127.0.0.1", () => s.close(() => resolve(true)));
  });
}

async function waitFor(
  what: string,
  probe: () => Promise<boolean>,
  ms: number,
  child?: ChildProcess,
) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    if (child && child.exitCode !== null)
      throw new Error(`${what}: process exited (${child.exitCode})`);
    if (await probe().catch(() => false)) return;
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`${what}: timed out after ${ms}ms`);
}

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".ico": "image/x-icon",
  ".json": "application/json",
  ".woff2": "font/woff2",
  ".ttf": "font/ttf",
};

/**
 * The CSP the Tauri shell sends with index.html: the configured policy plus, as Tauri does, the
 * hash of every inline `<script>`/`<style>` added to its directive unless the config opts that
 * directive out (`dangerousDisableAssetCspModification`). A hash disables `'unsafe-inline'`, so a
 * shell that hashes `style-src` blocks every `style=""` the UI sets; serving the same policy here
 * turns that into console errors the smoke fails on.
 */
function shellCsp(html: string): string {
  const conf = JSON.parse(
    readFileSync(path.join(root, "apps/client/src-tauri/tauri.conf.json"), "utf8"),
  ) as {
    app: { security: { csp: string; dangerousDisableAssetCspModification?: boolean | string[] } };
  };
  const { csp, dangerousDisableAssetCspModification: off = false } = conf.app.security;
  const untouched = (d: string) => off === true || (Array.isArray(off) && off.includes(d));
  const hashes = (tag: string) =>
    [...html.matchAll(new RegExp(`<${tag}(?![^>]*\\bsrc=)[^>]*>([\\s\\S]*?)</${tag}>`, "g"))]
      .map((m) => m[1])
      .filter((body) => body.trim() !== "")
      .map((body) => `'sha256-${createHash("sha256").update(body).digest("base64")}'`);
  return csp
    .split(";")
    .map((d) => d.trim())
    .map((d) => {
      const name = d.split(/\s+/)[0];
      const tag = ({ "script-src": "script", "style-src": "style" } as Record<string, string>)[
        name
      ];
      if (!tag || untouched(name)) return d;
      return [d, ...hashes(tag)].join(" ");
    })
    .join("; ");
}

function serveDist(): Promise<Server> {
  const csp = shellCsp(readFileSync(path.join(dist, "index.html"), "utf8"));
  const server = createServer((req, res) => {
    const url = new URL(req.url ?? "/", "http://x");
    let file = path.join(dist, decodeURIComponent(url.pathname));
    if (!file.startsWith(dist)) file = dist;
    if (!existsSync(file) || statSync(file).isDirectory()) file = path.join(dist, "index.html");
    const type = MIME[path.extname(file)] ?? "application/octet-stream";
    res.writeHead(200, {
      "content-type": type,
      ...(type.startsWith("text/html") ? { "content-security-policy": csp } : {}),
    });
    createReadStream(file).pipe(res);
  });
  return new Promise((resolve, reject) => {
    server.once("error", reject);
    server.listen(webPort, "127.0.0.1", () => resolve(server));
  });
}

function brandPrefix(): string {
  try {
    const file = path.join(daemonRoot, ".generated/branding/brand.json");
    return String(JSON.parse(readFileSync(file, "utf8")).envPrefix ?? "FROGG");
  } catch {
    return "FROGG";
  }
}

function startDaemon(home: string, userHome: string, out: string[]): ChildProcess {
  // FROGG_NODE_ENV=development exposes the mock providers; the rest keeps it off the network and
  // away from anything the environment (a Frogg agent shell) might carry over.
  const env: NodeJS.ProcessEnv = { ...process.env, HOME: userHome };
  for (const k of Object.keys(env)) if (k.startsWith("FROGG_")) delete env[k];
  Object.assign(env, {
    FROGG_HOME: home,
    FROGG_LISTEN: `127.0.0.1:${daemonPort}`,
    FROGG_SERVER_ID: "srv_client_smoke",
    FROGG_RELAY_ENABLED: "0",
    FROGG_CORS_ORIGINS: "*",
    FROGG_WEB_UI_ENABLED: "false",
    FROGG_NODE_INSPECT: "0",
    FROGG_NODE_ENV: "development",
    FROGG_LOG_FORMAT: "json",
    // No speech: it would download its local models in the background.
    FROGG_VOICE: "false",
  });
  // A branded daemon (Frogg Next) reads its own prefix: hand it the same settings under that too.
  const prefix = brandPrefix();
  if (prefix !== "FROGG") {
    for (const [k, v] of Object.entries(env)) {
      if (k.startsWith("FROGG_")) env[`${prefix}_${k.slice("FROGG_".length)}`] = v;
    }
  }
  const child = spawn(
    process.execPath,
    ["--import", "tsx", "packages/server/scripts/supervisor-entrypoint.ts", "--dev"],
    { cwd: daemonRoot, env, stdio: ["ignore", "pipe", "pipe"], detached: true },
  );
  const keep = (b: Buffer) => {
    for (const line of b.toString().split("\n")) if (line.trim()) out.push(line);
    if (out.length > 200) out.splice(0, out.length - 200);
  };
  child.stdout?.on("data", keep);
  child.stderr?.on("data", keep);
  return child;
}

function stopDaemon(child: ChildProcess | null) {
  if (!child?.pid || child.exitCode !== null) return;
  try {
    process.kill(-child.pid, "SIGTERM");
  } catch {}
  setTimeout(() => {
    try {
      process.kill(-child.pid!, "SIGKILL");
    } catch {}
  }, 3_000).unref();
}

function makeRepo(dir: string) {
  const git = (...a: string[]) => execFileSync("git", a, { cwd: dir, stdio: "ignore" });
  git("init", "-b", "main");
  git("config", "user.email", "smoke@frogg.test");
  git("config", "user.name", "Frogg Smoke");
  git("config", "commit.gpgsign", "false");
  writeFileSync(path.join(dir, "README.md"), "# smoke\n");
  git("add", ".");
  git("commit", "-m", "init");
}

// ── the walk ─────────────────────────────────────────────────────────────────────────────────

const problems: string[] = [];
let stepName = "load";

function watch(page: Page) {
  page.on("console", (m) => {
    if (m.type() === "error") problems.push(`[${stepName}] console.error: ${m.text()}`);
    // Debug builds warn about untracked reads and disposed signals; SMOKE_WARN=1 shows them.
    if (m.type() === "warning" && process.env.SMOKE_WARN === "1") {
      log(`console.warn: ${m.text().slice(0, 600)}`);
    }
  });
  page.on("pageerror", (e) => problems.push(`[${stepName}] pageerror: ${e.message}`));
  page.on("crash", () => problems.push(`[${stepName}] page crashed`));
}

async function step(page: Page, name: string, body: () => Promise<void>) {
  stepName = name;
  log(name);
  try {
    await body();
  } finally {
    if (shots) {
      const file = path.join(shots, `${name.replace(/[^a-z0-9]+/gi, "-").toLowerCase()}.png`);
      await page.screenshot({ path: file }).catch(() => undefined);
    }
  }
  // A panic poisons the WASM instance; stop at the step that caused it.
  if (problems.length) throw new Error(`errors during "${name}"`);
}

/** A session row, opening the drawer first when the layout keeps the list in one (focus). */
async function sessionRow(page: Page, title: string) {
  const row = page.locator(".srow2").filter({ hasText: title }).filter({ visible: true });
  if (!(await row.count())) {
    const toggle = page.locator('[aria-label="Show sidebar"]').filter({ visible: true });
    if (await toggle.count()) await toggle.first().click();
  }
  await row.first().waitFor({ timeout: STEP_TIMEOUT });
  // A long list can leave the row below the fold of its scroller.
  await row.first().scrollIntoViewIfNeeded();
  return row.first();
}

/** Opens a focus layout's drawer when the column is not on screen. */
async function showColumn(page: Page) {
  await page.waitForTimeout(250); // let a closing drawer finish
  if (await page.locator(".snav, .col-search, .side").filter({ visible: true }).count()) return;
  const toggle = page.locator('[aria-label="Show sidebar"]').filter({ visible: true });
  if (await toggle.count()) await toggle.first().click();
}

/** A rail tool, or the phone tab bar's equivalent. */
async function openTool(page: Page, label: string) {
  const direct = page.locator(`[aria-label="${label}"]`).filter({ visible: true });
  // Wait for the shell (after a reload nothing is mounted yet): a rail/tab item, the sidebar
  // head, the column's palette search, or the toggle of a focus layout's drawer.
  const toggle = page.locator('[aria-label="Show sidebar"]').filter({ visible: true });
  await page
    .locator(`[aria-label="${label}"], .snav, .col-search, [aria-label="Show sidebar"]`)
    .filter({ visible: true })
    .first()
    .waitFor({ timeout: STEP_TIMEOUT });
  if (
    !(await page.locator(".snav, .col-search").filter({ visible: true }).count()) &&
    !(await direct.count()) &&
    (await toggle.count())
  ) {
    await toggle.first().click();
    await page
      .locator(".snav, .col-search")
      .filter({ visible: true })
      .first()
      .waitFor({ timeout: STEP_TIMEOUT });
  }
  if (await direct.count()) {
    await direct.first().click();
    return;
  }
  // Layouts without a rail (theme::layouts): the sidebar lists tools by name; else the palette.
  const row = page.locator(".snav-row").filter({ hasText: new RegExp(`^${label}$`) });
  if (await row.count()) {
    await row.first().click();
    return;
  }
  if (label === "Sessions" && (await page.locator(".snav-brand").count())) {
    await page.locator(".snav-brand").first().click();
    return;
  }
  await page.keyboard.press("Control+k");
  await page.locator(".palette-input").fill(label);
  await page.locator(".palette-row").filter({ hasText: label }).first().click();
}

async function desktop(page: Page, url: string, pairUrl: string, home: string, title: string) {
  await step(page, "boot", async () => {
    await page.goto(url);
    await page.locator(".ob-title, .rail").first().waitFor({ timeout: STEP_TIMEOUT });
  });

  await step(page, "onboarding", async () => {
    // First run opens the walkthrough. Answer the two profile questions.
    await page.getByText("Welcome to Frogg").waitFor({ timeout: STEP_TIMEOUT });
    await page.locator(".ob-choice").filter({ hasText: "Expert" }).click();
    await page.getByRole("button", { name: "Continue" }).click();
    await page.locator(".ob-choice").first().click();
    await page.getByRole("button", { name: "Continue" }).click();
  });

  await step(page, "pair", async () => {
    // The fresh daemon is unclaimed: pair with the link `frogg daemon pair` prints.
    await page.getByRole("button", { name: "Pair with a code or link" }).click();
    const input = page.getByPlaceholder(/:\/\/pair/).first();
    await input.fill(pairUrl);
    await page.getByRole("button", { name: "Add and authorize", exact: true }).click();
    await input.waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    // Back in the walkthrough, the host step now reports the connection.
    await page.locator(".ob-state.ok").first().waitFor({ timeout: STEP_TIMEOUT });
    await page.getByRole("button", { name: "Skip setup" }).click();
    await page.locator(".ob-title").waitFor({ state: "detached", timeout: STEP_TIMEOUT });
  });

  await step(page, "new session", async () => {
    await openTool(page, "Sessions");
    await page.locator('[aria-label="New session"]').first().click();
    const prompt = page.locator(".ns-prompt-in");
    await prompt.waitFor({ timeout: STEP_TIMEOUT });
    // No projects yet: add one with the folder browser (type the parent's path, pick the repo).
    // Desktop shows an icon button ("Choose folder"); narrow layouts show "Choose folder…".
    await page.getByRole("button", { name: "Choose folder" }).first().click();
    const filter = page.getByPlaceholder("Filter, or type a path");
    await filter.fill(home);
    await filter.press("Enter");
    await page.locator(".dir-row").filter({ hasText: REPO_NAME }).first().click();
    await page.getByRole("button", { name: `Select ${REPO_NAME}` }).click();
    await page.locator(".fb").waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    // The mock provider, on its short stream.
    await chip(page, "Agent", "Mock Load Test");
    await chip(page, "Model", "Ten second stream");
    await prompt.fill("Smoke test: say hello.");
    await page.locator(".ns-title").fill(title);
    await page.getByRole("button", { name: /^Create session/ }).click();
    await prompt.waitFor({ state: "detached", timeout: STEP_TIMEOUT });
  });

  await step(page, "streamed reply", async () => {
    await page.locator(".tl-reply-body").first().waitFor({ timeout: STEP_TIMEOUT });
    // The mock stream runs about ten seconds and ends with a fixed line.
    await page.getByText(STREAM_END).waitFor({ timeout: 40_000 });
    // The turn's reply carries Copy, and Retry once the session is idle.
    const acts = page.locator(".tl-reply-acts").last();
    await acts.locator('[aria-label="Copy reply"]').waitFor({ state: "attached" });
    await acts
      .locator('[aria-label="Retry"]')
      .waitFor({ state: "attached", timeout: STEP_TIMEOUT });
  });

  await step(page, "usage meter", async () => {
    // The usage slot: the layout's host (header or composer) shows the meter once the session
    // has reported a turn; pressing it opens the detail.
    const meter = page.locator(".usage-slot .um-btn").filter({ visible: true }).first();
    await meter.waitFor({ timeout: STEP_TIMEOUT });
    if (process.env.SMOKE_USAGE_FIXTURE === "1") {
      await page
        .locator(".usage-slot .um-gauge .um-label")
        .filter({ hasText: "5h" })
        .filter({ visible: true })
        .first()
        .waitFor({ timeout: STEP_TIMEOUT });
    }
    await page.waitForTimeout(500);
  });

  await step(page, "usage detail", async () => {
    await page.locator(".usage-slot .um-btn").filter({ visible: true }).first().click();
    await page.locator(".um-pop").first().waitFor({ timeout: STEP_TIMEOUT });
    await page.waitForTimeout(300);
  });
  await page.keyboard.press("Escape");

  await step(page, "model picker", async () => {
    // The composer's model chip opens the shared ModelPicker menu (themed per data-select-menu).
    const triggers = page.locator(".composer-ctl .select-wrap > button.select");
    const n = await triggers.count();
    for (let i = 0; i < n; i++) {
      await triggers.nth(i).click();
      if (await page.locator(".select-menu.model-menu").count()) break;
      await page.keyboard.press("Escape");
    }
    await page.locator(".select-menu.model-menu").waitFor({ timeout: STEP_TIMEOUT });
    await page.waitForTimeout(300);
  });
  await page.keyboard.press("Escape");

  await step(page, "session state and menu", async () => {
    // The header ⋯ lists the session actions; archive checks for unsaved work first.
    await page.locator('[aria-label="Session actions"]').first().click();
    await page
      .getByRole("menuitem", { name: "Copy session ID" })
      .filter({ visible: true })
      .first()
      .waitFor({ timeout: STEP_TIMEOUT });
    await page
      .getByRole("menuitem", { name: /^Archive session/ })
      .filter({ visible: true })
      .first()
      .click();
    await page.getByText(/moves to Archive/).waitFor({ timeout: STEP_TIMEOUT });
    await page.keyboard.press("Escape");
  });

  await step(page, "reopen from list", async () => {
    // A cold start, so the session opens from the list rather than staying mounted.
    await page.reload();
    await openTool(page, "Sessions");
    await (await sessionRow(page, title)).click();
    await page.getByText(STREAM_END).waitFor({ timeout: STEP_TIMEOUT });
  });

  await step(page, "popout window", async () => {
    // The row menu pops the session into its own window, which shows only its chat.
    await (await sessionRow(page, title)).click({ button: "right" });
    const [win] = await Promise.all([
      page.context().waitForEvent("page"),
      page.getByText("Open in new window", { exact: true }).click(),
    ]);
    watch(win);
    await win.getByText(STREAM_END).waitFor({ timeout: STEP_TIMEOUT });
    await win.close();
  });

  await step(page, "projects dialog", async () => {
    // One Escape closes only the top layer (the dialog), not the page behind it.
    await page.locator(".slist-scope").first().click();
    await page.getByText("Manage projects…", { exact: true }).click();
    await page
      .getByText("Projects on this device", { exact: true })
      .first()
      .waitFor({ timeout: STEP_TIMEOUT });
    await page.keyboard.press("Escape");
    await page
      .getByText("Projects on this device", { exact: true })
      .first()
      .waitFor({ state: "detached", timeout: STEP_TIMEOUT });
  });

  await step(page, "settings", async () => {
    await openTool(page, "Settings");
    const items = page.locator(".set-nav-item").filter({ visible: true });
    // Focus layouts keep the settings nav in the drawer, which closes when a page opens.
    const showNav = async () => {
      await page.waitForTimeout(250); // let a closing drawer finish
      if (await items.count()) return;
      const toggle = page.locator('[aria-label="Show sidebar"]').filter({ visible: true });
      if (await toggle.count()) await toggle.first().click();
    };
    await showNav();
    await items.first().waitFor({ timeout: STEP_TIMEOUT });
    const n = await items.count();
    for (let i = 0; i < n; i++) {
      await showNav();
      const item = items.nth(i);
      stepName = `settings: ${(await item.innerText()).trim()}`;
      await item.click();
      await page.waitForTimeout(120);
      if (problems.length) throw new Error(`errors on ${stepName}`);
      // The theme picker lives on the first page (You); keep a shot of it.
      if (i === 0 && shots) {
        await page.screenshot({ path: path.join(shots, "settings-you.png"), fullPage: true });
      }
    }
    log(`visited ${n} settings pages`);
  });

  // Every rail panel, against the open session's checkout.
  for (const tool of [
    "Search",
    "Source control",
    "PRs & CI",
    "Tasks",
    "Archive",
    "Hosts",
    "Usage",
    "Plugins",
    "Inbox",
  ]) {
    await step(page, `panel ${tool}`, async () => {
      await openTool(page, tool);
      await page.waitForTimeout(250);
    });
  }

  await step(page, "archive view", async () => {
    // The daemon answers workspace.archive.list; an empty scratch home shows the empty state.
    await openTool(page, "Archive");
    await page.getByText("Nothing archived").waitFor({ timeout: STEP_TIMEOUT });
  });

  await step(page, "feedback loop board", async () => {
    await openTool(page, "Feedback Loop");
    await page.getByRole("tab", { name: "Board" }).click();
    await page.locator(".fl-tk[data-tk='103']").waitFor({ timeout: STEP_TIMEOUT });
    await page.locator(".fl-bcol.blockedcol").waitFor({ timeout: STEP_TIMEOUT });
    if (shots) await page.screenshot({ path: path.join(shots, "fl-board.png") });
  });

  await step(page, "feedback loop ticket", async () => {
    await page.locator(".fl-tk[data-tk='104']").click();
    await page
      .locator(".fl-modal .fl-thread")
      .getByText("Raised the muted token")
      .waitFor({ timeout: STEP_TIMEOUT });
    await page.keyboard.press("ArrowUp");
    await page.locator(".fl-modal .fl-ahead").first().waitFor({ timeout: STEP_TIMEOUT });
    await page.locator(".fl-modal .fl-ahead").first().click();
    await page
      .locator(".fl-modal .fl-atl")
      .getByText("Edit board.css")
      .waitFor({ timeout: STEP_TIMEOUT });
    await page.locator(".fl-modal .fl-typing").waitFor({ timeout: STEP_TIMEOUT });
    if (shots) await page.screenshot({ path: path.join(shots, "fl-ticket.png") });
    await page.locator(".fl-modal .fl-bmst").click();
    await page.locator(".fl-stmenu").waitFor({ timeout: STEP_TIMEOUT });
    await page.locator(".fl-stmenu .fl-sto").filter({ hasText: "To do" }).click();
    // Moving a card off a working agent asks first.
    await page.locator(".fl-confirm").waitFor({ timeout: STEP_TIMEOUT });
    await page.getByRole("button", { name: "Keep working" }).click();
    await page.keyboard.press("Escape");
    await page.locator(".fl-modal").waitFor({ state: "detached" });
  });

  await step(page, "feedback loop lightbox", async () => {
    await page.getByRole("tab", { name: "List" }).click();
    await page.locator(".fl-item .fl-ihead").filter({ hasText: "Dark theme contrast" }).click();
    await page.locator(".fl-cmp").first().click();
    await page.locator(".fl-lb .fl-seg").waitFor({ timeout: STEP_TIMEOUT });
    await page.getByRole("tab", { name: "Diff" }).click();
    await page.keyboard.press("Escape");
    await page.locator(".fl-lb").waitFor({ state: "detached" });
  });

  await step(page, "feedback loop chat", async () => {
    await page.locator(".fl-leadfab").click();
    await page.locator(".fl-ilead .fl-acard").waitFor({ timeout: STEP_TIMEOUT });
    const ta = page.locator(".fl-ilead textarea");
    await ta.fill("#10");
    await page.locator(".fl-refac").waitFor({ timeout: STEP_TIMEOUT });
    await ta.press("Escape");
    if (shots) await page.screenshot({ path: path.join(shots, "fl-chat.png") });
    await page.locator(".fl-ilead .fl-lclose").click();
  });

  await step(page, "feedback loop archive", async () => {
    await page.getByRole("tab", { name: "Archive" }).click();
    await page.locator(".fl-ac").first().click();
    await page.getByRole("button", { name: "Restore to board" }).waitFor({ timeout: STEP_TIMEOUT });
    await page.keyboard.press("Escape");
  });

  await step(page, "files", async () => {
    await openTool(page, "Files");
    await page.getByText("README.md", { exact: true }).click();
    await page.locator(".pn-viewer").getByText("smoke").first().waitFor({ timeout: STEP_TIMEOUT });
  });

  await step(page, "prs streams", async () => {
    await openTool(page, "PRs & CI");
    await page.getByRole("tab", { name: "Streams" }).click();
    await page
      .locator(".pn-stream-row, .pn .pn-error, .pn .pn-empty")
      .first()
      .waitFor({ timeout: STEP_TIMEOUT });
  });

  await step(page, "scm quick settings", async () => {
    await openTool(page, "Source control");
    // The tool's own column (the split layout's right pane shows the same panel too).
    const col = page.locator(".side").filter({ visible: true }).first();
    await col
      .getByRole("button", { name: "Source control view settings" })
      .filter({ visible: true })
      .first()
      .click();
    await page.locator(".pn-quick").getByText("Branch graph").waitFor({ timeout: STEP_TIMEOUT });
    await page.keyboard.press("Escape");
    await col
      .getByRole("button", { name: "Switch branch" })
      .filter({ visible: true })
      .first()
      .click();
    await page.locator(".pn-branch-row.on").waitFor({ timeout: STEP_TIMEOUT });
    await page.keyboard.press("Escape");
  });

  await step(page, "files reopen", async () => {
    await openTool(page, "Files");
    await page.locator(".pn-node").getByText("README.md", { exact: true }).click();
  });

  await step(page, "files edit and save", async () => {
    const viewer = page.locator(".pn-viewer");
    await viewer.getByRole("tab", { name: "Edit" }).click();
    const editor = viewer.locator("textarea.pn-editor");
    await editor.fill("# smoke edited\n");
    await viewer.getByText("◆ Unsaved", { exact: false }).waitFor({ timeout: STEP_TIMEOUT });
    await viewer.getByRole("button", { name: "Save", exact: true }).click();
    await viewer.getByText("◆ Unsaved", { exact: false }).waitFor({ state: "detached" });
    await viewer.getByRole("tab", { name: "Source" }).click();
    await viewer.getByText("smoke edited").first().waitFor({ timeout: STEP_TIMEOUT });
  });

  await step(page, "files search", async () => {
    await showColumn(page);
    await page.getByRole("button", { name: "Search files", exact: true }).click();
    await page.getByRole("textbox", { name: "Search files" }).fill("READ");
    await page.locator(".pn-search-count").waitFor({ timeout: STEP_TIMEOUT });
    await page.getByRole("button", { name: "Close search", exact: true }).click();
  });

  await step(page, "terminal", async () => {
    await openTool(page, "Terminals");
    await page.getByRole("button", { name: "New terminal", exact: true }).click();
    await page.locator(".fr-term-row").first().waitFor({ timeout: STEP_TIMEOUT });
  });

  // The split layout's right pane: a changed file's diff opens over the conversation and goes
  // back to it; a terminal opens in the pane.
  if (await page.locator(".aside").count()) {
    await step(page, "split pane", async () => {
      await openTool(page, "Sessions");
      const aside = page.locator(".aside");
      await aside.getByRole("tab", { name: "Changes" }).click();
      await aside.locator(".pn-row").filter({ hasText: "README.md" }).first().click();
      await page.locator(".main .pn-diff").waitFor({ timeout: STEP_TIMEOUT });
      await page.getByRole("button", { name: "Back to conversation" }).click();
      await page.locator(".main .tl-reply-body").first().waitFor({ timeout: STEP_TIMEOUT });
      await aside.getByRole("tab", { name: "Terminals" }).click();
      await aside
        .locator(".pn-row")
        .filter({ has: page.getByRole("button", { name: "Kill terminal" }) })
        .first()
        .click();
      await aside.locator(".pn-terminal").waitFor({ timeout: STEP_TIMEOUT });
      await aside.getByText("← terminals").click();
    });
  }
}

/** Picks `option` in the `index`th select of the new-session row labelled `label`. */
// Desktop new-session pickers are chips under the prompt, each titled by what it picks.
async function chip(page: Page, title: string, option: string) {
  await page.locator(`.ns-chip-sel[title="${title}"] [aria-haspopup="listbox"]`).first().click();
  // The model picker lists its first models; "More models" shows the rest.
  await page.getByRole("option").first().waitFor({ timeout: STEP_TIMEOUT });
  const more = page.locator(".model-menu .model-more");
  if (!(await page.getByRole("option", { name: option }).count()) && (await more.count())) {
    await more.first().click();
  }
  await page.getByRole("option", { name: option }).first().click();
}

async function phone(page: Page, url: string, title: string) {
  await step(page, "phone boot", async () => {
    await page.goto(url);
    await page.getByText(title, { exact: true }).first().waitFor({ timeout: STEP_TIMEOUT });
  });
  await step(page, "phone session", async () => {
    await (await sessionRow(page, title)).click();
    await page.getByText(STREAM_END).waitFor({ timeout: STEP_TIMEOUT });
    if (shots) {
      await page.locator(".usage-slot .um-btn").filter({ visible: true }).first().waitFor();
      await page.screenshot({ path: path.join(shots, "phone-usage.png") });
    }
    await page.getByRole("button", { name: "Back", exact: true }).first().click();
  });
  await step(page, "phone settings", async () => {
    await page.locator(".tab").filter({ hasText: "Settings" }).click();
    await page.locator(".set-nav-item").first().click();
    await page.getByRole("button", { name: "Back", exact: true }).first().waitFor();
  });
}

/**
 * SMOKE_USAGE_FIXTURE: rewrites `provider.usage.list.response` frames so the mock provider reports
 * a 5-hour and a weekly window (the dev daemon has no real plan to read).
 */
function usagePatch(): (v: unknown) => boolean {
  const at = (h: number) => new Date(Date.now() + h * 3_600_000).toISOString();
  const mock = {
    providerId: "mock",
    displayName: "Mock Load Test",
    status: "available",
    planLabel: "Max",
    accountEmail: "smoke@frogg.test",
    windows: [
      { id: "five_hour", label: "Session", usedPct: 74, remainingPct: 26, resetsAt: at(2.3) },
      { id: "weekly", label: "Weekly", usedPct: 38, remainingPct: 62, resetsAt: at(77) },
      { id: "weekly_opus", label: "Weekly · Opus", usedPct: 93, remainingPct: 7, resetsAt: at(77) },
    ],
    balances: [],
    details: [],
    sourceLabel: "Smoke fixture",
    fetchedAt: new Date().toISOString(),
  };
  const patch = (v: unknown): boolean => {
    if (!v || typeof v !== "object") return false;
    const o = v as Record<string, unknown>;
    if (o.type === "provider.usage.list.response" && o.payload && typeof o.payload === "object") {
      const pl = o.payload as { providers?: Array<{ providerId?: string }> };
      pl.providers = [...(pl.providers ?? []).filter((p) => p.providerId !== "mock"), mock];
      return true;
    }
    return Object.values(o).some(patch);
  };
  return patch;
}

/**
 * The Feedback Loop plugin, mocked in the socket: `server_info` gains `features.feedbackLoop`, and
 * `feedback_loop.*` requests are answered here (a snapshot with tickets in every column, a live
 * agent with activity, a Lead action card; mutations answer ok and push `feedback_loop.changed`).
 * The dev daemon never sees them.
 */
function flMock() {
  const now = Date.now();
  const iso = (minAgo: number) => new Date(now - minAgo * 60_000).toISOString();
  const items = {
    appName: "Smoke app",
    subtitle: "Feedback Loop fixture",
    items: [
      {
        id: 101,
        title: "Header overlaps on narrow screens",
        status: "open",
        project: "frogg-app",
        source: "github",
        order: 1000,
        updatedAt: iso(30),
      },
      {
        id: 102,
        title: "Settings toggle misaligned",
        status: "todo",
        project: "frogg-app",
        assignees: ["Sam"],
        order: 1000,
        updatedAt: iso(20),
        body: "The toggle sits **2px** low. See #101.",
      },
      {
        id: 103,
        title: "Board cards flicker on drag",
        status: "iterating",
        project: "feedback-loop",
        order: 1000,
        updatedAt: iso(5),
        renders: [{ before: "a.png", after: "b.png", caption: "Board" }],
      },
      {
        id: 104,
        title: "Dark theme contrast",
        status: "in-review",
        project: "frogg-app",
        order: 1000,
        updatedAt: iso(3),
        renders: [{ before: "c.png", after: "d.png", caption: "Contrast" }],
      },
      {
        id: 105,
        title: "Typo in onboarding",
        status: "done",
        project: "frogg-app",
        order: 1000,
        updatedAt: iso(90),
      },
      {
        id: 106,
        title: "Agent stuck on fixture",
        status: "blocked",
        statusNote: "Needs a decision on the API",
        project: "frogg-app",
        order: 1000,
        updatedAt: iso(9),
      },
    ],
  };
  const feedback = {
    feedback: [
      {
        id: "f103",
        itemId: 103,
        text: "Cards flicker",
        author: "reviewer",
        createdAt: iso(10),
        state: "in-progress",
        agentId: "agent-fixture-1",
        agentName: "FL #103",
        startedAt: iso(6),
        messages: [
          {
            role: "reviewer",
            origin: "user",
            author: "reviewer",
            text: "Cards flicker when I drag them",
            at: iso(10),
          },
          {
            role: "agent",
            author: "status",
            status: "in-progress",
            text: "Agent started",
            at: iso(6),
          },
          {
            role: "agent",
            author: "FL #103",
            text: "Looking into the transform transition now.",
            at: iso(4),
          },
        ],
      },
      {
        id: "f104",
        itemId: 104,
        text: "Contrast",
        author: "reviewer",
        createdAt: iso(40),
        state: "in-review",
        messages: [
          {
            role: "reviewer",
            origin: "user",
            author: "reviewer",
            text: "Text is too dim",
            at: iso(40),
          },
          {
            role: "agent",
            author: "FL #104",
            text: "Raised the muted token; renders attached.",
            at: iso(3),
          },
        ],
      },
      {
        id: "flead",
        itemId: "lead",
        text: "",
        author: "reviewer",
        createdAt: iso(15),
        state: "waiting",
        messages: [
          {
            role: "reviewer",
            origin: "user",
            author: "reviewer",
            text: "What is in review?",
            at: iso(15),
          },
          { role: "agent", author: "lead", text: "#104 is in review.", at: iso(14) },
          {
            role: "agent",
            author: "lead",
            text: "",
            at: iso(13),
            action: {
              id: "act1",
              title: "Close #105 on GitHub",
              details: "It shipped.",
              items: ["105"],
              state: "proposed",
            },
          },
        ],
      },
    ],
  };
  const activity = {
    "103": {
      agentId: "agent-fixture-1",
      live: true,
      current: "Edit board.css",
      steps: 2,
      turn: 0,
      startedAt: iso(6),
      turns: {
        "0": { startedAt: iso(6), steps: 2, edits: ["board.css"], cmds: 0, tests: false, reads: 1 },
      },
      lines: [
        { kind: "tool", text: "Read board.rs", at: iso(5), turn: 0 },
        { kind: "tool", text: "Edit board.css", at: iso(4), turn: 0 },
      ],
    },
  };
  const archive = {
    items: [
      {
        id: 90,
        title: "Old archived ticket",
        status: "done",
        project: "frogg-app",
        archivedAt: iso(2000),
      },
    ],
  };
  const people = { people: [{ name: "Sam", github: "sam" }, { name: "Alex" }] };
  const config = {
    enabled: true,
    appName: "Smoke app",
    ghRepo: "frogg-app/smoke",
    ghSync: true,
    archiveDays: 14,
    worker: "native",
    agent: { model: "mock" },
    hasPassphrase: false,
    resolvedSiteDir: "/tmp/fl-smoke-site",
  };
  const snapshot = {
    items,
    feedback,
    activity,
    archive,
    people,
    config,
    revs: { items: 1, feedback: 1, activity: 1, archive: 1, people: 1 },
    worker: { mode: "native", running: true },
  };
  const answer = (name: string, req: Record<string, unknown>): Record<string, unknown> => {
    switch (name) {
      case "snapshot":
        return snapshot;
      case "subscribe":
        return { subscribed: true, revs: snapshot.revs };
      case "config.get":
        return config;
      case "config.set":
        return { config };
      case "item.move": {
        const it = items.items.find((x) => String(x.id) === String(req.itemId));
        const working = String(req.itemId) === "103" && !req.cancel && req.to;
        if (working) return { ok: false, needsCancel: true, agentId: "agent-fixture-1" };
        if (it && typeof req.to === "string") it.status = req.to;
        if (it && typeof req.order === "number") it.order = req.order;
        return { ok: true, item: it };
      }
      case "upload":
        return {
          received: 0,
          attachment: {
            name: String(req.name),
            url: "uploads/x/" + String(req.name),
            type: String(req.mime ?? ""),
            size: 1,
          },
        };
      case "people":
        return people;
      case "worker.status":
        return snapshot.worker;
      case "item.archive_done":
        return { moved: [] };
      default:
        return { ok: true };
    }
  };
  return { answer, changed: () => ({ store: "items", rev: 2, data: items }) };
}

async function wsFixtures(ctx: import("playwright").BrowserContext) {
  const usage = process.env.SMOKE_USAGE_FIXTURE === "1" ? usagePatch() : null;
  const fl = flMock();
  await ctx.routeWebSocket(/.*/, (ws) => {
    const server = ws.connectToServer();
    const toClient = (message: Record<string, unknown>) =>
      ws.send(JSON.stringify({ type: "session", message }));
    ws.onMessage((m) => {
      if (typeof m === "string" && m.includes("feedback_loop.")) {
        try {
          const v = JSON.parse(m);
          const msg = (v?.message ?? v) as Record<string, unknown>;
          const t = String(msg?.type ?? "");
          if (t.startsWith("feedback_loop.") && t.endsWith(".request")) {
            const name = t.slice("feedback_loop.".length, -".request".length);
            const payload = { requestId: msg.requestId, ...fl.answer(name, msg) };
            toClient({ type: `feedback_loop.${name}.response`, payload });
            if (
              !["snapshot", "subscribe", "people", "worker.status", "config.get"].includes(name)
            ) {
              toClient({ type: "feedback_loop.changed", payload: fl.changed() });
            }
            return;
          }
        } catch {}
      }
      server.send(m);
    });
    server.onMessage((m) => {
      if (
        typeof m === "string" &&
        (m.includes("server_info") || (usage && m.includes("provider.usage.list.response")))
      ) {
        try {
          const v = JSON.parse(m);
          let changed = false;
          const p = v?.message?.payload;
          if (p && p.status === "server_info") {
            p.features = { ...p.features, feedbackLoop: true };
            changed = true;
          }
          if (usage && usage(v)) changed = true;
          if (changed) return ws.send(JSON.stringify(v));
        } catch {}
      }
      ws.send(m);
    });
  });
}

// ── main ─────────────────────────────────────────────────────────────────────────────────────

let daemon: ChildProcess | null = null;
let web: Server | null = null;
const scratch = await mkdtemp(path.join(os.tmpdir(), "frogg-client-smoke-"));
const daemonOut: string[] = [];
let failed = false;
try {
  for (const p of [daemonPort, webPort]) {
    if (!(await portFree(p))) throw new Error(`port ${p} is in use`);
  }
  if (shots) mkdirSync(shots, { recursive: true });
  // FROGG_HOME, and a HOME of its own whose only folder is the project the walk picks.
  const froggHome = path.join(scratch, "frogg");
  const userHome = path.join(scratch, "home");
  const repo = path.join(userHome, REPO_NAME);
  mkdirSync(froggHome, { recursive: true });
  mkdirSync(repo, { recursive: true });
  makeRepo(repo);

  web = await serveDist();
  daemon = startDaemon(froggHome, userHome, daemonOut);
  await waitFor(
    "daemon",
    async () => (await fetch(`http://127.0.0.1:${daemonPort}/api/health`)).ok,
    90_000,
    daemon,
  );
  log(`daemon up on ${daemonPort}`);

  // The unclaimed daemon's pairing link, as `frogg daemon pair` would print it.
  const offer = await fetch(`http://127.0.0.1:${daemonPort}/api/setup/offer`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  if (!offer.ok) throw new Error(`pairing offer: HTTP ${offer.status}`);
  const pairUrl = String(((await offer.json()) as { url: string }).url);

  const browser = await chromium.launch({ headless: process.env.SMOKE_HEADED !== "1" });
  try {
    const url = `http://127.0.0.1:${webPort}/?daemon=127.0.0.1:${daemonPort}`;
    const title = "Smoke session";
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    if (process.env.SMOKE_THEME) {
      const choice = JSON.stringify({ id: process.env.SMOKE_THEME, overrides: {} });
      await ctx.addInitScript((c) => {
        if (!localStorage.getItem("frogg.next.theme")) localStorage.setItem("frogg.next.theme", c);
      }, choice);
      if (process.env.SMOKE_LAYOUT) {
        const layouts = JSON.stringify({ [process.env.SMOKE_THEME]: process.env.SMOKE_LAYOUT });
        await ctx.addInitScript((l) => {
          if (!localStorage.getItem("frogg.next.layouts"))
            localStorage.setItem("frogg.next.layouts", l);
        }, layouts);
      }
    }
    if (process.env.SMOKE_GROUP) {
      const prefs = JSON.stringify({ prefs: { group: process.env.SMOKE_GROUP } });
      await ctx.addInitScript((p) => {
        if (!localStorage.getItem("frogg-next:session-list"))
          localStorage.setItem("frogg-next:session-list", p);
      }, prefs);
    }
    // The Daemon page lists releases from the GitHub API; unauthenticated CI runners share its
    // rate limit and get 403s, so answer it locally.
    await ctx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
    await wsFixtures(ctx);
    const page = await ctx.newPage();
    watch(page);
    await desktop(page, url, pairUrl, userHome, title);
    // Same storage (saved host, onboarding state), phone viewport.
    const state = await ctx.storageState();
    await ctx.close();
    const phoneCtx = await browser.newContext({
      viewport: { width: 390, height: 844 },
      isMobile: true,
      hasTouch: true,
      storageState: state,
    });
    await phoneCtx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
    await wsFixtures(phoneCtx);
    const phonePage = await phoneCtx.newPage();
    watch(phonePage);
    await phone(phonePage, url, title);
    await phoneCtx.close();
  } finally {
    await browser.close();
  }
  log("passed");
} catch (error) {
  failed = true;
  console.error(`\n[smoke] FAILED at "${stepName}": ${(error as Error).message}`);
  for (const p of problems) console.error(`  ${p}`);
  if (daemonOut.length) {
    console.error("\n[smoke] daemon output (tail):");
    for (const l of daemonOut.slice(-30)) console.error(`  ${l.slice(0, 300)}`);
  }
} finally {
  stopDaemon(daemon);
  web?.close();
  await new Promise((r) => setTimeout(r, 500));
  await rm(scratch, { recursive: true, force: true }).catch(() => undefined);
}
process.exit(failed ? 1 : 0);

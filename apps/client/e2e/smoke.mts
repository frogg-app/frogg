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
import { chromium, type BrowserContext, type Page } from "playwright";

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
    // With the address: "Failed to load resource" does not name it.
    if (m.type() === "error") {
      problems.push(`[${stepName}] console.error: ${m.text()} (${m.location().url})`);
    }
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
  // A long list can leave the row below the fold of its scroller. The list re-lays out when
  // projects load, replacing the row mid-scroll once; the locator finds the new one.
  await row
    .first()
    .scrollIntoViewIfNeeded()
    .catch(() => row.first().scrollIntoViewIfNeeded());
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
    if (!(await page.getByRole("button", { name: /^Create session/ }).isEnabled())) {
      throw new Error("Create session is disabled");
    }
    // Shift+Enter and Ctrl/⌘+Enter are new lines, never a send.
    await prompt.press("End");
    await prompt.press("Shift+Enter");
    await prompt.press("ControlOrMeta+Enter");
    const typed = await prompt.inputValue();
    if (typed !== "Smoke test: say hello.\n\n") {
      throw new Error(`modified Enter should add new lines, got ${JSON.stringify(typed)}`);
    }
    if (shots) await page.screenshot({ path: path.join(shots, "new-session-newlines.png") });
    // Plain Enter creates the session.
    await prompt.press("Enter");
    await prompt.waitFor({ state: "detached", timeout: STEP_TIMEOUT });
  });

  // While the mock session streams, its updates must not rebuild the host page: every card would
  // drop back to its loading line and the page would jump.
  await step(page, "host page holds still", async () => {
    await openTool(page, "Hosts");
    const colour = page.locator('.host-detail .hl-swatches [role="radio"]').nth(2);
    await colour.waitFor({ timeout: STEP_TIMEOUT });
    const loading = page.locator(".host-detail").getByText(/^(Reading|Measuring).*…$/);
    await loading.first().waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    // A rebuild may keep the card elements and restart what is in them, so watch for the loading
    // lines themselves; they can be gone again within a frame or two.
    await page.evaluate(() => {
      const w = window as unknown as { smokeReloads: string[] };
      w.smokeReloads = [];
      new MutationObserver((changes) => {
        for (const node of changes.flatMap((c) => [...c.addedNodes])) {
          const line = /(Reading|Measuring)[^…]*…/.exec(node.textContent ?? "");
          if (line) w.smokeReloads.push(line[0]);
        }
      }).observe(document.querySelector(".host-detail")!, { childList: true, subtree: true });
    });
    const still = async (when: string) => {
      const lines = await page.evaluate(
        () => (window as unknown as { smokeReloads: string[] }).smokeReloads,
      );
      if (lines.length) throw new Error(`host page reloaded ${when}: ${lines.join(", ")}`);
    };
    // The turn's end is an update the daemon always sends; the status bar shows it arrive.
    const running = page.getByText("1 running").filter({ visible: true });
    if (!(await running.count())) throw new Error("the session finished before the check began");
    await running.first().waitFor({ state: "detached", timeout: 40_000 });
    await page.waitForTimeout(250);
    await still("when a session updated");
    await colour.click();
    await page.waitForTimeout(250);
    await still("on a colour change");
    await openTool(page, "Sessions");
  });

  await step(page, "streamed reply", async () => {
    await page.locator(".tl-reply-body").first().waitFor({ timeout: STEP_TIMEOUT });
    // The mock stream runs about ten seconds and ends with a fixed line.
    await page.getByText(STREAM_END).last().waitFor({ timeout: 40_000 });
    // The turn's reply carries Copy, and Retry once the session is idle.
    const acts = page.locator(".tl-reply-acts").last();
    await acts.locator('[aria-label="Copy reply"]').waitFor({ state: "attached" });
    await acts
      .locator('[aria-label="Retry"]')
      .waitFor({ state: "attached", timeout: STEP_TIMEOUT });
    await acts.locator('[aria-label="Fork from here"]').waitFor({ state: "attached" });
    await acts.locator('[aria-label="Clean cut"]').waitFor({ state: "attached" });
  });

  await step(page, "selection reply", async () => {
    // Selecting reply text floats Reply / Fork above it; Reply quotes the text in the composer.
    await page.locator(".tl-reply-body p").last().click({ clickCount: 3 });
    const selChip = page.locator(".sel-chip");
    await selChip.getByRole("button", { name: "Fork" }).waitFor({ timeout: STEP_TIMEOUT });
    if (shots) await page.screenshot({ path: path.join(shots, "selection-chip.png") });
    await selChip.getByRole("button", { name: "Reply" }).click();
    await selChip.waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    const box = page.locator(".chat-composer textarea").first();
    if (!(await box.inputValue()).startsWith("> ")) throw new Error("Reply did not quote");
    await page
      .locator(".chat-composer .composer-quote .cq-block")
      .waitFor({ timeout: STEP_TIMEOUT });
    await page.waitForTimeout(100);
    await page.keyboard.type("ok");
    if (!(await box.inputValue()).endsWith("\n\nok")) throw new Error("caret not below the quote");
    await box.fill("");
  });

  await step(page, "composer quotes", async () => {
    // `> ` at a line's start becomes a quote block; Enter leaves it, Shift/Ctrl+Enter adds a
    // line to it, Backspace at its start undoes it. The textarea always holds the markdown.
    const area = page.locator(".chat-composer textarea").first();
    const editor = page.locator(".chat-composer .composer-quote").first();
    const keys = page.keyboard;
    const expectText = async (want: string, what: string) => {
      const until = Date.now() + 3000;
      let got = "";
      while (Date.now() < until) {
        got = await area.inputValue();
        if (got === want) return;
        await page.waitForTimeout(30);
      }
      throw new Error(`${what}: ${JSON.stringify(got)}, wanted ${JSON.stringify(want)}`);
    };
    const sent = await page.locator(".tl-user").count();
    await area.click();
    await keys.type("a > b >c");
    if (await editor.isVisible()) throw new Error("a `>` inside a line made a quote");
    await area.fill("");
    await area.click();
    await keys.type("hi");
    await keys.press("Shift+Enter");
    await keys.type("> ");
    await editor.waitFor({ state: "visible", timeout: STEP_TIMEOUT });
    await keys.press("Backspace");
    await editor.waitFor({ state: "hidden", timeout: STEP_TIMEOUT });
    await expectText("hi\n", "Backspace at a quote's start");
    await keys.type("yo");
    await expectText("hi\nyo", "typing on after a removed quote");
    await area.fill("");
    await area.click();
    await keys.type("> one");
    await keys.press("Shift+Enter");
    await keys.type("two");
    await keys.press("Control+Enter");
    await keys.type(
      "three is a long line that has to wrap inside the quote, keeping its indent under the bar instead of running back to the left edge of the message box, whatever its width",
    );
    await keys.press("Home");
    const long = (await area.inputValue()).split("three")[1];
    await keys.press("End");
    await keys.press("Enter");
    await keys.type("My replyy");
    await keys.press("Backspace");
    await expectText(`> one\n> two\n> three${long}\n\nMy reply`, "a typed quote and reply");
    if ((await page.locator(".tl-user").count()) !== sent) throw new Error("Enter in a quote sent");
    const [top, under] = await Promise.all([
      editor.locator(".cq-line").last().boundingBox(),
      page.locator(".chat-composer .composer-hl .cq-line").last().boundingBox(),
    ]);
    if (!top || !under || Math.abs(top.y - under.y) > 1) throw new Error("layers do not line up");
    await page.waitForTimeout(400);
    if (shots) await page.screenshot({ path: path.join(shots, "composer-quote.png") });
    await keys.press("Control+z");
    await keys.press("Control+Shift+z");
    await expectText(`> one\n> two\n> three${long}\n\nMy reply`, "undo and redo");
    await keys.press("Enter");
    const quote = page.locator(".tl-user .tl-quote").last();
    await quote.waitFor({ timeout: STEP_TIMEOUT });
    if ((await quote.innerText()).includes(">")) throw new Error("sent quote shows its marker");
    await expectText("", "after sending");
    await keys.type("x");
    await expectText("x", "typing right after sending");
    await area.fill("");
    await area.click();
    await keys.type("> gone");
    await editor.waitFor({ state: "visible", timeout: STEP_TIMEOUT });
    await keys.press("Control+a");
    await keys.press("Backspace");
    await expectText("", "select all and delete");
    await page.waitForTimeout(600);
    if (shots) await page.screenshot({ path: path.join(shots, "sent-quote.png") });
  });

  await step(page, "display toggles", async () => {
    // Every grouping honours the Host and Provider chips, on one host too.
    await page.getByRole("button", { name: "Display options" }).first().click();
    const menu = page.locator(".display-pop").filter({ visible: true });
    const row = page.locator(".srow2").first();
    for (const [group, name, cls] of [
      ["Attention", "Host", ".sl-host"],
      ["Project", "Host", ".sl-host"],
      ["Attention", "Provider", ".sl-prov"],
    ]) {
      await menu.getByText(group, { exact: true }).first().click();
      const part = row.locator(cls);
      const before = await part.count();
      for (const want of [before ? 0 : 1, before]) {
        await menu.getByText(name, { exact: true }).last().click();
        await part.waitFor({ state: want ? "attached" : "detached", timeout: STEP_TIMEOUT });
        if (want && shots) {
          await page.screenshot({ path: path.join(shots, `toggle-${group}-${name}.png`) });
        }
      }
    }
    await menu.getByText("Project", { exact: true }).first().click();
    await page.keyboard.press("Escape");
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
    await page.getByText(STREAM_END).last().waitFor({ timeout: STEP_TIMEOUT });
  });

  await step(page, "long command output", async () => {
    // A host may send only the start of long output: opening the call must show all of it.
    const box = page.locator(".chat-composer textarea").first();
    await box.fill("!seq -f 'line %g' 1 900");
    await box.press("Enter");
    const call = page.locator(".tool-row").filter({ hasText: "seq -f" });
    await call.first().waitFor({ timeout: STEP_TIMEOUT });
    await page.reload();
    await openTool(page, "Sessions");
    await (await sessionRow(page, title)).click();
    await call.first().click();
    await page
      .locator(".tool-body")
      .filter({ hasText: "line 900" })
      .waitFor({ state: "attached", timeout: STEP_TIMEOUT });
    await page.locator(".tool-rest").waitFor({ state: "detached", timeout: STEP_TIMEOUT });
  });

  await step(page, "popout window", async () => {
    // The row menu pops the session into its own window, which shows only its chat.
    await (await sessionRow(page, title)).click({ button: "right" });
    const [win] = await Promise.all([
      page.context().waitForEvent("page"),
      page.getByText("Open in new window", { exact: true }).click(),
    ]);
    watch(win);
    await win.getByText(STREAM_END).last().waitFor({ timeout: STEP_TIMEOUT });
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

  await step(page, "settings updates tab", async () => {
    const tab = page.locator(".set-tabs-seg").getByText("Updates", { exact: true });
    await tab.filter({ visible: true }).first().click();
    await page.locator('[data-set-row="Check all hosts"]').waitFor({ timeout: STEP_TIMEOUT });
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

/** Archives `title` from its row menu: the row leaves the list and the menu still works. */
async function archive(page: Page, url: string, title: string) {
  await step(page, "archive from row menu", async () => {
    await page.goto(url);
    await page.mouse.move(900, 700);
    // A fresh locator, not `sessionRow`: the list re-lays out once projects load, replacing the row.
    await page.locator(".srow2").filter({ hasText: title }).first().click({ button: "right" });
    await page.getByText("Archive session…", { exact: true }).click();
    await page
      .locator(".sheet-actions")
      .getByRole("button", { name: "Archive", exact: true })
      .click();
    await page
      .locator(".srow2")
      .filter({ hasText: title })
      .first()
      .waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    await page
      .locator(".menu.pop")
      .filter({ visible: true })
      .first()
      .waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    // The list's menus still open afterwards (the pointer leaves the rail first).
    await page.mouse.move(900, 700);
    await page.locator(".slist-scope").first().click();
    await page.getByText("Manage projects…", { exact: true }).waitFor({ timeout: STEP_TIMEOUT });
  });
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
    await page.getByText(STREAM_END).last().waitFor({ timeout: STEP_TIMEOUT });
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
 * a 5-hour and a weekly window (the dev daemon has no real plan to read). Everything else passes
 * through untouched.
 */
async function usageFixture(ctx: BrowserContext) {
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
  await ctx.routeWebSocket(/.*/, (ws) => {
    const server = ws.connectToServer();
    server.onMessage((m) => {
      if (typeof m === "string" && m.includes("provider.usage.list.response")) {
        try {
          const v = JSON.parse(m);
          if (patch(v)) return ws.send(JSON.stringify(v));
        } catch {}
      }
      ws.send(m);
    });
  });
}

/**
 * Answers GitHub locally. The Daemon page lists releases from its API, whose rate limit CI runners
 * share (403), and the app reads its changelog at boot (a 503 there failed a release).
 */
async function offlineGithub(ctx: BrowserContext) {
  await ctx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
  await ctx.route("https://raw.githubusercontent.com/**", (r) =>
    r.fulfill({ contentType: "text/plain", body: "# Frogg Next changelog\n" }),
  );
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
    await offlineGithub(ctx);
    if (process.env.SMOKE_USAGE_FIXTURE === "1") await usageFixture(ctx);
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
    await offlineGithub(phoneCtx);
    if (process.env.SMOKE_USAGE_FIXTURE === "1") await usageFixture(phoneCtx);
    const phonePage = await phoneCtx.newPage();
    watch(phonePage);
    await phone(phonePage, url, title);
    await phoneCtx.close();
    // Last, since it removes the session: archive it from the row's context menu (#219).
    const archCtx = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      storageState: state,
    });
    await offlineGithub(archCtx);
    const archPage = await archCtx.newPage();
    watch(archPage);
    await archive(archPage, url, title);
    await archCtx.close();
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

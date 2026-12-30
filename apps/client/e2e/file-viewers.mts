// Media in the Files viewer (Rust client), end to end against a throwaway dev daemon
// (scratch FROGG_HOME) under the shell's CSP: every file in SMOKE_MEDIA opens in its viewer; video
// and sound play from the middle, a PDF zooms and scrolls. Files named `broken*` must say they
// can't be shown. Derived from path-links.mts; never touches the user's daemons.
//
//   (cd apps/client/ui && trunk build)
//   SMOKE_MEDIA=/tmp/samples SMOKE_SHOTS=/tmp/viewers node --import tsx apps/client/e2e/file-viewers.mts
//
// MP4, MOV, AAC and MP3 need a browser with those codecs: Playwright's Chromium has none, so point
// SMOKE_CHROMIUM at Chrome (`npx @puppeteer/browsers install chrome@stable`).
// SMOKE_DAEMON_BIN: an installed bundle's frogg-daemond to run (still on scratch state) instead of
// this checkout's daemon.
import { spawn, execFileSync, type ChildProcess } from "node:child_process";
import {
  copyFileSync,
  createReadStream,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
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
const daemonBin = process.env.SMOKE_DAEMON_BIN;
const samples = process.env.SMOKE_MEDIA ? path.resolve(process.env.SMOKE_MEDIA) : null;
if (!samples) throw new Error("SMOKE_MEDIA: a folder of files to open");
const names = readdirSync(samples).sort();
const shots = process.env.SMOKE_SHOTS ? path.resolve(process.env.SMOKE_SHOTS) : null;
// The user's daemons: never dial them, whatever the environment says.
const FORBIDDEN = new Set([9999, 9969]);
const STEP_TIMEOUT = 10_000;
const REPO_NAME = "smoke-repo";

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
  ".mjs": "text/javascript",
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

function bundled(bin: string): [string, string[]] {
  const dir = path.resolve(path.dirname(bin), "..");
  const worker = "daemon/packages/server/dist/server/server/daemon-worker.js";
  return [
    bin,
    ["--supervise", "--node", path.join(dir, "node/bin/node"), "--worker", path.join(dir, worker)],
  ];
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
  const [cmd, args] = daemonBin
    ? bundled(daemonBin)
    : [
        process.execPath,
        ["--import", "tsx", "packages/server/scripts/supervisor-entrypoint.ts", "--dev"],
      ];
  const child = spawn(cmd, args, {
    cwd: daemonBin ? home : daemonRoot,
    env,
    stdio: ["ignore", "pipe", "pipe"],
    detached: true,
  });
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

// -- the walk ─────────────────────────────────────────────────────────────────────────────────

const problems: string[] = [];
let stepName = "load";

function watch(page: Page) {
  page.on("console", (m) => {
    // The init script below, kept out of the scriptless View frame.
    if (m.text().startsWith("Blocked script execution in 'about:srcdoc")) return;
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
  // Named shots only (see shot()), and what a failed step saw.
  try {
    await body();
  } catch (error) {
    await shot(page, "failed").catch(() => undefined);
    throw error;
  }
  // A panic poisons the WASM instance; stop at the step that caused it.
  if (problems.length) throw new Error(`errors during "${name}"`);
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

async function shot(page: Page, name: string) {
  if (!shots) return;
  await page.waitForTimeout(350);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
  log(`shot ${name}`);
}

async function desktop(page: Page, url: string, pairUrl: string, home: string) {
  await step(page, "boot", async () => {
    await page.goto(url);
    await page.locator(".ob-title, .rail").first().waitFor({ timeout: STEP_TIMEOUT });
  });
  await step(page, "onboarding", async () => {
    await page.getByText("Welcome to Frogg").waitFor({ timeout: STEP_TIMEOUT });
    await page.locator(".ob-choice").filter({ hasText: "Expert" }).click();
    await page.getByRole("button", { name: "Continue" }).click();
    await page.locator(".ob-choice").first().click();
    await page.getByRole("button", { name: "Continue" }).click();
  });
  await step(page, "pair", async () => {
    await page.getByRole("button", { name: "Pair with a code or link" }).click();
    const input = page.getByPlaceholder(/:\/\/pair/).first();
    await input.fill(pairUrl);
    await page.getByRole("button", { name: "Add and authorize", exact: true }).click();
    await input.waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    await page.locator(".ob-state.ok").first().waitFor({ timeout: STEP_TIMEOUT });
    await page.getByRole("button", { name: "Skip setup" }).click();
    await page.locator(".ob-title").waitFor({ state: "detached", timeout: STEP_TIMEOUT });
  });
  const node = (name: string) =>
    page.locator(".pn-node-name").getByText(name, { exact: true }).filter({ visible: true });
  const body = page.locator(".pn-viewer-body").filter({ visible: true });
  const openFolder = async () => {
    // The phone's tab bar keeps Files under More.
    const more = page.getByText("More", { exact: true }).filter({ visible: true });
    const files = page.locator('[aria-label="Files"]').filter({ visible: true });
    await more.or(files).first().waitFor({ timeout: STEP_TIMEOUT });
    if (await files.count()) {
      await openTool(page, "Files");
    } else {
      await more.click();
      await page.getByText("Files", { exact: true }).filter({ visible: true }).first().click();
    }
    await page.getByLabel("Go to folder").filter({ visible: true }).click();
    const field = page.locator(".pn-path-input");
    await field.fill(path.join(home, REPO_NAME));
    await field.press("Enter");
    await node(names[0]).waitFor({ timeout: STEP_TIMEOUT });
  };
  await step(page, "folder", openFolder);
  for (const name of names) {
    await step(page, name, async () => {
      await node(name).click();
      const ext = path.extname(name).slice(1);
      if (name.startsWith("broken")) {
        await body.getByText("can't be shown here").waitFor({ timeout: STEP_TIMEOUT });
      } else if (/^(mp4|mov|webm|mp3|wav|flac|ogg|m4a)$/.test(ext)) {
        const media = body.locator("video, audio");
        await media.waitFor({ timeout: STEP_TIMEOUT });
        const at = await media.evaluate(async (m: HTMLMediaElement) => {
          m.muted = true;
          await m.play();
          m.currentTime = m.duration / 2;
          // A large file seeks slowly without a GPU.
          for (let i = 0; i < 50 && m.currentTime < m.duration / 2 + 0.3; i++) {
            await new Promise((r) => setTimeout(r, 100));
          }
          m.pause();
          return { time: m.currentTime, duration: m.duration };
        });
        log(JSON.stringify(at));
        if (at.time <= at.duration / 2) throw new Error("did not play from the middle");
      } else if (ext === "pdf") {
        await body.locator(".pn-pdf-page canvas").first().waitFor({ timeout: STEP_TIMEOUT });
        await body.locator(".pn-pdf-text span").first().waitFor({ timeout: STEP_TIMEOUT });
        await shot(page, "pdf-top");
        await body.getByLabel("Zoom in").click();
        await body.getByText("125%").waitFor({ timeout: STEP_TIMEOUT });
        await body.locator(".pn-pdf-pages").evaluate((e) => e.scrollTo(0, e.scrollHeight));
        await body.locator(".pn-pdf-page:last-child canvas").waitFor({ timeout: STEP_TIMEOUT });
        await body.getByText(/^(\d+) \/ \1$/).waitFor({ timeout: STEP_TIMEOUT });
      } else if (/^(ttf|otf|woff2?)$/.test(ext)) {
        await body.locator(".pn-font").waitFor({ timeout: STEP_TIMEOUT });
      } else {
        const wide = () =>
          body.locator(".pn-image").evaluate((e) => {
            const i = e.querySelector("img");
            return i?.naturalWidth || e.querySelector("canvas")?.width || 0;
          });
        await waitFor("picture", async () => (await wide()) > 100, STEP_TIMEOUT);
      }
      await shot(page, name);
    });
  }
  await step(page, "phone", async () => {
    // Resized with the app closed: a live shrink to phone width panics in the rail (#248).
    const here = page.url();
    await page.goto("about:blank");
    await page.setViewportSize({ width: 390, height: 844 });
    for (const name of names.filter((n) => /\.(pdf|mp4)$/.test(n) && !n.startsWith("broken"))) {
      await page.goto(here);
      await openFolder();
      await node(name).click();
      await body.locator("canvas, video").first().waitFor({ timeout: STEP_TIMEOUT });
      await shot(page, `phone-${name}`);
    }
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
  for (const n of names) copyFileSync(path.join(samples, n), path.join(repo, n));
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

  const browser = await chromium.launch({
    headless: process.env.SMOKE_HEADED !== "1",
    // SMOKE_CHROMIUM: a Chromium binary when Playwright's own build is not downloaded.
    executablePath: process.env.SMOKE_CHROMIUM || undefined,
  });
  try {
    const url = `http://127.0.0.1:${webPort}/?daemon=127.0.0.1:${daemonPort}`;
    const ctx = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      permissions: ["clipboard-read", "clipboard-write"],
    });
    await ctx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
    // The Material theme, whatever the default becomes.
    await ctx.addInitScript(() => {
      if (location.protocol === "about:" || self.origin === "null") return; // no storage there
      if (!localStorage.getItem("frogg.next.theme"))
        localStorage.setItem("frogg.next.theme", JSON.stringify({ id: "material", overrides: {} }));
    });
    const page = await ctx.newPage();
    watch(page);
    await desktop(page, url, pairUrl, userHome);
  } finally {
    await browser.close();
  }
  log("passed");
} catch (error) {
  failed = true;
  console.error(`\n[file-viewers] FAILED at "${stepName}": ${(error as Error).message}`);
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

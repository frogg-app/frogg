// Renders the background-service UI (daemon.service.*) against a real dev daemon: the host-page
// call-out, its dismissed state, and the host settings section not installed / installing /
// failed / installed. A fake CLI stands in for `frogg daemon install-service`, so nothing touches
// the real systemd user manager. Derived from smoke.mts (same daemon/web helpers).
//
//   (cd apps/client/ui && trunk build)
//   SMOKE_DAEMON_PORT=6871 SMOKE_WEB_PORT=6872 SMOKE_SHOTS=/tmp/client-service-renders \
//     node --import tsx apps/client/e2e/service-renders.mts
//
// --- smoke.mts header follows ---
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
import { spawn, type ChildProcess } from "node:child_process";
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
const FORBIDDEN = new Set([9999, 9969, 7811]);
const STEP_TIMEOUT = 20_000;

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
    ...EXTRA_ENV,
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

async function desktop(page: Page, url: string, pairUrl: string, _home: string, _title: string) {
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
}

// ── service renders ──────────────────────────────────────────────────────────────────────────

const scratch = await mkdtemp(path.join(os.tmpdir(), "frogg-client-service-"));
const froggHome = path.join(scratch, "frogg");
const userHome = path.join(scratch, "home");
const configHome = path.join(userHome, ".config");
const modeFile = path.join(scratch, "fake-mode");
const fakeCli = path.join(scratch, "fake-frogg");
const UNIT_VERSION = 2;

function brandField(field: string, fallback: string): string {
  try {
    const file = path.join(daemonRoot, ".generated/branding/brand.json");
    return String(JSON.parse(readFileSync(file, "utf8"))[field] ?? fallback);
  } catch {
    return fallback;
  }
}
const serviceName = brandField("serviceName", "frogg-daemon");
const brandId = brandField("id", "frogg");

// Never calls systemctl: "ok" writes a current unit + supervisor into the scratch XDG dir.
writeFileSync(
  fakeCli,
  `#!/bin/sh
case "$2" in
  stop) exit 0 ;;
  install-service)
    sleep 5
    if [ "$(cat '${modeFile}')" = ok ]; then
      d='${configHome}/systemd/user'; mkdir -p "$d"
      printf '# ${brandId}-unit-version: ${UNIT_VERSION}\\n[Unit]\\n' > "$d/${serviceName}.service"
      printf '[Unit]\\n' > "$d/${serviceName}-supervisor.service"
      echo '{"action":"installed","message":"Frogg will start when you log in (${serviceName})."}'
    else
      echo '{"error":{"code":"SERVICE_INSTALL_FAILED","message":"systemctl --user enable ${serviceName} exited with 1"}}'
      exit 1
    fi ;;
esac
`,
  { mode: 0o755 },
);
writeFileSync(modeFile, "fail");
const EXTRA_ENV: Record<string, string> = {
  XDG_CONFIG_HOME: configHome,
  FROGG_CLI: fakeCli,
  [`${brandPrefix()}_CLI`]: fakeCli,
};

let daemon: ChildProcess | null = null;
let web: Server | null = null;
const daemonOut: string[] = [];
let failed = false;

async function shot(page: Page, name: string, el?: string) {
  if (!shots) return;
  await page.waitForTimeout(400);
  const file = path.join(shots, `${name}.png`);
  const section = page.locator(".set-section").filter({ hasText: "Background service" });
  if (name.startsWith("settings") && (await section.count())) {
    await section.first().scrollIntoViewIfNeeded();
    await page.waitForTimeout(200);
  }
  if (el) {
    await page.locator(el).first().screenshot({ path: file });
  } else {
    await page.screenshot({ path: file });
  }
  log(`  -> ${file}`);
}

async function openSettingsOverview(page: Page) {
  await openTool(page, "Settings");
  await page.locator(".set-nav-item").filter({ hasText: "Overview & connections" }).first().click();
  await page.getByText("Background service").first().waitFor({ timeout: STEP_TIMEOUT });
}

try {
  for (const p of [daemonPort, webPort]) {
    if (!(await portFree(p))) throw new Error(`port ${p} is in use`);
  }
  if (shots) mkdirSync(shots, { recursive: true });
  mkdirSync(froggHome, { recursive: true });
  mkdirSync(configHome, { recursive: true });
  web = await serveDist();
  daemon = startDaemon(froggHome, userHome, daemonOut);
  await waitFor(
    "daemon",
    async () => (await fetch(`http://127.0.0.1:${daemonPort}/api/health`)).ok,
    90_000,
    daemon,
  );
  log(`daemon up on ${daemonPort}`);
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
    const ctx = await browser.newContext({ viewport: { width: 1280, height: 820 } });
    await ctx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
    const page = await ctx.newPage();
    watch(page);
    await desktop(page, url, pairUrl, userHome, "unused");

    await step(page, "host page call-out", async () => {
      await openTool(page, "Hosts");
      const hint = page.locator('[data-service-hint="suggest"]');
      await hint.waitFor({ timeout: STEP_TIMEOUT });
      await shot(page, "banner-not-installed");
      await shot(page, "banner-not-installed-crop", '[data-service-hint="suggest"]');
    });

    await step(page, "dismiss", async () => {
      await page.getByRole("button", { name: "Not now" }).click();
      await page
        .locator("[data-service-hint]")
        .waitFor({ state: "detached", timeout: STEP_TIMEOUT });
      await shot(page, "banner-dismissed");
    });

    await step(page, "dismissal persists across reload", async () => {
      await page.reload();
      await openTool(page, "Hosts");
      await page.waitForTimeout(2500);
      if (await page.locator("[data-service-hint]").count()) throw new Error("call-out came back");
    });

    await step(page, "settings not installed", async () => {
      await openSettingsOverview(page);
      await page
        .getByRole("button", { name: "Install", exact: true })
        .waitFor({ timeout: STEP_TIMEOUT });
      await shot(page, "settings-not-installed");
      await shot(
        page,
        "settings-not-installed-crop",
        '.set-section:has-text("Background service")',
      );
    });

    await step(page, "settings installing", async () => {
      await page.getByRole("button", { name: "Install", exact: true }).click();
      await page.locator('.svc-pill[data-tint="cyan2"]').waitFor({ timeout: STEP_TIMEOUT });
      await shot(page, "settings-installing");
      await shot(page, "settings-installing-crop", '.set-section:has-text("Background service")');
    });

    await step(page, "settings error", async () => {
      await page.locator(".svc-err").waitFor({ timeout: 30_000 });
      await shot(page, "settings-error");
      await shot(page, "settings-error-crop", '.set-section:has-text("Background service")');
    });

    await step(page, "settings installed", async () => {
      writeFileSync(modeFile, "ok");
      await page.getByRole("button", { name: "Retry", exact: true }).click();
      await page.locator('.svc-pill[data-tint="mint"]').waitFor({ timeout: 30_000 });
      await shot(page, "settings-installed");
      await shot(page, "settings-installed-crop", '.set-section:has-text("Background service")');
    });
    await ctx.close();
  } finally {
    await browser.close();
  }
  log("passed");
} catch (error) {
  failed = true;
  console.error(`\n[renders] FAILED at "${stepName}": ${(error as Error).message}`);
  for (const p of problems) console.error(`  ${p}`);
  for (const l of daemonOut.slice(-30)) console.error(`  ${l.slice(0, 300)}`);
} finally {
  stopDaemon(daemon);
  web?.close();
  await new Promise((r) => setTimeout(r, 500));
  await rm(scratch, { recursive: true, force: true }).catch(() => undefined);
}
process.exit(failed ? 1 : 0);

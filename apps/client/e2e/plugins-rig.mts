// What a plugin walk needs: the Rust daemon built from this checkout on a scratch FROGG_HOME, a
// signed plugin repository, a web server for the client bundle, and a paired browser context.
// Never touches the user's daemons.
import { spawn, type ChildProcess } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Browser, type BrowserContext, type Page } from "playwright";
import {
  startFixtureRepo,
  type FixtureRepo,
} from "../../../packages/server/src/server/plugins/test-fixtures.js";

export const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const T = 15_000;

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
  ".svg": "image/svg+xml",
};

export async function until(what: string, probe: () => Promise<boolean>, child?: ChildProcess) {
  const end = Date.now() + 30_000;
  while (Date.now() < end) {
    if (child && child.exitCode !== null) throw new Error(`${what}: exited ${child.exitCode}`);
    if (await probe().catch(() => false)) return;
    await new Promise((r) => setTimeout(r, 100));
  }
  throw new Error(`${what}: timed out`);
}

export interface Host {
  port: number;
  /** The daemon's FROGG_HOME. */
  home: string;
  pairUrl: string;
  output: string[];
  stop(): Promise<void>;
}

/** Starts a daemon of its own on `port`, with its own home. */
export async function startHost(
  scratch: string,
  port: number,
  webPort: number,
  extra: NodeJS.ProcessEnv = {},
): Promise<Host> {
  if ([9999, 9969].includes(port)) throw new Error("reserved port");
  const dir = path.join(scratch, `host-${port}`);
  const home = path.join(dir, "frogg");
  mkdirSync(home, { recursive: true });
  mkdirSync(path.join(dir, "home"));
  writeFileSync(
    path.join(home, "config.json"),
    JSON.stringify({
      version: 1,
      daemon: { cors: { allowedOrigins: [`http://127.0.0.1:${webPort}`] } },
    }),
  );
  const env: NodeJS.ProcessEnv = { ...process.env, HOME: path.join(dir, "home") };
  for (const k of Object.keys(env)) if (k.startsWith("FROGG_")) delete env[k];
  Object.assign(env, {
    FROGG_HOME: home,
    FROGG_LISTEN: `127.0.0.1:${port}`,
    FROGG_RELAY_ENABLED: "0",
    FROGG_WEB_UI_ENABLED: "false",
    FROGG_VOICE: "false",
    ...extra,
  });
  const output: string[] = [];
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
    { cwd: dir, env, stdio: ["ignore", "pipe", "pipe"], detached: true },
  );
  for (const s of [child.stdout, child.stderr]) s?.on("data", (b) => output.push(String(b)));
  const stop = async () => {
    if (!child.pid || child.exitCode !== null) return;
    const gone = new Promise((r) => child.once("exit", r));
    process.kill(-child.pid, "SIGTERM");
    const kill = setTimeout(() => process.kill(-child.pid!, "SIGKILL"), 8_000);
    await gone;
    clearTimeout(kill);
  };
  try {
    const base = `http://127.0.0.1:${port}`;
    await until("daemon", async () => (await fetch(`${base}/api/health`)).ok, child);
    const offer = await fetch(`${base}/api/setup/offer`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    const pairUrl = ((await offer.json()) as { url: string }).url;
    return { port, home, pairUrl, output, stop };
  } catch (e) {
    await stop();
    throw new Error(output.join("").slice(-3000), { cause: e });
  }
}

/** First run in a fresh context: pairs with `host` and skips the setup. */
export async function pairFirst(page: Page, url: string, host: Host) {
  await page.goto(url);
  await page.getByText("Welcome to Frogg").waitFor({ timeout: 30_000 });
  await page.locator(".ob-choice").filter({ hasText: "Expert" }).click();
  await page.getByRole("button", { name: "Continue" }).click();
  await page.locator(".ob-choice").first().click();
  await page.getByRole("button", { name: "Continue" }).click();
  await page.getByRole("button", { name: "Pair with a code or link" }).click();
  const input = page.getByPlaceholder(/:\/\/pair/).first();
  await input.fill(host.pairUrl);
  await page.getByRole("button", { name: "Add and authorize", exact: true }).click();
  await input.waitFor({ state: "detached", timeout: T });
  await page.locator(".ob-state.ok").first().waitFor({ timeout: T });
  await page.getByRole("button", { name: "Skip setup" }).click();
  await page.locator(".ob-title").waitFor({ state: "detached", timeout: T });
}

/** The rail or the sidebar on desktop; the tool menu behind More on a phone. */
export async function openPlugins(page: Page) {
  const sidebar = page.locator(".snav-row").filter({ hasText: "More" });
  await page.locator('.tab, [aria-label="Plugins"]').first().or(sidebar).waitFor({ timeout: T });
  if (await sidebar.count()) {
    await sidebar.click();
    await page.locator(".snav-row").filter({ hasText: "Plugins" }).click();
    await page.locator(".pl").waitFor({ timeout: T });
    return;
  }
  const more = page.locator(".tab").filter({ hasText: "More" });
  if (await more.count()) {
    await more.click();
    await page.locator(".tm-row").filter({ hasText: "Plugins" }).click();
  } else {
    // The rail's items move while the host's features come in, so a click can miss.
    await until("Plugins tool", async () => {
      await page.locator('[aria-label="Plugins"]').filter({ visible: true }).first().click();
      return await page
        .locator(".pl")
        .waitFor({ timeout: 1000 })
        .then(() => true);
    });
  }
  await page.locator(".pl").waitFor({ timeout: T });
}

export const card = (page: Page, name: string) =>
  page.locator(".pl-card").filter({ hasText: name });
export const seg = (page: Page, label: string | RegExp) =>
  page.locator(".pl .seg-opt").filter({ hasText: label }).first();
export const button = (page: Page, name: string | RegExp) =>
  page.locator(".pl").getByRole("button", { name }).first();
export const dialog = (page: Page) => page.locator(".pn-confirm");

/** What the web server sends: a build, and optionally another page or a CSP with it. */
export interface Served {
  dist: string;
  html?: string;
  csp?: string;
}

export interface Rig {
  /** Changes what the web server sends from the next request on. */
  serve(what: Partial<Served>): void;
  url: string;
  host: Host;
  repo: FixtureRepo;
  scratch: string;
  browser: Browser;
  context(
    phone?: boolean,
    state?: Awaited<ReturnType<BrowserContext["storageState"]>>,
  ): Promise<BrowserContext>;
  addHost(port: number, extra?: NodeJS.ProcessEnv): Promise<Host>;
}

/** Runs `walk` against a fresh rig, cleans up whatever happens, and exits the process. */
export async function run(
  opts: { daemonPort: number; webPort: number; dist?: string; hostEnv?: NodeJS.ProcessEnv },
  walk: (rig: Rig) => Promise<void>,
) {
  if ([9999, 9969].includes(opts.webPort)) throw new Error("reserved port");
  const own = { dist: path.resolve(opts.dist ?? path.join(root, "apps/client/ui/dist")) };
  let served: Served = own;
  const web = createServer((req, res) => {
    const { dist, html, csp } = served;
    let file = path.join(dist, decodeURIComponent(new URL(req.url ?? "/", "http://x").pathname));
    if (!file.startsWith(dist) || !existsSync(file) || statSync(file).isDirectory())
      file = path.join(dist, "index.html");
    const isPage = path.basename(file) === "index.html";
    res.writeHead(200, {
      "content-type": MIME[path.extname(file)] ?? "application/octet-stream",
      ...(isPage && csp ? { "content-security-policy": csp } : {}),
    });
    res.end(isPage && html ? html : readFileSync(file));
  });
  const scratch = await mkdtemp(path.join(os.tmpdir(), "frogg-plugins-"));
  const hosts: Host[] = [];
  const repo = await startFixtureRepo();
  let browser: Browser | null = null;
  let failed = false;
  try {
    await new Promise<void>((r) => web.listen(opts.webPort, "127.0.0.1", r));
    const addHost = async (port: number, extra?: NodeJS.ProcessEnv) => {
      const h = await startHost(scratch, port, opts.webPort, extra);
      hosts.push(h);
      return h;
    };
    const host = await addHost(opts.daemonPort, opts.hostEnv);
    browser = await chromium.launch();
    const b = browser;
    await walk({
      url: `http://127.0.0.1:${opts.webPort}/?daemon=127.0.0.1:${opts.daemonPort}`,
      host,
      repo,
      scratch,
      browser: b,
      addHost,
      serve: (what) => (served = { ...own, ...what }),
      context: async (phone, storageState) => {
        const ctx = await b.newContext({
          viewport: phone ? { width: 390, height: 844 } : { width: 1440, height: 900 },
          ...(phone ? { hasTouch: true, isMobile: true } : {}),
          storageState,
        });
        ctx.setDefaultTimeout(10_000);
        return ctx;
      },
    });
  } catch (err) {
    failed = true;
    console.error(err);
    const page = browser?.contexts().at(-1)?.pages().at(-1);
    const file = path.join(os.tmpdir(), `frogg-plugins-failed-${opts.webPort}.png`);
    await page?.screenshot({ path: file }).catch(() => undefined);
    console.error(`screenshot: ${file}`);
    for (const h of hosts) console.error(h.output.join("").split("\n").slice(-15).join("\n"));
  } finally {
    await browser?.close();
    await Promise.all(hosts.map((h) => h.stop()));
    web.close();
    await repo.close();
    await rm(scratch, { recursive: true, force: true });
  }
  process.exit(failed ? 1 : 0);
}

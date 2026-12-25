// File paths in replies (Rust client), end to end against a throwaway dev daemon (mock provider,
// scratch FROGG_HOME): a reply's paths open in the Files tool at their line, by shortened name,
// outside the checkout and as a folder; a missing one says so. HTML, markdown and SVG open on
// their View tab, HTML with its linked files and nothing it could run. Derived from mention-renders.mts;
// never touches the user's daemons.
//
//   (cd apps/client/ui && trunk build)
//   SMOKE_SHOTS=/tmp/path-links node --import tsx apps/client/e2e/path-links.mts
//
// SMOKE_DAEMON_BIN: an installed bundle's frogg-daemond to run (still on scratch state) instead of
// this checkout's daemon. SMOKE_SITE: a folder with an index.html to screenshot as well.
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
const daemonBin = process.env.SMOKE_DAEMON_BIN;
const site = process.env.SMOKE_SITE;
const shots = process.env.SMOKE_SHOTS ? path.resolve(process.env.SMOKE_SHOTS) : null;
// The user's daemons: never dial them, whatever the environment says.
const FORBIDDEN = new Set([9999, 9969]);
const STEP_TIMEOUT = 20_000;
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

/** A page with links of every kind, and files it may not have. */
function makeSite(repo: string) {
  const svg = (fill: string) =>
    `<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40"><circle cx="20" cy="20" r="18" fill="${fill}"/></svg>`;
  const files: Record<string, string> = {
    "secret.svg": svg("red"),
    "site/.hidden.svg": svg("red"),
    "site/logo.svg": svg("#94b4e8"),
    "site/img/a.svg": svg("teal"),
    "site/img/two words.svg": svg("orange"),
    "site/css/page.css": `@import "more.css";\n#box { height: 60px; background: url(../img/a.svg); }`,
    "site/css/more.css": "h1 { color: rgb(12, 34, 56); }",
    "site/index.html": `<!doctype html>
<link rel="stylesheet" href="css/page.css">
<h1>Hello page</h1>
<p><a href="#end">Down</a> <a href="https://example.com/" target="_top">Website</a> <a href="other.html" target="_top">Other page</a></p>
<img id="a" src="img/a.svg"> <img id="b" src="./img/two%20words.svg">
<img id="up" src="../secret.svg" alt="outside"> <img id="secret" src=".hidden.svg" alt="hidden"> <img id="gone" src="img/gone.png" alt="gone">
<div id="box"></div><p id="script">off</p>
<script>document.getElementById("script").textContent = "on"; parent.postMessage("x", "*");</script>
<div style="height: 1500px"></div><p id="end">The end</p><div style="height: 900px"></div>
`,
  };
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(repo, name)), { recursive: true });
    writeFileSync(path.join(repo, name), text);
  }
}

function makeRepo(dir: string) {
  const git = (...a: string[]) => execFileSync("git", a, { cwd: dir, stdio: "ignore" });
  git("init", "-b", "main");
  git("config", "user.email", "smoke@frogg.test");
  git("config", "user.name", "Frogg Smoke");
  git("config", "commit.gpgsign", "false");
  writeFileSync(
    path.join(dir, "README.md"),
    "# smoke\n\n![logo](site/logo.svg)\n\nSee [the code](src/deep/example.rs).\n",
  );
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

async function shot(page: Page, name: string) {
  if (!shots) return;
  await page.waitForTimeout(350);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
  log(`shot ${name}`);
}

async function newSession(page: Page, home: string, title: string, prompt: string, first: boolean) {
  await openTool(page, "Sessions");
  await page.locator('[aria-label="New session"]').first().click();
  const input = page.locator(".ns-prompt-in");
  await input.waitFor({ timeout: STEP_TIMEOUT });
  if (first) {
    await page.getByRole("button", { name: "Choose folder" }).first().click();
    const filter = page.getByPlaceholder("Filter, or type a path");
    await filter.fill(home);
    await filter.press("Enter");
    await page.locator(".dir-row").filter({ hasText: REPO_NAME }).first().click();
    await page.getByRole("button", { name: `Select ${REPO_NAME}` }).click();
    await page.locator(".fb").waitFor({ state: "detached", timeout: STEP_TIMEOUT });
    // The first session runs in the project folder itself, so the project has a root workspace.
    await page.getByText("Local", { exact: true }).first().click();
  } else {
    // The rest get worktrees: workspaces of their own.
    await page.getByText("Worktree", { exact: true }).first().click();
  }
  await chip(page, "Agent", "Mock Load Test");
  await chip(page, "Model", "Ten second stream");
  await input.fill(prompt);
  await page.locator(".ns-title").fill(title);
  await page.getByRole("button", { name: /^Create session/ }).click();
  await input.waitFor({ state: "detached", timeout: STEP_TIMEOUT });
  await page.locator(".tl-reply-body").first().waitFor({ timeout: STEP_TIMEOUT });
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
  const replyPath = (text: string) => page.locator(".fr-md-path").filter({ hasText: text }).last();
  const title = page.locator(".pn-viewer-title").filter({ visible: true });
  const back = async () => {
    await openTool(page, "Sessions");
    await (await sessionRow(page, "Paths")).click();
    await replyPath("outside").waitFor({ timeout: STEP_TIMEOUT });
  };
  await step(page, "reply with paths", async () => {
    const outside = path.join(path.dirname(home), "outside");
    await newSession(
      page,
      home,
      "Paths",
      `Emit settled assistant image markdown: ![x](shot.png) Edited \`src/deep/example.rs:120\` and \`example.rs\`, notes in \`${outside}/\`, log \`${outside}/run.log\`, gone \`src/missing.rs\`, branch \`origin/main\`, run \`npm test\`, page \`site/index.html\`, line \`site/index.html:3\`, logo \`site/logo.svg\`${site ? `, site \`${site}/index.html\`` : ""}, see [the readme](README.md)`,
      true,
    );
    await replyPath("outside").waitFor({ timeout: STEP_TIMEOUT });
    const found = await page.locator(".tl-reply-body .fr-md-path").allInnerTexts();
    log(`paths: ${JSON.stringify(found)}`);
    const want = site ? 10 : 9;
    if (found.length !== want) throw new Error(`expected ${want} paths, got ${found.length}`);
    await shot(page, "1-reply");
  });
  await step(page, "file at a line", async () => {
    await replyPath("example.rs:120").click();
    const row = page.locator(".fr-code-line.at");
    await row.waitFor({ timeout: STEP_TIMEOUT });
    const text = await row.innerText();
    if (!text.includes("line_120")) throw new Error(`marked ${text}`);
    const seen = await row.evaluate((el) => {
      const r = el.getBoundingClientRect();
      const b = el.closest(".pn-viewer-body")!.getBoundingClientRect();
      return r.top >= b.top && r.bottom <= b.bottom;
    });
    if (!seen) throw new Error("line 120 is off screen");
    await shot(page, "2-file-line");
    await back();
  });
  for (const [label, want] of [
    [/^example\.rs$/, "example.rs"],
    [/run\.log$/, "run.log"],
    [/the readme/, "README.md"],
  ] as const) {
    await step(page, `open ${want}`, async () => {
      await page.locator(".fr-md-path").filter({ hasText: label }).last().click();
      await title.filter({ hasText: want }).waitFor({ timeout: STEP_TIMEOUT });
      await page
        .locator(".pn-viewer-body .fr-code-line, .pn-md h1")
        .first()
        .waitFor({ timeout: STEP_TIMEOUT });
      await back();
    });
  }
  const link = (text: RegExp) => page.locator(".fr-md-path").filter({ hasText: text }).last();
  const frame = page.frameLocator("iframe.pn-html");
  const tab = (name: string) => page.locator(".pn-viewer-head").getByRole("tab", { name });
  const tabIs = async (name: string) => {
    await page
      .locator(".pn-viewer-head .seg-opt.on")
      .filter({ hasText: name })
      .waitFor({ timeout: STEP_TIMEOUT });
  };
  await step(page, "html opens on View", async () => {
    await link(/site\/index\.html$/).click();
    await frame.locator("h1").waitFor({ timeout: STEP_TIMEOUT });
    const tabs = await page.locator(".pn-viewer-head .seg-opt").allInnerTexts();
    if (tabs.join() !== "View,Source,Edit") throw new Error(`tabs: ${tabs.join()}`);
    await tabIs("View");
    const sandbox = await page.locator("iframe.pn-html").getAttribute("sandbox");
    if (!sandbox || /allow-(scripts|same-origin|top)/.test(sandbox)) {
      throw new Error(`sandbox: ${sandbox}`);
    }
    // Pictures by plain, encoded and stylesheet links; the font CSS and the script-made text.
    const seen = await frame.locator("body").evaluate(async (body) => {
      const imgs = [...body.querySelectorAll("img")];
      await Promise.allSettled(imgs.map((i) => i.decode()));
      return {
        widths: imgs.map((i) => `${i.id}:${i.naturalWidth}`).join(),
        color: getComputedStyle(body.querySelector("h1")!).color,
        box: getComputedStyle(body.querySelector("#box")!).backgroundImage.slice(0, 26),
        script: body.querySelector("#script")!.textContent,
        origin: self.origin,
      };
    });
    log(JSON.stringify(seen));
    if (seen.widths !== "a:40,b:40,up:0,secret:0,gone:0") throw new Error("pictures");
    if (seen.color !== "rgb(12, 34, 56)") throw new Error("linked stylesheet");
    if (!seen.box.startsWith('url("data:image/svg+xml')) throw new Error("stylesheet picture");
    if (seen.script !== "off" || seen.origin !== "null") throw new Error("not contained");
    await page.getByText("Linked files not shown: 3").waitFor({ timeout: STEP_TIMEOUT });
    await shot(page, "7-html-view");
  });
  await step(page, "links in a page", async () => {
    const at = page.url();
    await frame.getByText("Down").click();
    await page.waitForTimeout(300);
    const y = await frame.locator("#end").evaluate((e) => e.getBoundingClientRect().top);
    if (y > 700) throw new Error(`anchor did not scroll: ${y}`);
    const popup = page.waitForEvent("popup", { timeout: STEP_TIMEOUT });
    await frame.getByText("Website").click();
    const opened = await popup;
    if (!opened.url().startsWith("https://example.com/")) throw new Error(`popup ${opened.url()}`);
    if (await opened.evaluate(() => window.opener !== null)) throw new Error("popup has an opener");
    await opened.close();
    await frame.getByText("Other page").click();
    if (page.url() !== at || (await frame.locator("h1").count()) !== 1) {
      throw new Error("a link navigated");
    }
  });
  await step(page, "source, edit, view the draft", async () => {
    await tab("Source").click();
    await page.locator(".pn-viewer-body .fr-code-line").first().waitFor({ timeout: STEP_TIMEOUT });
    await shot(page, "8-html-source");
    await tab("Edit").click();
    const editor = page.locator(".pn-editor");
    const text = await editor.inputValue();
    await editor.fill(text.replace("Hello page", "Draft page"));
    await shot(page, "9-html-edit");
    await tab("View").click();
    await frame.locator("h1", { hasText: "Draft page" }).waitFor({ timeout: STEP_TIMEOUT });
    await tab("Edit").click();
    await editor.fill(text);
    await tab("Source").click();
    await back();
  });
  await step(page, "html at a line, then again without", async () => {
    await link(/site\/index\.html:3$/).click();
    await page.locator(".fr-code-line.at").waitFor({ timeout: STEP_TIMEOUT });
    await tabIs("Source");
    await back();
    await link(/site\/index\.html$/).click();
    await tabIs("View");
    await back();
  });
  await step(page, "svg and markdown", async () => {
    await link(/logo\.svg$/).click();
    await page.locator(".pn-image img").waitFor({ timeout: STEP_TIMEOUT });
    await tabIs("View");
    await shot(page, "10-svg-view");
    await tab("Source").click();
    await page.locator(".pn-viewer-body .fr-code-line").first().waitFor({ timeout: STEP_TIMEOUT });
    await back();
    await link(/the readme/).click();
    await page.locator(".pn-md img").first().waitFor({ timeout: STEP_TIMEOUT });
    await tabIs("View");
    await shot(page, "11-markdown-view");
    await page.locator(".pn-md .fr-md-path").click();
    await title.filter({ hasText: "example.rs" }).waitFor({ timeout: STEP_TIMEOUT });
    await tabIs("Source");
    await back();
  });
  if (site) {
    await step(page, "given site", async () => {
      await link(new RegExp(`${path.basename(site)}/index\\.html$`)).click();
      await frame.locator("body").waitFor({ timeout: STEP_TIMEOUT });
      const bad = await frame.locator("body").evaluate(async (body) => {
        const imgs = [...body.querySelectorAll("img")];
        await Promise.allSettled(imgs.map((i) => i.decode()));
        return `${imgs.filter((i) => !i.naturalWidth).length} of ${imgs.length} pictures missing`;
      });
      log(bad);
      await shot(page, "12-site-view");
      await tab("Source").click();
      await shot(page, "13-site-source");
      await tab("Edit").click();
      await shot(page, "14-site-edit");
      await tab("Source").click();
      await back();
    });
  }
  await step(page, "missing file", async () => {
    await replyPath("missing.rs").click();
    await page.getByText(/Nothing at .*missing\.rs/).waitFor({ timeout: STEP_TIMEOUT });
    await shot(page, "3-missing");
  });
  await step(page, "folder", async () => {
    await page
      .locator(".fr-md-path")
      .filter({ hasText: /outside\/$/ })
      .last()
      .click();
    await page
      .locator(".pn-node-name")
      .filter({ hasText: "run.log" })
      .waitFor({ timeout: STEP_TIMEOUT });
    await shot(page, "4-folder");
    await back();
  });
  await step(page, "phone", async () => {
    // Resized with the app closed: a live shrink to phone width panics in the rail (#248).
    const here = page.url();
    await page.goto("about:blank");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(here);
    // A phone boots into the open session, or its list.
    const row = page.locator(".srow2").filter({ hasText: "Paths" }).filter({ visible: true });
    await replyPath("example.rs:120").or(row.first()).first().waitFor({ timeout: STEP_TIMEOUT });
    if (await row.count()) await row.first().click();
    await replyPath("example.rs:120").waitFor({ timeout: STEP_TIMEOUT });
    await shot(page, "5-phone-reply");
    await replyPath("example.rs:120").click();
    await page.locator(".fr-code-line.at").waitFor({ timeout: STEP_TIMEOUT });
    await shot(page, "6-phone-file");
    await page.goto(here);
    await link(/site\/index\.html$/)
      .or(row.first())
      .first()
      .waitFor({ timeout: STEP_TIMEOUT });
    if (await row.count()) await row.first().click();
    await link(/site\/index\.html$/).click();
    await frame.locator("h1").waitFor({ timeout: STEP_TIMEOUT });
    await shot(page, "15-phone-html");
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
  mkdirSync(path.join(repo, "src/deep"), { recursive: true });
  const source = Array.from({ length: 200 }, (_, n) => `fn line_${n + 1}() {}`);
  writeFileSync(path.join(repo, "src/deep/example.rs"), source.join("\n"));
  makeSite(repo);
  makeRepo(repo);
  mkdirSync(path.join(scratch, "outside"));
  writeFileSync(path.join(scratch, "outside/run.log"), "ok\n");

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
    await ctx.route("https://example.com/**", (r) => r.fulfill({ body: "example" }));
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
  console.error(`\n[path-links] FAILED at "${stepName}": ${(error as Error).message}`);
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

// Renders the Discord bubbles of the Rust client against a throwaway dev daemon (mock provider,
// scratch FROGG_HOME): a relayed reply with an image, a button pick, a new post, and the plain
// fallback for a relayed message without items. The frogg-discord plugin is not run: the walk
// stamps `sender.relayItems` (what the daemon copies from `onBehalfOf.items`) onto marked prompts
// as they reach the page. Derived from mention-renders.mts; never touches the user's daemons.
//
//   (cd apps/client/ui && trunk build)
//   SMOKE_DAEMON_PORT=6883 SMOKE_WEB_PORT=6884 SMOKE_SHOTS=/tmp/discord-renders \
//     node --import tsx apps/client/e2e/discord-renders.mts
// SMOKE_CHROMIUM optionally points at a Chromium binary.
import { spawn, execFileSync, type ChildProcess } from "node:child_process";
import {
  copyFileSync,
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

// -- the walk ─────────────────────────────────────────────────────────────────────────────────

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
  // Named shots only (see shot()).
  await body();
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

const IMAGE = "discord-shot.png";

/** What the plugin sends for each marked prompt (`onBehalfOf.items`). */
function relayItems(marker: string, repo: string): unknown[] | null {
  const base = { channelName: "frogg-app", guildId: "1460000000000000000", author: "ST3V3" };
  switch (marker) {
    case "DCREPLY":
      return [
        {
          ...base,
          kind: "reply",
          id: "1582761725332033626",
          threadId: "1582761393948459020",
          threadTitle: "Editing the Discord plugin",
          time: "2026-12-16T14:10:00Z",
          text: "Is the discord plugin able to detect messages that came from the plugin and adjust the styling? Eg there's extra metadata here that could be displayed better, at least for the front end for the user",
          images: [path.join(repo, IMAGE)],
        },
      ];
    case "DCPICK":
      return [
        {
          ...base,
          kind: "answer",
          id: "1582761725332039999",
          threadId: "1582761393948459020",
          time: "2026-12-16T14:12:00Z",
          question: "Yes, the app can tell, and it's doable",
          picked: "Mockup first",
        },
      ];
    case "DCPOST":
      return [
        {
          ...base,
          kind: "post",
          id: "1582761393948459020",
          threadId: "1582761393948459020",
          time: "2026-12-16T14:02:00Z",
          text: "The sidebar loses its scroll position when I switch projects.",
        },
        {
          ...base,
          author: "paz",
          kind: "reply",
          id: "1582761393948459555",
          threadId: "1582761393948459020",
          threadTitle: "Sidebar scroll",
          time: "2026-12-16T14:03:00Z",
          text: "Same on Windows.",
        },
      ];
    default:
      return null;
  }
}

/** What a plugin's `view` becomes: the plugin itself, then a person it speaks for. */
function pluginSender() {
  // A stand-in icon; PLUGIN_ICON shows a real one.
  const svg =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="24" height="24" rx="6" fill="#4a90e2"/></svg>';
  return {
    principalId: "plugin:fx.proto:7",
    displayName: "Ann",
    clientKey: "plugins",
    source: "plugin",
    plugin: {
      id: "fx.proto",
      name: "Proto",
      icon:
        process.env.PLUGIN_ICON ??
        `data:image/svg+xml;base64,${Buffer.from(svg).toString("base64")}`,
    },
    relayItems: [
      {
        kind: "message",
        label: "In",
        title: "Thornwood",
        text: "Make the river wider",
        files: ["notes.txt"],
        time: "2026-12-16T14:02:00Z",
      },
      {
        kind: "answer",
        label: "Approved the plan",
        title: "Thornwood",
        question: "I'll widen the river by half.",
        picked: "Approve",
        time: "2026-12-16T14:03:00Z",
      },
    ],
  };
}

/** Stamps a relayed sender (and its items) on every user_message whose text holds a marker. */
function stamp(value: unknown, repo: string): void {
  if (Array.isArray(value)) return value.forEach((v) => stamp(v, repo));
  if (!value || typeof value !== "object") return;
  const o = value as Record<string, unknown>;
  if (o.type === "user_message" && typeof o.text === "string") {
    const marker = /DC[A-Z]+/.exec(o.text)?.[0];
    if (marker === "DCPLUGIN") {
      o.sender = pluginSender();
    } else if (marker) {
      const items = relayItems(marker, repo);
      o.sender = {
        principalId: "discord:42",
        displayName: "ST3V3",
        clientKey: "bridge",
        clientType: "cli",
        source: "discord",
        ...(items ? { relayItems: items } : {}),
      };
    }
  }
  for (const v of Object.values(o)) stamp(v, repo);
}

async function bubble(page: Page, name: string, selector: string) {
  const el = page.locator(selector).last();
  await el.waitFor({ timeout: STEP_TIMEOUT });
  await el.scrollIntoViewIfNeeded();
  await page.waitForTimeout(800);
  if (!shots) return;
  await el.screenshot({ path: path.join(shots, `${name}.png`) });
  log(`shot ${name}`);
}

async function desktop(page: Page, url: string, pairUrl: string, home: string) {
  const repo = path.join(home, REPO_NAME);
  await page.routeWebSocket(/.*/, (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((m) => server.send(m));
    server.onMessage((m) => {
      if (typeof m !== "string" || !m.includes("DC")) return ws.send(m);
      try {
        const v = JSON.parse(m);
        stamp(v, repo);
        ws.send(JSON.stringify(v));
      } catch {
        ws.send(m);
      }
    });
  });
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
  await step(page, "reply with image", async () => {
    await newSession(
      page,
      home,
      "Discord reply",
      "DCREPLY New messages in your #frogg-app thread(s).",
      true,
    );
    await page
      .locator(".tl-dc .tl-user-img-wrap .fr-md-pic.loaded")
      .last()
      .waitFor({ timeout: STEP_TIMEOUT });
    await bubble(page, "1-discord-reply-with-image", ".tl-dc");
  });
  await step(page, "button pick", async () => {
    await newSession(
      page,
      home,
      "Discord pick",
      "DCPICK [answer to ask 1 in thread 2] ST3V3 picked 1",
      false,
    );
    await bubble(page, "2-discord-button-pick", ".tl-dc:has(.tl-dc-pick)");
  });
  await step(page, "post", async () => {
    await newSession(
      page,
      home,
      "Discord post",
      "DCPOST [post 1582761393948459020] ST3V3 14:02 UTC",
      false,
    );
    await page.locator(".tl-dc").nth(1).waitFor({ timeout: STEP_TIMEOUT });
    await page.waitForTimeout(500);
    const both = page.locator(".tl-dc").first();
    await both.scrollIntoViewIfNeeded();
    if (shots) {
      const a = await page.locator(".tl-dc").first().boundingBox();
      const b = await page.locator(".tl-dc").nth(1).boundingBox();
      if (a && b) {
        await page.screenshot({
          path: path.join(shots, "3-discord-post-two-items.png"),
          clip: {
            x: a.x - 8,
            y: a.y - 8,
            width: Math.max(a.width, b.width) + 16,
            height: b.y + b.height - a.y + 16,
          },
        });
        log("shot 3-discord-post-two-items");
      }
    }
  });
  await step(page, "plugin", async () => {
    await newSession(
      page,
      home,
      "Plugin message",
      "DCPLUGIN Ann: wider (SITE: for the agent)",
      false,
    );
    await page.locator(".tl-dc").nth(1).waitFor({ timeout: STEP_TIMEOUT });
    if (await page.locator(".tl-dc").filter({ hasText: "for the agent" }).count())
      throw new Error("the agent's text is shown");
    await page.getByText("Ann", { exact: true }).first().waitFor();
    await page.waitForTimeout(500);
    if (shots) await page.screenshot({ path: path.join(shots, "5-plugin.png") });
  });
  await step(page, "fallback", async () => {
    await newSession(
      page,
      home,
      "Discord fallback",
      "DCPLAIN [reply 1 in thread 2] st3v3 14:10 UTC:\n  No items on this one",
      false,
    );
    await page
      .locator(".tl-user")
      .filter({ hasText: "No items on this one" })
      .first()
      .waitFor({ timeout: STEP_TIMEOUT });
    if ((await page.locator(".tl-dc").count()) !== 0)
      throw new Error("fallback drew a Discord bubble");
    await bubble(page, "4-discord-fallback-no-items", ".tl-msg:has(.tl-user)");
  });
}

let daemon: ChildProcess | null = null;
let web: Server | null = null;
const scratch = await mkdtemp(path.join(os.tmpdir(), "frogg-client-discord-"));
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
  copyFileSync(path.join(root, "apps/client/e2e/discord-shot.png"), path.join(repo, IMAGE));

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
  console.error(`\n[discord-renders] FAILED at "${stepName}": ${(error as Error).message}`);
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

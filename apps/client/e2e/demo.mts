// Long-running LAN demo of the Rust client's WASM UI: a throwaway mock daemon with a few
// projects and sessions, and the built UI served so any device on the network lands straight in
// the app (no onboarding, already paired), on any theme and layout:
//
//   http://<host>:<web>/?theme=claude-light&layout=focus
//
// Run it detached; it keeps the daemon and the web server up until stopped:
//
//   (cd apps/client/ui && trunk build) && cp -r apps/client/ui/dist <dir>/dist
//   systemd-run --user --unit=frogg-themes-demo -p WorkingDirectory=$PWD \
//     env DEMO_HOST=192.168.1.17 DEMO_DIST=<dir>/dist node --import tsx apps/client/e2e/demo.mts
//
// Env: DEMO_HOST (address other devices use; required), DEMO_DIST (built UI, default
// apps/client/ui/dist), DEMO_WEB_PORT (7417), DEMO_DAEMON_PORT (7418), DEMO_DIR (scratch state,
// default ~/.cache/frogg-themes-demo; wiped on start). Never uses the user's daemon ports.
//
// How visitors skip pairing: after seeding, the runner saves the seeding browser's localStorage
// (saved host and credentials, onboarding done) and every page load copies it into the visitor's
// storage once per seed. The daemon is a disposable dev daemon, so sharing that credential is fine.
import { spawn, execFileSync, type ChildProcess } from "node:child_process";
import {
  createReadStream,
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Page } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const host = process.env.DEMO_HOST;
if (!host) throw new Error("DEMO_HOST (the LAN address) is required");
const dist = path.resolve(process.env.DEMO_DIST ?? path.join(root, "apps/client/ui/dist"));
const webPort = Number(process.env.DEMO_WEB_PORT ?? 7417);
const daemonPort = Number(process.env.DEMO_DAEMON_PORT ?? 7418);
const dir = path.resolve(
  process.env.DEMO_DIR ?? path.join(os.homedir(), ".cache/frogg-themes-demo"),
);
if ([9999, 9969].includes(webPort) || [9999, 9969].includes(daemonPort)) {
  throw new Error("reserved port");
}
const log = (m: string) => console.log(`[demo] ${m}`);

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

// ── state ────────────────────────────────────────────────────────────────────────────────────
rmSync(dir, { recursive: true, force: true });
const froggHome = path.join(dir, "frogg");
const userHome = path.join(dir, "home");
const seedFile = path.join(dir, "seed.json");
mkdirSync(froggHome, { recursive: true });

const PROJECTS: Record<string, Record<string, string>> = {
  frogg: {
    "README.md": "# frogg\n\nAgents in every terminal.\n",
    "src/views/sessions/mod.rs":
      "pub fn rows(sessions: &[Session]) -> Vec<Row> {\n    let mut rows = sessions.to_vec();\n    rows.sort_by_key(|s| std::cmp::Reverse(s.last_activity));\n    rows.truncate(MAX_ROWS);\n    rows\n}\n",
  },
  website: {
    "README.md": "# website\n\nDocs and landing pages.\n",
    "docs/themes.md": "# Themes\n\nPick a theme in Settings.\n",
  },
  "daemon-rs": {
    "README.md": "# daemon-rs\n\nThe Rust daemon.\n",
    "src/auth.rs": "pub fn refresh(token: &Token) -> Result<Token> {\n    todo!()\n}\n",
  },
};

function makeRepo(name: string, files: Record<string, string>) {
  const repo = path.join(userHome, name);
  for (const [f, body] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(repo, f)), { recursive: true });
    writeFileSync(path.join(repo, f), body);
  }
  const git = (...a: string[]) => execFileSync("git", a, { cwd: repo, stdio: "ignore" });
  git("init", "-b", "main");
  git("config", "user.email", "demo@frogg.test");
  git("config", "user.name", "Frogg Demo");
  git("config", "commit.gpgsign", "false");
  git("add", ".");
  git("commit", "-m", "init");
}
for (const [name, files] of Object.entries(PROJECTS)) makeRepo(name, files);

// ── daemon ───────────────────────────────────────────────────────────────────────────────────
function brandPrefix(): string {
  try {
    const f = path.join(root, ".generated/branding/brand.json");
    return String(JSON.parse(readFileSync(f, "utf8")).envPrefix ?? "FROGG");
  } catch {
    return "FROGG";
  }
}

function startDaemon(): ChildProcess {
  const env: NodeJS.ProcessEnv = { ...process.env, HOME: userHome };
  for (const k of Object.keys(env)) if (k.startsWith("FROGG_")) delete env[k];
  Object.assign(env, {
    FROGG_HOME: froggHome,
    FROGG_LISTEN: `0.0.0.0:${daemonPort}`,
    FROGG_SERVER_ID: "srv_themes_demo",
    FROGG_RELAY_ENABLED: "0",
    FROGG_CORS_ORIGINS: "*",
    FROGG_WEB_UI_ENABLED: "false",
    FROGG_NODE_INSPECT: "0",
    FROGG_NODE_ENV: "development",
    FROGG_LOG_FORMAT: "json",
    FROGG_VOICE: "false",
  });
  const prefix = brandPrefix();
  if (prefix !== "FROGG") {
    for (const [k, v] of Object.entries(env)) {
      if (k.startsWith("FROGG_")) env[`${prefix}_${k.slice("FROGG_".length)}`] = v;
    }
  }
  const child = spawn(
    process.execPath,
    ["--import", "tsx", "packages/server/scripts/supervisor-entrypoint.ts", "--dev"],
    { cwd: root, env, stdio: ["ignore", "ignore", "inherit"] },
  );
  child.on("exit", (c) => {
    log(`daemon exited (${c})`);
    process.exit(1);
  });
  return child;
}

async function waitFor(what: string, probe: () => Promise<boolean>, ms: number) {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    if (await probe().catch(() => false)) return;
    await new Promise((r) => setTimeout(r, 300));
  }
  throw new Error(`${what}: timed out`);
}

// ── web ──────────────────────────────────────────────────────────────────────────────────────
/** index.html with the seed copied into storage before the app boots (once per seed id). */
function indexHtml(): string {
  const html = readFileSync(path.join(dist, "index.html"), "utf8");
  if (!existsSync(seedFile)) return html.replace("<head>", `<head>${USAGE_SHIM}`);
  const stored = readFileSync(seedFile, "utf8");
  const script = `<script>(function(){try{var s=${stored};if(localStorage.getItem("frogg.demo.seed")!==s.id){for(var k in s.store){localStorage.setItem(k,s.store[k]);}localStorage.setItem("frogg.demo.seed",s.id);}}catch(e){}})();</script>`;
  return html.replace("<head>", `<head>${script}${USAGE_SHIM}`);
}

/**
 * Fixed plan limits for the usage meter (as SMOKE_USAGE_FIXTURE in the smoke): the mock provider
 * reports none, so every visitor's socket rewrites `provider.usage.list.response` frames to add a
 * 5-hour, a weekly and a weekly-Opus window. Reset times are relative to page load.
 */
const USAGE_SHIM = `<script>(function(){
var at=function(h){return new Date(Date.now()+h*3600000).toISOString();};
var mock=function(){return {providerId:"mock",displayName:"Mock Load Test",status:"available",planLabel:"Max",accountEmail:"demo@frogg.test",
windows:[{id:"five_hour",label:"Session",usedPct:74,remainingPct:26,resetsAt:at(2.3)},{id:"weekly",label:"Weekly",usedPct:38,remainingPct:62,resetsAt:at(77)},{id:"weekly_opus",label:"Weekly · Opus",usedPct:93,remainingPct:7,resetsAt:at(77)}],
balances:[],details:[],sourceLabel:"Demo fixture",fetchedAt:new Date().toISOString()};};
var patch=function(o){if(!o||typeof o!=="object")return false;if(o.type==="provider.usage.list.response"&&o.payload&&typeof o.payload==="object"){o.payload.providers=(o.payload.providers||[]).filter(function(p){return p.providerId!=="mock";}).concat([mock()]);return true;}for(var k in o){if(patch(o[k]))return true;}return false;};
var fix=function(e){if(typeof e.data!=="string"||e.data.indexOf("provider.usage.list.response")<0)return e;try{var v=JSON.parse(e.data);if(patch(v))return new MessageEvent("message",{data:JSON.stringify(v),origin:e.origin});}catch(_){}return e;};
var W=window.WebSocket;function D(u,p){var ws=p===undefined?new W(u):new W(u,p);var add=ws.addEventListener.bind(ws);
ws.addEventListener=function(t,f,o){if(t==="message"&&typeof f==="function"){var g=function(e){return f.call(ws,fix(e));};return add(t,g,o);}return add(t,f,o);};
var h=null;add("message",function(e){if(h)h.call(ws,fix(e));});Object.defineProperty(ws,"onmessage",{get:function(){return h;},set:function(f){h=f;}});return ws;}
D.prototype=W.prototype;D.CONNECTING=0;D.OPEN=1;D.CLOSING=2;D.CLOSED=3;window.WebSocket=D;})();</script>`;

const web = createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://x");
  let file = path.join(dist, decodeURIComponent(url.pathname));
  if (!file.startsWith(dist)) file = dist;
  if (!existsSync(file) || statSync(file).isDirectory()) file = path.join(dist, "index.html");
  if (file.endsWith("index.html")) {
    res.writeHead(200, { "content-type": MIME[".html"], "cache-control": "no-store" });
    res.end(indexHtml());
    return;
  }
  res.writeHead(200, { "content-type": MIME[path.extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(res);
});

// ── seeding ──────────────────────────────────────────────────────────────────────────────────
const SESSIONS: { project: string; title: string; model: string; prompt: string }[] = [
  {
    project: "frogg",
    title: "Fix sidebar reorder on open",
    model: "Ten second stream",
    prompt:
      "Opening a session in the sidebar moves it to the top of the list. It should stay where it is unless a new message arrives.",
  },
  {
    project: "frogg",
    title: "Theme contract v2",
    model: "One minute stream",
    prompt: "Draft the layout registry and the slot coverage test for theme contract v2.",
  },
  {
    project: "frogg",
    title: "Android share target",
    model: "E2E fast stream",
    prompt: "Accept text shared from other Android apps and start a session with it.",
  },
  {
    project: "website",
    title: "Docs: themes page",
    model: "Bursty stream",
    prompt: "Write the themes page: picking a theme, layouts, and contributing one from a plugin.",
  },
  {
    project: "website",
    title: "Fix broken links",
    model: "E2E fast stream",
    prompt: "The link checker reports 14 broken links under /docs. Fix them.",
  },
  {
    project: "daemon-rs",
    title: "Provider auth refresh",
    model: "Ten second stream",
    prompt: "Refresh provider OAuth tokens before they expire instead of failing the turn.",
  },
  {
    project: "daemon-rs",
    title: "Rust daemon: relay keepalive",
    model: "Thirty minute stream",
    prompt: "The relay drops idle connections after 60s. Add a keepalive ping.",
  },
];

async function chip(page: Page, title: string, option: string) {
  await page.locator(`.ns-chip-sel[title="${title}"] [aria-haspopup="listbox"]`).first().click();
  // The model picker lists its first models; "More models" shows the rest.
  await page.getByRole("option").first().waitFor({ timeout: 30_000 });
  const more = page.locator(".model-menu .model-more");
  if (!(await page.getByRole("option", { name: option }).count()) && (await more.count())) {
    await more.first().click();
  }
  await page.getByRole("option", { name: option }).first().click();
}

async function seed(pairUrl: string) {
  const browser = await chromium.launch();
  try {
    const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 } });
    const page = await ctx.newPage();
    const T = 30_000;
    await page.goto(`http://${host}:${webPort}/?daemon=${host}:${daemonPort}`);
    await page.getByText("Welcome to Frogg").waitFor({ timeout: T });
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

    for (const s of SESSIONS) {
      await page.locator('[aria-label="New session"]').first().click();
      const prompt = page.locator(".ns-prompt-in");
      await prompt.waitFor({ timeout: T });
      {
        // The folder browser picks the project whether or not it is known yet.
        await page.getByRole("button", { name: "Choose folder" }).first().click();
        const filter = page.getByPlaceholder("Filter, or type a path");
        await filter.fill(userHome);
        await filter.press("Enter");
        await page.locator(".dir-row").filter({ hasText: s.project }).first().click();
        await page.getByRole("button", { name: `Select ${s.project}` }).click();
        await page.locator(".fb").waitFor({ state: "detached", timeout: T });
      }
      await chip(page, "Agent", "Mock Load Test");
      await chip(page, "Model", s.model);
      await prompt.fill(s.prompt);
      await page.locator(".ns-title").fill(s.title);
      await page.getByRole("button", { name: /^Create session/ }).click();
      await prompt.waitFor({ state: "detached", timeout: T });
      log(`session: ${s.project} / ${s.title}`);
      await page.waitForTimeout(1500);
    }
    // Let the short streams finish so most sessions read as done.
    await page.waitForTimeout(20_000);
    const store = (await page.evaluate(() => {
      const out: Record<string, string> = {};
      for (let i = 0; i < localStorage.length; i++) {
        const k = localStorage.key(i)!;
        out[k] = localStorage.getItem(k)!;
      }
      return out;
    })) as Record<string, string>;
    // Visitors pick their own theme and layout (Settings, or ?theme= / ?layout=).
    delete store["frogg.next.theme"];
    delete store["frogg.next.layout"];
    delete store["frogg.next.layouts"];
    writeFileSync(seedFile, JSON.stringify({ id: String(Date.now()), store }));
    log(`seeded ${Object.keys(store).length} storage keys`);
  } catch (e) {
    const shot = path.join(dir, "seed-failed.png");
    for (const p of browser.contexts().flatMap((c) => c.pages())) {
      await p.screenshot({ path: shot }).catch(() => {});
    }
    log(`seed failure screenshot: ${shot}`);
    throw e;
  } finally {
    await browser.close();
  }
}

// ── main ─────────────────────────────────────────────────────────────────────────────────────
await new Promise<void>((r) => web.listen(webPort, "0.0.0.0", () => r()));
log(`web on 0.0.0.0:${webPort} (${dist})`);
const daemon = startDaemon();
await waitFor(
  "daemon",
  async () => (await fetch(`http://127.0.0.1:${daemonPort}/api/health`)).ok,
  90_000,
);
log(`daemon on 0.0.0.0:${daemonPort}`);
const offer = await fetch(`http://${host}:${daemonPort}/api/setup/offer`, {
  method: "POST",
  headers: { "content-type": "application/json" },
  body: "{}",
});
if (!offer.ok) throw new Error(`pairing offer: HTTP ${offer.status}`);
const pairUrl = String(((await offer.json()) as { url: string }).url);
try {
  await seed(pairUrl);
} catch (e) {
  log(`seeding failed: ${(e as Error).message}`);
}
log(`ready: http://${host}:${webPort}/`);
const stop = () => {
  daemon.kill("SIGTERM");
  process.exit(0);
};
process.on("SIGTERM", stop);
process.on("SIGINT", stop);

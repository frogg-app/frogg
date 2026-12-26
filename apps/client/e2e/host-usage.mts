// The host page's usage, advice and limits against the Rust daemon in a scratch home, headless.
// First the daemon's own report on this machine; then a made-up busy host, put in place of the
// real report on the socket, so every kind of row and advice is drawn. Nothing on the machine is
// changed: the fix is answered here and never reaches the daemon.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/host-usage.mts
//
// Env: SMOKE_DIST, SMOKE_DAEMON_BIN, SMOKE_DAEMON_PORT (6881), SMOKE_WEB_PORT (6882),
// SMOKE_SHOTS (default: the scratch folder, kept).
import { spawn, type ChildProcess } from "node:child_process";
import { createReadStream, existsSync, mkdirSync } from "node:fs";
import { mkdtemp } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type BrowserContext, type Page } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dist = path.resolve(process.env.SMOKE_DIST ?? path.join(root, "apps/client/ui/dist"));
const bin = path.resolve(
  process.env.SMOKE_DAEMON_BIN ?? path.join(root, "apps/daemon-rs/target/debug/frogg-daemond"),
);
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6881);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6882);
const TIMEOUT = 30_000;
const scratch = await mkdtemp(path.join(os.tmpdir(), "frogg-host-usage-"));
const shots = path.resolve(process.env.SMOKE_SHOTS ?? scratch);
mkdirSync(shots, { recursive: true });
const userHome = path.join(scratch, "home");
mkdirSync(userHome);

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};
const web = createServer((req, res) => {
  const name = new URL(req.url ?? "/", "http://x").pathname;
  const wanted = path.join(dist, path.normalize(name));
  const file = path.extname(wanted) && existsSync(wanted) ? wanted : path.join(dist, "index.html");
  res.writeHead(200, { "content-type": MIME[path.extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(res);
});
await new Promise<void>((done, fail) => {
  web.once("error", fail);
  web.listen(webPort, "127.0.0.1", () => done());
});

const env: NodeJS.ProcessEnv = { ...process.env, HOME: userHome };
for (const k of Object.keys(env)) if (/^(FROGG|CLAUDE)/.test(k)) delete env[k];
Object.assign(env, {
  FROGG_HOME: path.join(scratch, "frogg"),
  FROGG_LISTEN: `127.0.0.1:${daemonPort}`,
  FROGG_HOSTNAME: "demo-host",
  FROGG_RELAY_ENABLED: "0",
  FROGG_CORS_ORIGINS: "*",
  FROGG_VOICE: "false",
});
for (const [k, v] of Object.entries(env)) {
  if (k.startsWith("FROGG_")) env[`FROGG_NEXT_${k.slice("FROGG_".length)}`] = v;
}
const out: string[] = [];
const worker = ["--node", process.execPath, "--worker", path.join(scratch, "worker.js")];
const daemon: ChildProcess = spawn(bin, ["--supervise", "--no-worker", ...worker], {
  cwd: scratch,
  env,
  stdio: ["ignore", "pipe", "pipe"],
});
for (const o of [daemon.stdout, daemon.stderr]) o?.on("data", (b: Buffer) => out.push(`${b}`));

const GIB = 1024 ** 3;
const agent = (id: string, title: string, provider: string, load: number[], shared = false) => ({
  kind: "agent",
  agentId: id,
  title,
  provider,
  sharedWith: shared ? ["Write the changelog"] : [],
  cpuPercent: load[0],
  memoryBytes: load[1] * GIB,
  processCount: load[2],
  compilerCount: load[3],
  browserCount: load[4],
});
const plain = (kind: string, cpu: number, gib: number, processes: number) => ({
  ...agent("", "", "", [cpu, gib, processes, 0, 0]),
  kind,
  agentId: null,
  title: null,
  provider: null,
});
const copy = (label: string) => ({ kind: "copy", label, text: "example" });
const BUSY = {
  sampledAt: new Date().toISOString(),
  windowSeconds: 5,
  unavailable: null,
  swap: { totalBytes: 4 * GIB, usedBytes: 3.1 * GIB },
  rows: [
    agent("a1", "Port the settings page and check every theme", "claude", [51, 9.4, 38, 5, 0]),
    agent("a2", "Screenshot the onboarding flow", "claude", [31.4, 4.2, 96, 0, 8]),
    agent("a3", "Fix the flaky upload test", "codex", [4.1, 1.1, 12, 1, 0], true),
    {
      ...agent("a4", "Plan the release", "opencode", []),
      cpuPercent: null,
      memoryBytes: null,
      processCount: null,
      compilerCount: null,
      browserCount: null,
    },
    plain("daemon", 0.6, 0.3, 4),
    plain("other", 6.2, 2.7, 143),
  ],
  advisories: [
    {
      id: "memory",
      severity: "critical",
      title: "This host is almost out of memory",
      detail:
        "1.1 of 26.4 GiB is available. Swap: 3.1 of 4.0 GiB used. When memory runs out the system kills programs, agents among them. The command adds an 8 GiB swap file (not for Btrfs or ZFS).",
      actions: [copy("Copy command to add swap")],
    },
    {
      id: "headless-browsers",
      severity: "warning",
      title: "Agents are running 8 browsers",
      detail:
        "Together they use 31% of this host's CPU. There is no GPU here, so they draw every frame on the CPU. One browser with several contexts does the same work for much less. Most belong to “Screenshot the onboarding flow”.",
      actions: [
        copy("Copy instructions"),
        { kind: "ask_agent", label: "Ask agent to fix", agentId: "a2", text: "example" },
      ],
    },
    {
      id: "parallel-builds",
      severity: "warning",
      title: "6 compilers at once across 2 agents",
      detail:
        "The CPU is full, so parallel builds slow each other down and add up their memory. A limit on build parallelism applies to agents started from then on.",
      actions: [
        { kind: "setting", label: "Limit build parallelism", setting: "resources.buildJobs" },
      ],
    },
    {
      id: "inotify-limits",
      severity: "info",
      title: "File-watch limits are low",
      detail:
        "This host allows 65536 watched files and 128 watchers per user. Frogg and its agents use 21540 and 31. Past a limit, dev servers fail to start and file changes go unnoticed.",
      actions: [
        {
          kind: "apply",
          label: "Raise limits",
          fix: "inotify-limits",
          changes: [
            "Write /etc/sysctl.d/60-frogg.conf:",
            "fs.inotify.max_user_watches = 1048576 (now 65536)",
            "fs.inotify.max_user_instances = 1024 (now 128)",
            "Load it now: sysctl -p /etc/sysctl.d/60-frogg.conf",
          ],
        },
        copy("Copy command"),
        { kind: "recheck", label: "Check again" },
      ],
    },
  ],
};

interface Message {
  type?: string;
  requestId?: string;
  payload?: Record<string, unknown>;
}

/** Set by `pretend`: tells the page the shortage is over, as the daemon does. */
let recover = () => {};

/** Puts the busy host in place of the daemon's report, and answers the fix itself. */
async function pretend(ctx: BrowserContext) {
  await ctx.routeWebSocket(/\/ws/, (page) => {
    const server = page.connectToServer();
    recover = () => {
      const payload = { kind: "none", percent: 20, topCause: null };
      const message = { type: "daemon.host.pressure", payload };
      page.send(JSON.stringify({ type: "session", message }));
    };
    page.onMessage((data) => {
      const text = `${data}`;
      if (typeof data === "string" && text.includes("daemon.host.apply_fix")) {
        const { requestId } = (JSON.parse(text) as { message: Message }).message;
        const payload = {
          requestId,
          applied: false,
          reason: "Frogg has no administrator rights on this host.",
          command: "example",
          error: null,
        };
        const message = { type: "daemon.host.apply_fix.response", payload };
        page.send(JSON.stringify({ type: "session", message }));
        return;
      }
      server.send(data);
    });
    server.onMessage((data) => {
      if (typeof data === "string" && data.includes('"daemon.host.get_usage.response"')) {
        const frame = JSON.parse(data) as { message: Message };
        frame.message.payload = { ...frame.message.payload, usage: BUSY };
        page.send(JSON.stringify(frame));
        const payload = {
          kind: "cpu",
          percent: 97,
          topCause: "“Port the settings page” (5 compilers)",
        };
        const message = { type: "daemon.host.pressure", payload };
        page.send(JSON.stringify({ type: "session", message }));
        return;
      }
      page.send(data);
    });
  });
}

const problems: string[] = [];
let failed = false;
const browser = await chromium.launch();

async function open(ctx: BrowserContext): Promise<Page> {
  await ctx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
  const page = await ctx.newPage();
  page.setDefaultTimeout(TIMEOUT);
  page.on("pageerror", (e) => problems.push(e.message));
  page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
  await page.goto(`http://127.0.0.1:${webPort}/?daemon=127.0.0.1:${daemonPort}`);
  return page;
}

async function hostPage(page: Page) {
  const direct = page.locator('[aria-label="Hosts"]').filter({ visible: true });
  await page.locator('[aria-label="Hosts"], .tab').filter({ visible: true }).first().waitFor();
  if (await direct.count()) await direct.first().click();
  else {
    const more = page.locator(".tab").filter({ hasText: /More|Tools/ });
    await more.first().click();
    await page.getByText("Hosts", { exact: true }).filter({ visible: true }).first().click();
    await page.locator(".hrow").first().click();
  }
  await page.locator(".hu-row").nth(2).waitFor();
  await page.locator(".hu-limits").waitFor();
  await page.waitForTimeout(600);
}

/** The whole page: its scroller, unrolled. */
async function shot(page: Page, name: string) {
  const size = page.viewportSize()!;
  const extra = await page
    .locator(".host-detail .set-scroll")
    .evaluate((e) => e.scrollHeight - e.clientHeight);
  await page.setViewportSize({ width: size.width, height: size.height + Math.max(0, extra) });
  await page.waitForTimeout(300);
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
  await page.setViewportSize(size);
}

try {
  const deadline = Date.now() + 60_000;
  const health = () =>
    fetch(`http://127.0.0.1:${daemonPort}/api/health`).then(
      (r) => r.ok,
      () => false,
    );
  while (!(await health())) {
    if (Date.now() > deadline || daemon.exitCode !== null) throw new Error("the daemon is not up");
    await new Promise((r) => setTimeout(r, 250));
  }
  const offer = await fetch(`http://127.0.0.1:${daemonPort}/api/setup/offer`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  const { url: pair } = (await offer.json()) as { url: string };
  const view = { viewport: { width: 1440, height: 900 } };
  const first = await browser.newContext(view);
  const page = await open(first);
  await page.getByText("Welcome to Frogg").waitFor();
  await page.locator(".ob-choice").filter({ hasText: "Expert" }).click();
  await page.getByRole("button", { name: "Continue" }).click();
  await page.locator(".ob-choice").first().click();
  await page.getByRole("button", { name: "Continue" }).click();
  await page.getByRole("button", { name: "Pair with a code or link" }).click();
  await page
    .getByPlaceholder(/:\/\/pair/)
    .first()
    .fill(pair);
  await page.getByRole("button", { name: "Add and authorize", exact: true }).click();
  await page.locator(".ob-state.ok").first().waitFor();
  await page.getByRole("button", { name: "Skip setup" }).click();
  await page.locator(".ob-title").waitFor({ state: "detached" });

  await hostPage(page);
  console.log("this machine:", await page.locator(".hu-rows").innerText());
  await shot(page, "host-usage-live");
  // A limit goes to the daemon's config and comes back from it.
  await page.locator(".hu-limits [role=switch]").click();
  await page.waitForTimeout(500);
  await page.reload();
  await hostPage(page);
  const low = await page.locator(".hu-limits [role=switch]").getAttribute("aria-checked");
  if (low !== "false") throw new Error(`lower agent priority was not saved: ${low}`);
  const state = await first.storageState();
  await first.close();

  const busy = await browser.newContext({ ...view, storageState: state });
  await pretend(busy);
  const desk = await open(busy);
  await hostPage(desk);
  await desk.getByText("Host CPU is at 97%").first().waitFor();
  await shot(desk, "host-usage-busy");
  await desk.getByRole("button", { name: "Raise limits" }).click();
  await desk.locator(".hu-change pre").waitFor();
  // Two polls later it is still waiting for approval.
  await desk.waitForTimeout(11_000);
  await desk.locator(".hu-change pre").scrollIntoViewIfNeeded();
  await desk.screenshot({ path: path.join(shots, "host-usage-approve.png") });
  await desk.getByRole("button", { name: "Apply", exact: true }).click();
  await desk.getByText("no administrator rights").waitFor();
  await desk.getByText("Host CPU is at 97%").first().waitFor();
  if ((await desk.getByText("Host CPU is at 97%").count()) > 1) throw new Error("toasts repeat");
  recover();
  await desk.getByText("Host CPU is at 97%").first().waitFor({ state: "detached" });
  await busy.close();

  const phone = { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true };
  const small = await browser.newContext({ ...phone, storageState: state });
  await pretend(small);
  const hand = await open(small);
  await hostPage(hand);
  await shot(hand, "host-usage-phone");
  if (problems.length) throw new Error(problems.join("\n"));
  console.log(`passed; screenshots in ${shots}`);
} catch (error) {
  failed = true;
  console.error(error, problems);
  for (const [i, ctx] of browser.contexts().entries()) {
    for (const p of ctx.pages()) await p.screenshot({ path: path.join(shots, `failed-${i}.png`) });
  }
  console.error(out.join("").slice(-3000));
} finally {
  await browser.close();
  daemon.kill("SIGTERM");
  web.close();
}
process.exit(failed ? 1 : 0);

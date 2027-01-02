// Two devices on one host: `@` lists the other device, a message that starts with its name shows
// without starting a turn and raises a toast there, a slash command after it goes alone, and the
// next prompt takes it along.
// Runs the Rust daemon on a scratch FROGG_HOME and HOME. Never touches the user's daemons.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/tag-devices.mts
//
// SMOKE_DAEMON_PORT (6841), SMOKE_WEB_PORT (6842), SMOKE_DIST, SMOKE_SHOTS and SMOKE_DAEMON_BIN as
// needed.
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, readdirSync, realpathSync } from "node:fs";
import { readFile, writeFile, mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Page } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dist = path.resolve(process.env.SMOKE_DIST ?? path.join(root, "apps/client/ui/dist"));
const bin = path.resolve(
  process.env.SMOKE_DAEMON_BIN ?? path.join(root, "apps/daemon-rs/target/debug/frogg-daemond"),
);
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6841);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6842);
const shots = path.resolve(process.env.SMOKE_SHOTS ?? path.join(os.tmpdir(), "tag-devices"));
if ([9999, 9969].some((p) => p === daemonPort || p === webPort)) throw new Error("reserved port");
for (const file of [path.join(dist, "index.html"), bin]) {
  if (!existsSync(file)) throw new Error(`${file} missing: build it first`);
}
const TIMEOUT = 10_000;

const scratch = realpathSync(await mkdtemp(path.join(os.tmpdir(), "frogg-tag-")));
const froggHome = path.join(scratch, "frogg");
const userHome = path.join(scratch, "home");
const repo = path.join(userHome, "shop");
for (const dir of [repo, path.join(froggHome, "projects"), shots])
  mkdirSync(dir, { recursive: true });
const git = (...args: string[]) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.com", ...args], {
    cwd: repo,
  });
git("init", "-q", "-b", "main");
git("commit", "-q", "--allow-empty", "-m", "init");

const at = new Date(Date.now() - 3_600_000).toISOString();
const stamps = { createdAt: at, updatedAt: at, archivedAt: null };
const session = "10000000-0000-4000-8000-000000000000";
const TITLE = "Checkout page";
const agents = path.join(froggHome, "agents/shop");
mkdirSync(agents, { recursive: true });
await writeFile(
  path.join(agents, "agent-shop.json"),
  JSON.stringify({
    id: "agent-shop",
    provider: "mock",
    cwd: repo,
    title: TITLE,
    workspaceId: "wks_shop",
    ...stamps,
    lastUserMessageAt: at,
    lastStatus: "idle",
    labels: {},
    config: { model: "e2e-fast-stream" },
    persistence: {
      provider: "mock",
      sessionId: session,
      nativeHandle: session,
      metadata: { provider: "mock", cwd: repo },
    },
  }),
);
await writeFile(
  path.join(froggHome, "projects/projects.json"),
  JSON.stringify([
    {
      projectId: "prj_shop",
      rootPath: repo,
      kind: "git",
      displayName: "shop",
      ...stamps,
    },
  ]),
);
await writeFile(
  path.join(froggHome, "projects/workspaces.json"),
  JSON.stringify([
    {
      workspaceId: "wks_shop",
      projectId: "prj_shop",
      cwd: repo,
      kind: "local_checkout",
      displayName: "main",
      title: TITLE,
      ...stamps,
    },
  ]),
);

// ── the walk ─────────────────────────────────────────────────────────────────────────────────

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
  ".svg": "image/svg+xml",
};
const web = createServer((req, res) => {
  const name = new URL(req.url ?? "/", "http://x").pathname;
  const wanted = path.join(dist, path.normalize(name));
  const file = path.extname(wanted) && existsSync(wanted) ? wanted : path.join(dist, "index.html");
  res.writeHead(200, {
    "content-type": MIME[path.extname(file)] ?? "application/octet-stream",
  });
  createReadStream(file).pipe(res);
});
await new Promise<void>((done, fail) => {
  web.once("error", fail);
  web.listen(webPort, "127.0.0.1", () => done());
});

const env: NodeJS.ProcessEnv = { ...process.env, HOME: userHome };
for (const k of Object.keys(env)) if (/^(FROGG|CLAUDE)/.test(k)) delete env[k];
Object.assign(env, {
  FROGG_HOME: froggHome,
  FROGG_LISTEN: `127.0.0.1:${daemonPort}`,
  FROGG_RELAY_ENABLED: "0",
  FROGG_CORS_ORIGINS: "*",
  FROGG_VOICE: "false",
  FROGG_RS_FAKE_PROVIDERS: "1",
});
for (const [k, v] of Object.entries(env)) {
  if (k.startsWith("FROGG_")) env[`FROGG_NEXT_${k.slice("FROGG_".length)}`] = v;
}
const daemonOut: string[] = [];
// Named but never started: `--no-worker`.
const worker = ["--node", process.execPath, "--worker", path.join(scratch, "worker.js")];
const daemon: ChildProcess = spawn(bin, ["--supervise", "--no-worker", ...worker], {
  cwd: scratch,
  env,
  stdio: ["ignore", "pipe", "pipe"],
});
for (const out of [daemon.stdout, daemon.stderr]) {
  out?.on("data", (b: Buffer) => daemonOut.push(b.toString()));
}

const problems: string[] = [];

/** How many times the agent has answered in this chat. */
const replies = (page: Page) => page.locator(".tl-reply").count();

async function walk(page: Page, other: Page) {
  const openChat = async (p: Page) => {
    await p.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
    await p.getByText(TITLE).filter({ visible: true }).first().click();
    await p.locator("textarea.composer-input").first().waitFor();
  };
  await openChat(page);
  const box = page.locator("textarea.composer-input").first();
  await box.click();
  await box.pressSequentially("@");
  const option = page.locator(".mention-list .mention-opt").first();
  await option.waitFor();
  const name = (await option.locator(".mention-title").innerText()).trim();
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, "1-list.png") });
  await box.press("Enter");
  await box.pressSequentially("can you look at the total?");
  await page.getByText(`To ${name}`).waitFor();
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, "2-typed.png") });
  const before = await replies(page);
  await box.press("Enter");
  await page.getByText("Not a prompt").waitFor();
  await other.getByText("You were mentioned").first().waitFor();
  await other.waitForTimeout(400);
  await other.screenshot({ path: path.join(shots, "3-other-device.png") });
  await page.waitForTimeout(2_000);
  if ((await replies(page)) !== before) throw new Error("the message started a turn");
  await page.screenshot({ path: path.join(shots, "4-sent.png") });

  // The daemon files the record under a folder of its own.
  const held = async () => {
    const all = path.join(froggHome, "agents");
    const files = readdirSync(all, { recursive: true }).map(String);
    const file = files.find((f) => f.endsWith("agent-shop.json"));
    if (!file) throw new Error("no agent record");
    return JSON.parse(await readFile(path.join(all, file), "utf8")).heldNotes?.length ?? 0;
  };
  const turn = async (text: string, waits: number) => {
    const had = await replies(page);
    await box.fill(text);
    if (text.startsWith("/")) await box.press("Escape");
    await box.press("Enter");
    const deadline = Date.now() + TIMEOUT;
    while ((await replies(page)) <= had || (await held()) !== waits) {
      if (Date.now() > deadline) throw new Error(`${text}: ${await held()} held, not ${waits}`);
      await page.waitForTimeout(200);
    }
  };
  if ((await held()) !== 1) throw new Error("the message is not held");
  await turn("/summarise now", 1);
  await turn("Fix the total", 0);
  await page.waitForTimeout(600);
  await page.screenshot({ path: path.join(shots, "5-next-prompt.png") });
}

let failed = false;
const browser = await chromium.launch();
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
  const url = `http://127.0.0.1:${webPort}/?daemon=127.0.0.1:${daemonPort}`;
  const desktop = await browser.newContext({
    viewport: { width: 1440, height: 900 },
  });
  const open = async (ctx: Awaited<ReturnType<typeof browser.newContext>>) => {
    await ctx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
    const page = await ctx.newPage();
    page.setDefaultTimeout(TIMEOUT);
    page.on("pageerror", (e) => problems.push(e.message));
    page.on("console", (m) => m.type() === "error" && problems.push(m.text()));
    await page.goto(url);
    return page;
  };
  const pairUp = async (page: Page, link: string) => {
    await page.getByText("Welcome to Frogg").waitFor();
    await page.locator(".ob-choice").filter({ hasText: "Expert" }).click();
    await page.getByRole("button", { name: "Continue" }).click();
    await page.locator(".ob-choice").first().click();
    await page.getByRole("button", { name: "Continue" }).click();
    await page.getByRole("button", { name: "Pair with a code or link" }).click();
    await page
      .getByPlaceholder(/:\/\/pair/)
      .first()
      .fill(link);
    await page.getByRole("button", { name: "Add and authorize", exact: true }).click();
    await page.locator(".ob-state.ok").first().waitFor();
    await page.getByRole("button", { name: "Skip setup" }).click();
    await page.locator(".ob-title").waitFor({ state: "detached" });
  };
  // The first device claimed the host, so the second needs an offer the owner asks for.
  const offerUrl = async () => {
    const r = await fetch(`http://127.0.0.1:${daemonPort}/api/setup/offer`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${(await readFile(path.join(froggHome, "local-token"), "utf8")).trim()}`,
      },
      body: "{}",
    });
    return ((await r.json()) as { url: string }).url;
  };
  const page = await open(desktop);
  const other = await open(await browser.newContext({ viewport: { width: 1100, height: 800 } }));
  await pairUp(page, pair);
  await pairUp(other, await offerUrl());
  await walk(page, other);
  if (problems.length) throw new Error(problems.join("\n"));
  console.log(`passed; screenshots in ${shots}`);
} catch (error) {
  failed = true;
  console.error(error, problems);
  for (const [i, ctx] of browser.contexts().entries()) {
    for (const p of ctx.pages()) await p.screenshot({ path: path.join(shots, `failed-${i}.png`) });
  }
  console.error(daemonOut.join("").slice(-3_000));
  console.error(await readFile(path.join(froggHome, "daemon.log"), "utf8").catch(() => ""));
} finally {
  await browser.close();
  daemon.kill("SIGTERM");
  web.close();
  await new Promise((r) => setTimeout(r, 1_000));
  await rm(scratch, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);

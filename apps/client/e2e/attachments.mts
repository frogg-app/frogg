// Attachments stream to the host a chunk at a time, so their size is not capped: a 60 MB file goes
// up from the browser's picker and from the app shell's (stubbed here), and arrives intact. The
// "Largest attachment" setting then refuses it.
// Runs the Rust daemon on a scratch FROGG_HOME and HOME. Never touches the user's daemons.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/attachments.mts
//
// SMOKE_DAEMON_PORT (6831), SMOKE_WEB_PORT (6832), SMOKE_DIST, SMOKE_SHOTS and SMOKE_DAEMON_BIN as
// needed.
import { createHash } from "node:crypto";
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
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6831);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6832);
const shots = path.resolve(process.env.SMOKE_SHOTS ?? path.join(os.tmpdir(), "attachments"));
if ([9999, 9969].some((p) => p === daemonPort || p === webPort)) throw new Error("reserved port");
for (const file of [path.join(dist, "index.html"), bin]) {
  if (!existsSync(file)) throw new Error(`${file} missing: build it first`);
}
const TIMEOUT = 20_000;

const scratch = realpathSync(await mkdtemp(path.join(os.tmpdir(), "frogg-attachments-")));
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
const claude = path.join(userHome, ".claude/projects", repo.replace(/[^a-zA-Z0-9]/g, "-"));
const agents = path.join(froggHome, "agents/shop");
for (const dir of [claude, agents]) mkdirSync(dir, { recursive: true });
await writeFile(
  path.join(claude, `${session}.jsonl`),
  `${JSON.stringify({
    sessionId: session,
    cwd: repo,
    timestamp: at,
    type: "user",
    uuid: "u",
    message: { role: "user", content: "Build the page" },
  })}\n`,
);
await writeFile(
  path.join(agents, "agent-shop.json"),
  JSON.stringify({
    id: "agent-shop",
    provider: "claude",
    cwd: repo,
    title: TITLE,
    workspaceId: "wks_shop",
    ...stamps,
    lastUserMessageAt: at,
    lastStatus: "idle",
    labels: {},
    config: {},
    persistence: {
      provider: "claude",
      sessionId: session,
      nativeHandle: session,
      metadata: { provider: "claude", cwd: repo },
    },
  }),
);
await writeFile(
  path.join(froggHome, "projects/projects.json"),
  JSON.stringify([
    { projectId: "prj_shop", rootPath: repo, kind: "git", displayName: "shop", ...stamps },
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

const SIZE = 60 * 1024 * 1024 + 7;
/** Byte `i` of the test file; the page computes the same for the stubbed shell. */
const big = Buffer.alloc(SIZE);
for (let i = 0; i < SIZE; i++) big[i] = (i * 31 + (i >> 12)) & 255;
const sha = (b: Buffer) => createHash("sha256").update(b).digest("hex");

/** The stored upload called `name`, once it has every byte. */
async function arrived(name: string) {
  const uploads = path.join(froggHome, "uploads");
  const deadline = Date.now() + TIMEOUT;
  while (Date.now() < deadline) {
    const dirs = existsSync(uploads) ? readdirSync(uploads) : [];
    const file = dirs.map((d) => path.join(uploads, d, name)).find((f) => existsSync(f));
    const bytes = file ? await readFile(file) : Buffer.alloc(0);
    if (bytes.length === SIZE) {
      if (sha(bytes) !== sha(big)) throw new Error(`${name} arrived changed`);
      return;
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`${name} did not arrive`);
}

async function walk(page: Page) {
  const attach = page.locator('.composer [aria-label*="ttach"]').filter({ visible: true }).first();
  const openChat = async () => {
    await page.getByText(TITLE).filter({ visible: true }).first().click();
    await attach.waitFor();
  };
  await openChat();

  const local = path.join(scratch, "browser.bin");
  await writeFile(local, big);
  const choose = async () => {
    const chooser = page.waitForEvent("filechooser");
    await attach.click();
    await (await chooser).setFiles(local);
  };
  await choose();
  await arrived("browser.bin");

  // The app shell's side of the picker, for this pick only.
  // tsx wraps named functions in a helper the page does not have.
  await page.evaluate("globalThis.__name = (f) => f");
  const calls = await page.evaluateHandle((size) => {
    const seen: { largest: number; reads: number; released: number[] } = {
      largest: 0,
      reads: 0,
      released: [],
    };
    Object.assign(window, {
      __TAURI_INTERNALS__: {
        invoke: async (cmd: string, a: { id: number; start: number; end: number }) => {
          if (cmd === "pick_files") {
            return [{ id: 7, name: "shell.bin", mime: "application/octet-stream", size }];
          }
          if (cmd === "read_picked") {
            const end = Math.min(a.end, size);
            const out = new Uint8Array(end - a.start);
            for (let i = a.start; i < end; i++) out[i - a.start] = (i * 31 + (i >> 12)) & 255;
            seen.largest = Math.max(seen.largest, out.length);
            seen.reads++;
            return out.buffer;
          }
          if (cmd === "release_picked") seen.released.push(a.id);
          return null;
        },
        transformCallback: () => 0,
      },
    });
    return seen;
  }, SIZE);
  await attach.click();
  await arrived("shell.bin");
  await page.waitForTimeout(500);
  const seen = await calls.jsonValue();
  if (seen.largest > 1024 * 1024) throw new Error(`read ${seen.largest} bytes at once`);
  if (seen.released.join() !== "7") throw new Error(`released: ${seen.released}`);
  await page.screenshot({ path: path.join(shots, "attached.png") });
  await page.evaluate(() => Reflect.deleteProperty(window, "__TAURI_INTERNALS__"));

  await page.locator('[aria-label="Settings"]').filter({ visible: true }).first().click();
  await page.getByText("Chat", { exact: true }).filter({ visible: true }).first().click();
  const row = page.getByText("Largest attachment", { exact: true });
  await row.waitFor();
  await page.waitForTimeout(600);
  await page.screenshot({ path: path.join(shots, "setting.png") });
  await page.getByText("25 MB", { exact: true }).click();
  await page.reload();
  await page.locator('[aria-label="Sessions"]').filter({ visible: true }).first().click();
  await openChat();
  await choose();
  await page.getByText("is larger than 25 MB").first().waitFor();
  await page.screenshot({ path: path.join(shots, "refused.png") });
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
  const page = await open(desktop);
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
  await walk(page);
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

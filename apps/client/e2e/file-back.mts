// Files opened from links in a chat: a picture over a megabyte shows, and closing it (the back
// button, system back, a nested link, or its tab on desktop) returns to the chat where it was left.
// Seeds a scratch FROGG_HOME and HOME, runs the Rust daemon on them. Never touches the user's daemons.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   SMOKE_SHOTS=/tmp/file-back node --import tsx apps/client/e2e/file-back.mts
//
// SMOKE_DAEMON_PORT (6831), SMOKE_WEB_PORT (6832), SMOKE_DIST and SMOKE_DAEMON_BIN as needed.
import { randomBytes } from "node:crypto";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, realpathSync } from "node:fs";
import { readFile, writeFile, mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { crc32, deflateSync } from "node:zlib";
import { fileURLToPath } from "node:url";
import { chromium, type Page } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dist = path.resolve(process.env.SMOKE_DIST ?? path.join(root, "apps/client/ui/dist"));
const bin = path.resolve(
  process.env.SMOKE_DAEMON_BIN ?? path.join(root, "apps/daemon-rs/target/debug/frogg-daemond"),
);
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6831);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6832);
const shots = path.resolve(process.env.SMOKE_SHOTS ?? path.join(os.tmpdir(), "file-back"));
if ([9999, 9969].some((p) => p === daemonPort || p === webPort)) throw new Error("reserved port");
for (const file of [path.join(dist, "index.html"), bin]) {
  if (!existsSync(file)) throw new Error(`${file} missing: build it first`);
}
const TIMEOUT = 20_000;

const scratch = realpathSync(await mkdtemp(path.join(os.tmpdir(), "frogg-file-back-")));
const froggHome = path.join(scratch, "frogg");
const userHome = path.join(scratch, "home");
const repo = path.join(userHome, "shop");
for (const dir of [repo, path.join(froggHome, "projects"), shots])
  mkdirSync(dir, { recursive: true });
const git = (...args: string[]) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.com", ...args], {
    cwd: repo,
  });
/** A picture of noise, so it stays well over a megabyte. */
function noisePng(side: number): Buffer {
  const chunk = (type: string, data: Buffer) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const out = Buffer.alloc(body.length + 8);
    out.writeUInt32BE(data.length, 0);
    body.copy(out, 4);
    out.writeUInt32BE(crc32(body), body.length + 4);
    return out;
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(side, 0);
  head.writeUInt32BE(side, 4);
  head.set([8, 2, 0, 0, 0], 8);
  const rows = Array.from({ length: side }, () =>
    Buffer.concat([Buffer.from([0]), randomBytes(side * 3)]),
  );
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", head),
    chunk("IDAT", deflateSync(Buffer.concat(rows))),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}
const SIDE = 900;
await writeFile(path.join(repo, "big.png"), noisePng(SIDE));
await writeFile(path.join(repo, "notes.md"), "# Notes\n\nSee [the picture](big.png).\n");
git("init", "-q", "-b", "main");
git("add", ".");
git("commit", "-q", "-m", "init");

const at = (minutes: number) =>
  new Date(Date.parse("2026-12-19T09:00:00.000Z") + minutes * 60_000).toISOString();
const stamps = { createdAt: at(0), updatedAt: at(300), archivedAt: null };
const TITLE = "Pictures to look at";
const session = "10000000-0000-4000-8000-000000000000";
const claude = path.join(userHome, ".claude/projects", repo.replace(/[^a-zA-Z0-9]/g, "-"));
const agents = path.join(froggHome, "agents/shop");
for (const dir of [claude, agents]) mkdirSync(dir, { recursive: true });
const TURNS = 12;
const LINKED = 6;
const said = Array.from({ length: TURNS }, (_, n) => {
  const base = { sessionId: session, cwd: repo, timestamp: at(n) };
  const links = n === LINKED ? " Look at [the shot](big.png) and [the notes](notes.md)." : "";
  const text = `Reply ${n}.${links}\n\n${"A few more words to fill the screen. ".repeat(12)}`;
  return [
    { ...base, type: "user", uuid: `u${n}`, message: { role: "user", content: `Ask ${n}` } },
    {
      ...base,
      type: "assistant",
      uuid: `a${n}`,
      message: { id: `m${n}`, role: "assistant", content: [{ type: "text", text }] },
    },
  ];
}).flat();
await writeFile(
  path.join(claude, `${session}.jsonl`),
  said.map((l) => `${JSON.stringify(l)}\n`).join(""),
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
    lastUserMessageAt: at(TURNS),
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
      branch: "main",
      worktreeRoot: repo,
      isFroggOwnedWorktree: false,
      mainRepoRoot: null,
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

async function check(page: Page, name: "desktop" | "phone") {
  const scroller = page.locator(".chat-scroll");
  const shot = page.getByText("the shot", { exact: true });
  const top = () => scroller.evaluate((e) => Math.round(e.scrollTop));
  const picture = async () => {
    const img = page.locator(".pn-image img");
    await img.waitFor();
    const width = await img.evaluate(async (i: HTMLImageElement) => {
      await i.decode();
      return i.naturalWidth;
    });
    if (width !== SIDE) throw new Error(`the picture is ${width} wide`);
  };
  const row = page.locator(".srow2").filter({ hasText: TITLE }).filter({ visible: true });
  await shot.or(row.first()).first().waitFor();
  if (!(await shot.count())) await row.first().click();
  await shot.waitFor();
  await page.waitForTimeout(800);
  // Scrolled up as by hand, so the chat stops following its end.
  await scroller.evaluate((e) => {
    const link = [...e.querySelectorAll("a, .fr-md-path")].find(
      (l) => l.textContent === "the shot",
    )!;
    e.dispatchEvent(new WheelEvent("wheel", { deltaY: -100 }));
    e.scrollTop += link.getBoundingClientRect().top - e.getBoundingClientRect().top - 120;
  });
  await page.locator(".tl-latest").waitFor();
  await page.waitForTimeout(400);
  const before = await top();
  const same = async (how: string) => {
    await shot.waitFor();
    await page.waitForTimeout(700);
    const after = await top();
    console.log(`${name}, ${how}: scroll ${before} -> ${after}`);
    if (Math.abs(after - before) > 2) throw new Error(`${name}, ${how}: ${before} -> ${after}`);
  };
  await page.screenshot({ path: path.join(shots, `${name}-1-chat.png`) });
  await shot.click();
  await picture();
  await page.screenshot({ path: path.join(shots, `${name}-2-picture.png`) });
  if (name === "desktop") {
    await page.locator('[aria-label="Close big.png"]').click();
    await same("closed tab");
    return;
  }
  const back = page.locator('.pn-viewer [aria-label="Back"]');
  await back.click();
  await same("back button");
  await page.screenshot({ path: path.join(shots, `${name}-3-back.png`) });
  await shot.click();
  await picture();
  await page.evaluate(() => history.back());
  await same("system back");
  // A link inside a linked file: one step at a time.
  await page.getByText("the notes", { exact: true }).click();
  await page.locator(".pn-md").getByText("the picture").click();
  await picture();
  await back.click();
  await page.locator(".pn-md").getByText("the picture").waitFor();
  await back.click();
  await same("two files deep");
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
  const phone = {
    viewport: { width: 390, height: 844 },
    isMobile: true,
    hasTouch: true,
  };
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
  await check(page, "desktop");
  const state = await desktop.storageState();
  const small = await open(await browser.newContext({ ...phone, storageState: state }));
  await check(small, "phone");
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

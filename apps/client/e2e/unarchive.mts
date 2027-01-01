// An archived chat opened from Search can be read and unarchived after its worktree was removed. With
// a branch on record the worktree is recreated; without one the client says why it cannot be.
// The Archive does the same with Restore, and sorts its sessions, last active first.
// Seeds a scratch FROGG_HOME and HOME, runs the Rust daemon on them. Never touches the user's daemons.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   SMOKE_SHOTS=/tmp/unarchive node --import tsx apps/client/e2e/unarchive.mts
//
// SMOKE_DAEMON_PORT (6827), SMOKE_WEB_PORT (6828), SMOKE_DIST and SMOKE_DAEMON_BIN as needed.
import { createHash } from "node:crypto";
import { execFileSync, spawn, type ChildProcess } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, realpathSync } from "node:fs";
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
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6827);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6828);
const shots = path.resolve(process.env.SMOKE_SHOTS ?? path.join(os.tmpdir(), "unarchive"));
if ([9999, 9969].some((p) => p === daemonPort || p === webPort)) throw new Error("reserved port");
for (const file of [path.join(dist, "index.html"), bin]) {
  if (!existsSync(file)) throw new Error(`${file} missing: build it first`);
}
const TIMEOUT = 20_000;

const scratch = realpathSync(await mkdtemp(path.join(os.tmpdir(), "frogg-unarchive-")));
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
for (const branch of ["checkout", "sidebar", "sizes"]) git("branch", branch);

const at = (minutes: number) =>
  new Date(Date.parse("2026-12-19T09:00:00.000Z") + minutes * 60_000).toISOString();
const stamps = { createdAt: at(0), updatedAt: at(300), archivedAt: at(300) };
// `short_hash` in the daemon's worktrees.rs: where a repository's worktrees live.
const digest = createHash("sha256").update(repo).digest().readBigUInt64BE();
const hash = digest.toString(36).padStart(13, "0").slice(0, 8);
// `used` and `archived` are days ago; the Archive's default order is that of `used`.
const chats = [
  { key: "kept", title: "Checkout page with a branch", branch: "checkout", used: 9, archived: 8 },
  { key: "lost", title: "Checkout page without a branch", branch: null, used: 3, archived: 1 },
  { key: "bar", title: "Sidebar keeps its order", branch: "sidebar", used: 0.01, archived: 0 },
  {
    key: "sizes",
    title: "A very long title about text sizes in the settings page on small phones",
    branch: "sizes",
    used: 1.5,
    archived: 1.4,
  },
].map(({ key, title, branch, used, archived }, i) => ({
  key,
  title,
  branch,
  used: new Date(Date.now() - used * 86_400_000).toISOString(),
  archivedAt: new Date(Date.now() - archived * 86_400_000).toISOString(),
  cwd: path.join(froggHome, "worktrees", hash, key),
  session: `${i + 1}0000000-0000-4000-8000-000000000000`,
}));
for (const c of chats) {
  const archive = path.join(froggHome, "archives", `wks_${c.key}`);
  mkdirSync(archive, { recursive: true });
  await writeFile(
    path.join(archive, "transcript.json"),
    JSON.stringify({
      version: 1,
      workspaceId: `wks_${c.key}`,
      archivedAt: c.archivedAt,
      workspace: { cwd: c.cwd, branch: c.branch, title: c.title },
      sessions: [
        {
          agentId: `agent-${c.key}`,
          title: c.title,
          provider: "claude",
          model: null,
          status: "idle",
          createdAt: at(0),
          messages: [
            { role: "user", text: "Build the page", timestamp: c.used },
            { role: "assistant", text: "The page is up.", timestamp: c.used },
          ],
        },
      ],
    }),
  );
  const claude = path.join(userHome, ".claude/projects", c.cwd.replace(/[^a-zA-Z0-9]/g, "-"));
  const agents = path.join(froggHome, "agents", c.key);
  for (const dir of [claude, agents]) mkdirSync(dir, { recursive: true });
  const base = { sessionId: c.session, cwd: c.cwd, timestamp: c.used };
  const said = [
    {
      ...base,
      type: "user",
      uuid: "u",
      message: { role: "user", content: "Build the page" },
    },
    {
      ...base,
      type: "assistant",
      uuid: "a",
      message: {
        id: "m",
        role: "assistant",
        content: [{ type: "text", text: "The page is up." }],
      },
    },
  ];
  await writeFile(
    path.join(claude, `${c.session}.jsonl`),
    said.map((l) => `${JSON.stringify(l)}\n`).join(""),
  );
  await writeFile(
    path.join(agents, `agent-${c.key}.json`),
    JSON.stringify({
      id: `agent-${c.key}`,
      provider: "claude",
      cwd: c.cwd,
      title: c.title,
      workspaceId: `wks_${c.key}`,
      ...stamps,
      archivedAt: c.archivedAt,
      lastUserMessageAt: at(1),
      lastStatus: "idle",
      labels: {},
      config: {},
      persistence: {
        provider: "claude",
        sessionId: c.session,
        nativeHandle: c.session,
        metadata: { provider: "claude", cwd: c.cwd },
      },
    }),
  );
}
await writeFile(
  path.join(froggHome, "projects/projects.json"),
  JSON.stringify([
    {
      projectId: "prj_shop",
      rootPath: repo,
      kind: "git",
      displayName: "shop",
      ...stamps,
      archivedAt: null,
    },
  ]),
);
await writeFile(
  path.join(froggHome, "projects/workspaces.json"),
  JSON.stringify(
    chats.map((c) => ({
      workspaceId: `wks_${c.key}`,
      projectId: "prj_shop",
      cwd: c.cwd,
      kind: "worktree",
      displayName: c.key,
      title: c.title,
      branch: c.branch,
      worktreeRoot: c.cwd,
      isFroggOwnedWorktree: true,
      mainRepoRoot: repo,
      ...stamps,
      archivedAt: c.archivedAt,
    })),
  ),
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

async function openFromSearch(page: Page, title: string) {
  await page.locator('[aria-label="Search"], .tab').filter({ visible: true }).first().waitFor();
  const rail = page.locator('[aria-label="Search"]').filter({ visible: true });
  if (await rail.count()) await rail.first().click();
  else await page.locator(".tab").filter({ hasText: "Search" }).first().click();
  await page.locator(".pn-search-input").fill("Checkout page");
  await page.locator(".pn-hit").filter({ hasText: title }).first().click();
  // Readable, though its folder is gone.
  await page.locator(".chat-body").getByText("The page is up.").waitFor();
  await page.getByText("This session is archived").waitFor();
}

async function check(page: Page, name: string) {
  const [kept, lost] = chats;
  await openFromSearch(page, lost.title);
  await page.waitForTimeout(600);
  await page.screenshot({ path: path.join(shots, `${name}-archived.png`) });
  await page.getByRole("button", { name: "Unarchive", exact: true }).click();
  await page.getByText("no branch was recorded").first().waitFor();
  await page.screenshot({ path: path.join(shots, `${name}-lost.png`) });
  if (name !== "phone") return;
  await page.reload();
  await openFromSearch(page, kept.title);
  await page.getByRole("button", { name: "Unarchive", exact: true }).click();
  await page.getByText("This session is archived").waitFor({ state: "detached" });
  if (!existsSync(kept.cwd)) throw new Error("the worktree was not recreated");
  await page.locator(".chat-body").getByText("The page is up.").waitFor();
  await page.waitForTimeout(600);
  await page.screenshot({ path: path.join(shots, `${name}-unarchived.png`) });
}

async function openArchive(page: Page) {
  const rail = page.locator('[aria-label="Archive"]').filter({ visible: true });
  await page.locator('[aria-label="Archive"], .tab').filter({ visible: true }).first().waitFor();
  if (await rail.count()) await rail.first().click();
  else {
    await page
      .locator(".tab")
      .filter({ hasText: /More|Tools/ })
      .first()
      .click();
    await page.getByText("Archive", { exact: true }).filter({ visible: true }).first().click();
  }
  await page.locator(".av-title").first().waitFor();
}

async function expectOrder(page: Page, keys: string[]) {
  const wanted = keys.map((k) => chats.find((c) => c.key === k)?.title).join("\n");
  const titles = () => page.locator(".av-row .av-title").allInnerTexts();
  const deadline = Date.now() + 5_000;
  while ((await titles()).join("\n") !== wanted) {
    if (Date.now() > deadline) throw new Error(`wanted ${keys}, got: ${await titles()}`);
    await page.waitForTimeout(100);
  }
}

async function sortBy(page: Page, label: string) {
  await page.locator(".av-sort .select").click();
  await page.getByRole("option", { name: label, exact: true }).click();
}

/** Nothing reaches past the page's right edge. */
async function fits(page: Page, selector: string) {
  const width = page.viewportSize()?.width ?? 0;
  for (const el of await page.locator(selector).filter({ visible: true }).all()) {
    const box = await el.boundingBox();
    if (box && box.x + box.width > width + 1) throw new Error(`${selector} is cut off`);
  }
}

/** The session list's own list of archived chats, which the daemon sorts. */
async function walkHistory(page: Page, name: string, restored: string) {
  const tab = page.locator('[aria-label="Sessions"], .tab:has-text("Sessions")');
  await tab.filter({ visible: true }).first().click();
  await page.getByRole("button", { name: "Switch scope" }).click();
  await page.getByText("History", { exact: true }).filter({ visible: true }).last().click();
  await page.locator(".history .select").click();
  await page.getByRole("option", { name: "Name", exact: true }).click();
  await page.locator(".history .sgroup-head").first().waitFor({ state: "detached" });
  await page.waitForTimeout(600);
  const titles = await page.locator(".history-row .srow2-title").allInnerTexts();
  const wanted = titles.toSorted((a, b) => a.localeCompare(b));
  if (titles.length < 2 || titles.join() !== wanted.join()) throw new Error(`history: ${titles}`);
  if (titles.includes(restored)) throw new Error("the restored chat is still in History");
  await page.locator(".history .select").click();
  await page.getByRole("option", { name: "Last active", exact: true }).click();
  await page.locator(".history .sgroup-head").first().waitFor();
  await fits(page, ".history .select, .history-row");
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, `${name}-history.png`) });
}

/** `restored` is the chat this device brings back, `left` those in the Archive before it. */
async function walkArchive(page: Page, name: string, left: string[], restored: string) {
  const shot = (what: string) =>
    page.screenshot({ path: path.join(shots, `${name}-archive-${what}.png`) });
  const title = (key: string) => chats.find((c) => c.key === key)?.title ?? "";
  const row = (key: string) => page.locator(".av-row").filter({ hasText: title(key) });
  await openArchive(page);
  await expectOrder(page, left);
  await page.waitForTimeout(600);
  await fits(page, ".av-row, .av-when, .av-sort, .av-search");
  await shot("list");
  await page.locator(".av-sort .select").click();
  await page.getByRole("option", { name: "Project", exact: true }).waitFor();
  await shot("sort");
  await page.keyboard.press("Escape");
  await sortBy(page, "Name");
  const byName = left.toSorted((a, b) => title(a).localeCompare(title(b)));
  await expectOrder(page, byName);
  // Remembered.
  await page.reload();
  await openArchive(page);
  await expectOrder(page, byName);
  await sortBy(page, "Last active");

  // One that cannot be restored says so, and can still be read and left.
  await row("lost").click();
  await page.locator(".chat-body").getByText("The page is up.").waitFor();
  await page.waitForTimeout(600);
  await fits(page, ".ac-restore .btn");
  await shot("read");
  const restore = page.locator(".ac-restore .btn");
  await restore.click();
  await page.locator(".ac-fail").getByText("no branch was recorded").waitFor();
  await shot("lost");
  await page.getByRole("button", { name: "Back to the archive" }).click();
  await expectOrder(page, left);

  await row(restored).click();
  await page.locator(".chat-body").getByText("The page is up.").waitFor();
  await restore.click();
  await page.locator(".ac-restore .btn.busy").waitFor();
  await shot("restoring");
  // The live chat: no longer the reader, and it takes a prompt.
  await page.locator(".chat.archived").waitFor({ state: "detached" });
  await page.locator(".chat:not(.archived) textarea").first().waitFor();
  await page.locator(".chat-body").getByText("The page is up.").waitFor();
  if (await page.getByText("This session is archived").count()) throw new Error("still archived");
  const folder = chats.find((c) => c.key === restored)?.cwd ?? "";
  if (!existsSync(folder)) throw new Error("the worktree was not recreated");
  await page.waitForTimeout(600);
  await shot("restored");
  const back = page.getByRole("button", { name: "Back", exact: true }).filter({ visible: true });
  if (await back.count()) await back.first().click();
  await openArchive(page);
  await expectOrder(
    page,
    left.filter((k) => k !== restored),
  );
  await walkHistory(page, name, title(restored));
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
  await walkArchive(page, "desktop", ["bar", "sizes", "lost", "kept"], "bar");
  await check(page, "desktop");
  const state = await desktop.storageState();
  const small = await open(await browser.newContext({ ...phone, storageState: state }));
  await walkArchive(small, "phone", ["sizes", "lost", "kept"], "sizes");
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

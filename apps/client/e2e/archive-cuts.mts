// An archived chat with three clean cuts, archived before archives held the conversations before a
// cut, opens as one thread in the Rust client: oldest first, each cut as the live chat draws it.
// Seeds a scratch FROGG_HOME and HOME (an old archive and Claude's own transcripts), runs the Rust
// daemon on them, and opens the chat on a desktop and a phone. Never touches the user's daemons.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   SMOKE_SHOTS=/tmp/archive-cuts node --import tsx apps/client/e2e/archive-cuts.mts
//
// SMOKE_DAEMON_PORT (6825), SMOKE_WEB_PORT (6826), SMOKE_DIST and SMOKE_DAEMON_BIN as needed.
import { spawn, type ChildProcess } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, realpathSync, utimesSync } from "node:fs";
import { readFile, writeFile, mkdtemp, rm } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";
import { chromium, type Page } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dist = path.resolve(process.env.SMOKE_DIST ?? path.join(root, "apps/client/ui/dist"));
const bin = path.resolve(
  process.env.SMOKE_DAEMON_BIN ?? path.join(root, "apps/daemon-rs/target/debug/frogg-daemond"),
);
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6825);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6826);
const shots = path.resolve(process.env.SMOKE_SHOTS ?? path.join(os.tmpdir(), "archive-cuts"));
if ([9999, 9969].some((p) => p === daemonPort || p === webPort)) throw new Error("reserved port");
for (const file of [path.join(dist, "index.html"), bin]) {
  if (!existsSync(file)) throw new Error(`${file} missing: build it first`);
}
const TIMEOUT = 20_000;
const LONG = 130;

const scratch = realpathSync(await mkdtemp(path.join(os.tmpdir(), "frogg-archive-cuts-")));
const froggHome = path.join(scratch, "frogg");
const userHome = path.join(scratch, "home");
const cwd = path.join(userHome, "shop");
const claude = path.join(userHome, ".claude/projects", cwd.replace(/[^a-zA-Z0-9]/g, "-"));
const archive = path.join(froggHome, "archives/wks_cuts");
for (const dir of [cwd, claude, archive, path.join(froggHome, "projects"), shots]) {
  mkdirSync(dir, { recursive: true });
}

// ── the archive ──────────────────────────────────────────────────────────────────────────────

const T0 = Date.parse("2026-12-19T09:00:00.000Z");
const at = (minutes: number) => new Date(T0 + minutes * 60_000).toISOString();
const wrap = (summary: string, prompt: string) =>
  `<clean_cut_summary>\nThis conversation continues earlier work in this workspace. The earlier conversation was ended\nto save tokens (a clean cut) and is not available to you; this is a summary of it. The workspace\nfiles already reflect that work, so read them rather than assuming their contents.\n\n${summary}\n</clean_cut_summary>\n\nThe user's message follows.\n\n${prompt}`;
const summary = (n: number) =>
  `## Goal\nShip the checkout page, part ${n}.\n\n## Done so far\n- **Cart** totals\n- \`tax.rs\` rounding`;
interface Turn {
  user: string;
  reply: string;
}
const turns: Turn[][] = [
  Array.from({ length: LONG }, (_, i) => ({
    user: i === 0 ? "Build the checkout page" : `Checkout step ${i}`,
    reply: `Step ${i} is **done**.`,
  })),
  [{ user: wrap(summary(1), "Now add tax"), reply: "Tax is added in `tax.rs`." }],
  [{ user: wrap(summary(2), "Round it per line"), reply: "Rounded per line." }],
  [{ user: wrap(summary(3), "Write the tests"), reply: "## Tests\n\n- totals\n- rounding" }],
];
const sessions = turns.map((_, i) => `${i + 1}0000000-0000-4000-8000-000000000000`);
const last: { type: string; text: string; at: string }[] = [];
for (const [i, session] of turns.entries()) {
  const lines: string[] = [];
  let end = "";
  for (const [j, turn] of session.entries()) {
    const time = at(1 + i * 60 + j / 10);
    end = time;
    const base = { sessionId: sessions[i], cwd, timestamp: time };
    const content = [
      { type: "text", text: turn.reply },
      { type: "tool_use", id: `tool-${i}-${j}`, name: "Bash", input: { command: "cargo test" } },
    ];
    lines.push(
      JSON.stringify({
        ...base,
        type: "user",
        uuid: `u${i}-${j}`,
        message: { role: "user", content: turn.user },
      }),
      JSON.stringify({
        ...base,
        type: "assistant",
        uuid: `a${i}-${j}`,
        message: { id: `m${i}-${j}`, role: "assistant", content },
      }),
      JSON.stringify({
        ...base,
        type: "user",
        uuid: `r${i}-${j}`,
        toolUseResult: { stdout: "ok", stderr: "" },
        message: {
          role: "user",
          content: [{ type: "tool_result", tool_use_id: `tool-${i}-${j}`, content: "ok" }],
        },
      }),
    );
    if (i === turns.length - 1) {
      last.push({ type: "user_message", text: turn.user, at: time });
      last.push({ type: "assistant_message", text: turn.reply, at: time });
    }
  }
  const file = path.join(claude, `${sessions[i]}.jsonl`);
  await writeFile(file, `${lines.join("\n")}\n`);
  utimesSync(file, new Date(end), new Date(end));
}
const record = {
  id: "agent-cuts",
  provider: "claude",
  cwd,
  title: "Build the checkout page",
  createdAt: at(0),
  updatedAt: at(200),
  workspaceId: "wks_cuts",
  lastStatus: "idle",
  persistence: { provider: "claude", sessionId: sessions[3], nativeHandle: sessions[3] },
};
const workspace = { cwd, branch: "checkout", title: "Checkout" };
const archived = { version: 1, workspaceId: "wks_cuts", archivedAt: at(300), workspace };
const timeline = last.map(({ type, text, at: timestamp }, seq) => ({
  seq,
  timestamp,
  item: { type, text },
}));
await writeFile(
  path.join(archive, "session.json.gz"),
  gzipSync(JSON.stringify({ ...archived, agents: [{ record, timeline }] })),
);
await writeFile(
  path.join(archive, "transcript.json"),
  JSON.stringify({
    ...archived,
    sessions: [
      {
        agentId: record.id,
        title: record.title,
        provider: "claude",
        model: null,
        status: "idle",
        createdAt: record.createdAt,
        messages: last.map((m) => ({
          role: m.type === "user_message" ? "user" : "assistant",
          text: m.text,
          timestamp: m.at,
        })),
      },
    ],
  }),
);
const stamps = { createdAt: at(0), updatedAt: at(300) };
await writeFile(
  path.join(froggHome, "projects/projects.json"),
  JSON.stringify([
    {
      projectId: "prj_shop",
      rootPath: cwd,
      kind: "non_git",
      displayName: "shop",
      ...stamps,
      archivedAt: null,
    },
  ]),
);
await writeFile(
  path.join(froggHome, "projects/workspaces.json"),
  JSON.stringify([
    {
      workspaceId: "wks_cuts",
      projectId: "prj_shop",
      cwd,
      kind: "worktree",
      displayName: "Checkout",
      title: "Build the checkout page",
      branch: "checkout",
      ...stamps,
      archivedAt: at(300),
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

async function openChat(page: Page) {
  await page.locator('[aria-label="Archive"], .tab').filter({ visible: true }).first().waitFor();
  const direct = page.locator('[aria-label="Archive"]').filter({ visible: true });
  if (await direct.count()) await direct.first().click();
  else {
    await page
      .locator(".tab")
      .filter({ hasText: /More|Tools/ })
      .first()
      .click();
    await page.getByText("Archive", { exact: true }).filter({ visible: true }).first().click();
  }
  await page.locator(".av-title").filter({ hasText: "Build the checkout page" }).first().click();
  await page.locator(".chat.archived .ac-cut").first().waitFor({ timeout: TIMEOUT });
}

/** The thread as the reader sees it: a prompt, or a cut. */
async function thread(page: Page): Promise<string[]> {
  return page
    .locator(".chat.archived .chat-body")
    .evaluate((body) =>
      [...body.querySelectorAll(".ac-cut summary, .tl-user-t")].map((e) =>
        e.closest(".ac-cut") ? "cut" : (e.textContent ?? "").trim(),
      ),
    );
}

async function check(page: Page, name: string) {
  const body = page.locator(".chat.archived .chat-body");
  if ((await body.innerText()).includes("<clean_cut_summary>")) throw new Error("raw summary");
  if ((await body.locator(".ac-cut").count()) !== 3) throw new Error("three cuts expected");
  await page.screenshot({ path: path.join(shots, `${name}.png`) });
  await body.locator(".ac-cut summary").last().click();
  await body.locator(".ac-cut-body h2").filter({ hasText: "Goal" }).last().waitFor();
  await page.screenshot({ path: path.join(shots, `${name}-summary.png`) });
  const first = body.getByText("Build the checkout page", { exact: true });
  const row = body.locator(":scope > :not(.tl-earlier)");
  for (let pages = 0; !(await first.count()); pages++) {
    if (pages > 10) throw new Error("the first message never came");
    // What was on screen stays there while the rows above it load.
    const top = await row.first().elementHandle();
    const rows = await body.locator(":scope > :not(.tl-earlier)").count();
    await body.getByRole("button", { name: "Show earlier messages" }).click();
    await page.waitForFunction(
      ([n]) =>
        document.querySelectorAll(".chat.archived .chat-body > :not(.tl-earlier)").length > n,
      [rows],
      { timeout: TIMEOUT },
    );
    await page.waitForTimeout(300);
    const y = (await top?.boundingBox())?.y ?? -1;
    console.log(`[${name}] the row that was first is at y=${y}`);
    if (y < 0 || y > (page.viewportSize()?.height ?? 0)) throw new Error("the view jumped");
  }
  const said = await thread(page);
  console.log(`[${name}] ${said.length} prompts and cuts, ends:`, said.slice(-6));
  const steps = await body.getByText(/^Checkout step \d+$/).allInnerTexts();
  const wanted = Array.from({ length: LONG - 1 }, (_, i) => `Checkout step ${i + 1}`);
  if (steps.join() !== wanted.join()) throw new Error("steps are missing or out of order");
  await first.scrollIntoViewIfNeeded();
  await page.screenshot({ path: path.join(shots, `${name}-start.png`) });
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
  const desktop = await browser.newContext({ viewport: { width: 1440, height: 900 } });
  const phone = { viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true };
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
  await openChat(page);
  await check(page, "desktop");
  const state = await desktop.storageState();
  const small = await open(await browser.newContext({ ...phone, storageState: state }));
  await openChat(small);
  await check(small, "phone");
  // What was found is saved with the archive.
  const saved = JSON.parse(await readFile(path.join(archive, "transcript.json"), "utf8"));
  if (saved.sessions[0].joined !== true) throw new Error("the joined chat was not saved");
  if (problems.length) throw new Error(problems.join("\n"));
  console.log(`passed; screenshots in ${shots}`);
} catch (error) {
  failed = true;
  console.error(error, problems);
  for (const [i, ctx] of browser.contexts().entries()) {
    for (const p of ctx.pages()) await p.screenshot({ path: path.join(shots, `failed-${i}.png`) });
  }
  console.error(daemonOut.join("").slice(-3_000));
} finally {
  await browser.close();
  daemon.kill("SIGTERM");
  web.close();
  await new Promise((r) => setTimeout(r, 1_000));
  await rm(scratch, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);

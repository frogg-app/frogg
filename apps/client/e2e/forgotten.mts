// Forgotten sessions against the Rust daemon in a scratch home, headless: git worktrees made to
// look five days old are listed in the Inbox by what is left to do, snoozed and archived there.
//
//   (cd apps/daemon-rs && cargo build) && (cd apps/client/ui && trunk build)
//   node --import tsx apps/client/e2e/forgotten.mts
//
// Env: SMOKE_DIST, SMOKE_DAEMON_BIN, SMOKE_DAEMON_PORT (6883), SMOKE_WEB_PORT (6884),
// SMOKE_SHOTS (default: the scratch folder, kept).
import { execFileSync, spawn } from "node:child_process";
import { createReadStream, existsSync, mkdirSync, utimesSync, writeFileSync } from "node:fs";
import { mkdtemp } from "node:fs/promises";
import { createServer } from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const dist = path.resolve(process.env.SMOKE_DIST ?? path.join(root, "apps/client/ui/dist"));
const bin = path.resolve(
  process.env.SMOKE_DAEMON_BIN ?? path.join(root, "apps/daemon-rs/target/debug/frogg-daemond"),
);
const daemonPort = Number(process.env.SMOKE_DAEMON_PORT ?? 6883);
const webPort = Number(process.env.SMOKE_WEB_PORT ?? 6884);
const scratch = await mkdtemp(path.join(os.tmpdir(), "frogg-forgotten-"));
const shots = path.resolve(process.env.SMOKE_SHOTS ?? scratch);
const home = path.join(scratch, "frogg");
for (const d of [shots, path.join(scratch, "home"), path.join(home, "projects")]) {
  mkdirSync(d, { recursive: true });
}

const old = new Date(Date.now() - 5 * 86_400_000);
const env: NodeJS.ProcessEnv = { ...process.env, HOME: path.join(scratch, "home") };
for (const k of Object.keys(env)) if (/^(FROGG|CLAUDE|GIT)/.test(k)) delete env[k];
const repo = path.join(scratch, "app");
const git = (cwd: string, ...args: string[]) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.com", ...args], {
    cwd,
    encoding: "utf8",
    env: { ...env, GIT_AUTHOR_DATE: old.toISOString(), GIT_COMMITTER_DATE: old.toISOString() },
  });
const commit = (cwd: string, file: string, body: string) => {
  writeFileSync(path.join(cwd, file), body);
  git(cwd, "add", ".");
  git(cwd, "commit", "-qm", file);
};
mkdirSync(repo);
git(repo, "init", "-qb", "main");
commit(repo, "a.txt", "one");
const names = ["done", "loose", "ahead", "clash"];
const tree = (name: string) => path.join(scratch, name);
for (const n of names) git(repo, "worktree", "add", "-qb", n, tree(n));
commit(tree("ahead"), "new.txt", "new");
commit(tree("clash"), "a.txt", "theirs");
commit(repo, "a.txt", "ours");
writeFileSync(path.join(tree("loose"), "notes.md"), "x");
for (const n of names) {
  const dir = git(tree(n), "rev-parse", "--absolute-git-dir").trim();
  for (const f of [tree(n), path.join(dir, "HEAD"), path.join(dir, "index")]) {
    utimesSync(f, old, old);
  }
}
const stamps = { createdAt: old.toISOString(), updatedAt: old.toISOString(), archivedAt: null };
const project = { projectId: "p", rootPath: repo, kind: "git", displayName: "app", ...stamps };
const workspaces = names.map((n) =>
  Object.assign(
    {
      workspaceId: `wks_${n}`,
      projectId: "p",
      cwd: tree(n),
      kind: "worktree",
      displayName: n,
      title: `Work on ${n}`,
      branch: n,
      worktreeRoot: tree(n),
      baseBranch: "main",
      mainRepoRoot: repo,
    },
    stamps,
  ),
);
writeFileSync(path.join(home, "projects/projects.json"), JSON.stringify([project]));
writeFileSync(path.join(home, "projects/workspaces.json"), JSON.stringify(workspaces));

const MIME: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};
const web = createServer((req, res) => {
  const wanted = path.join(dist, path.normalize(new URL(req.url ?? "/", "http://x").pathname));
  const file = path.extname(wanted) && existsSync(wanted) ? wanted : path.join(dist, "index.html");
  res.writeHead(200, { "content-type": MIME[path.extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(res);
});
await new Promise<void>((done) => web.listen(webPort, "127.0.0.1", () => done()));

const daemonEnv: NodeJS.ProcessEnv = {
  ...env,
  FROGG_HOME: home,
  FROGG_LISTEN: `127.0.0.1:${daemonPort}`,
  FROGG_HOSTNAME: "demo-host",
  FROGG_RELAY_ENABLED: "0",
  FROGG_CORS_ORIGINS: "*",
  FROGG_VOICE: "false",
};
for (const [k, v] of Object.entries(daemonEnv)) {
  if (k.startsWith("FROGG_")) daemonEnv[`FROGG_NEXT_${k.slice("FROGG_".length)}`] = v;
}
const out: string[] = [];
const worker = ["--node", process.execPath, "--worker", path.join(scratch, "worker.js")];
const daemon = spawn(bin, ["--supervise", "--no-worker", ...worker], {
  cwd: scratch,
  env: daemonEnv,
  stdio: ["ignore", "pipe", "pipe"],
});
for (const o of [daemon.stdout, daemon.stderr]) o.on("data", (b: Buffer) => out.push(`${b}`));

const check = (ok: boolean, what: string) => {
  if (!ok) throw new Error(what);
};
const browser = await chromium.launch();
let failed = false;
try {
  const base = `http://127.0.0.1:${daemonPort}`;
  const deadline = Date.now() + 30_000;
  while (
    !(await fetch(`${base}/api/health`).then(
      (r) => r.ok,
      () => false,
    ))
  ) {
    check(Date.now() < deadline && daemon.exitCode === null, "the daemon is not up");
    await new Promise((r) => setTimeout(r, 200));
  }
  const offer = await fetch(`${base}/api/setup/offer`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: "{}",
  });
  const { url: pair } = (await offer.json()) as { url: string };
  const page = await browser.newPage({ viewport: { width: 1200, height: 900 } });
  page.setDefaultTimeout(15_000);
  await page.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
  await page.goto(`http://127.0.0.1:${webPort}/?daemon=127.0.0.1:${daemonPort}`);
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

  // A changed threshold is checked at once instead of at the next hour.
  await page.locator('[aria-label="Settings"]').filter({ visible: true }).first().click();
  await page.getByText("Host", { exact: true }).filter({ visible: true }).first().click();
  await page.getByText("Sessions", { exact: true }).filter({ visible: true }).last().click();
  const row = page.locator(".set-row").filter({ hasText: "Point out forgotten sessions" });
  await row.getByText("After 1 day idle").click();
  await page.getByText("After 3 days idle").last().click();
  await page.waitForTimeout(400);
  await page.screenshot({ path: path.join(shots, "forgotten-setting.png") });

  await page.locator('[aria-label="Inbox"]').filter({ visible: true }).first().click();
  const item = (name: string) => page.locator(".forgotten-row").filter({ hasText: name });
  await item("Work on done").waitFor();
  const text = async (name: string) => (await item(name).innerText()).replace(/\s+/g, " ");
  check((await text("Work on done")).includes("Idle 5d · nothing left to merge into main"), "done");
  check((await text("Work on loose")).includes("1 uncommitted file"), "loose");
  check((await text("Work on loose")).includes("notes.md"), "loose names the file");
  check((await text("Work on ahead")).includes("1 commit not in main · merges cleanly"), "ahead");
  check((await text("Work on clash")).includes("1 commit not in main · conflicts"), "clash");
  await page.screenshot({ path: path.join(shots, "forgotten-inbox.png") });

  await item("Work on ahead").getByText("Snooze").click();
  await item("Work on ahead").waitFor({ state: "detached" });
  await item("Work on done").getByText("Archive").click();
  await item("Work on done").waitFor({ state: "detached" });
  await item("Work on loose").getByText("Archive").click();
  await item("Work on loose").waitFor({ state: "detached" });
  await page.getByText("Its folder is still on disk.").first().waitFor();
  check((await page.getByText("removed").count()) === 0, "a kept folder was called removed");
  check(existsSync(path.join(tree("loose"), "notes.md")), "archiving lost an uncommitted file");
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(shots, "forgotten-after.png") });
  await page.reload();
  await page.locator('[aria-label="Inbox"]').filter({ visible: true }).first().click();
  await item("Work on clash").waitFor();
  check((await page.locator(".forgotten-row").count()) === 1, "a choice did not survive a reload");
  console.log("ok", shots);
} catch (e) {
  failed = true;
  console.error(e, out.join("").slice(-3000));
  const page = browser.contexts()[0]?.pages()[0];
  await page?.screenshot({ path: path.join(shots, "forgotten-failed.png") });
  console.error("shots:", shots);
} finally {
  await browser.close();
  daemon.kill("SIGTERM");
  web.close();
}
process.exit(failed ? 1 : 0);

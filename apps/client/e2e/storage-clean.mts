// Storage › Clean up against a real daemon: opening it scans by itself, one scan feeds every tab,
// single items can be picked, and only those go. Every tick is cleared first, so nothing of the
// machine's own (Docker, temp files) is touched. See plugins-rig.mts.
//
//   (cd apps/daemon-rs && cargo build) && npm run build:server && (cd apps/client/ui && trunk build)
//   PAGES_SHOTS=/tmp/shots node --import tsx apps/client/e2e/storage-clean.mts
//
// Env: PAGES_DAEMON_PORT (6899), PAGES_WEB_PORT (6901), PAGES_DIST, PAGES_SHOTS.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import { pairFirst, run, T } from "./plugins-rig.mjs";

const shots = process.env.PAGES_SHOTS ? path.resolve(process.env.PAGES_SHOTS) : null;
if (shots) mkdirSync(shots, { recursive: true });
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(what);
  console.log(`· ${what}`);
};

await run(
  {
    daemonPort: Number(process.env.PAGES_DAEMON_PORT ?? 6899),
    webPort: Number(process.env.PAGES_WEB_PORT ?? 6901),
    dist: process.env.PAGES_DIST,
    hostEnv: { FROGG_NODE_ENV: "development" },
  },
  async ({ url, host, scratch, context }) => {
    const repo = path.join(scratch, "acme");
    const git = (cwd: string, ...args: string[]) =>
      execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@example.com", ...args], {
        cwd,
        stdio: "pipe",
      });
    const modules = (dir: string) => {
      mkdirSync(path.join(dir, "node_modules/x"), { recursive: true });
      writeFileSync(path.join(dir, "node_modules/x/i.js"), Buffer.alloc(3_000_000, 1));
      return path.join(dir, "node_modules");
    };
    mkdirSync(repo, { recursive: true });
    git(repo, "init", "-q", "-b", "main");
    writeFileSync(path.join(repo, "package.json"), "{}");
    writeFileSync(path.join(repo, ".gitignore"), "node_modules\n");
    git(repo, "add", ".");
    git(repo, "commit", "-qm", "one");
    const tree = path.join(scratch, "acme-side");
    git(repo, "worktree", "add", "-q", "-b", "side", tree);
    const [mine, side] = [modules(repo), modules(tree)];

    const client = new DaemonClient({
      url: `ws://127.0.0.1:${host.port}/ws`,
      clientId: "e2e-storage",
      clientType: "cli",
      password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
      webSocketFactory: (u, options) =>
        new WebSocket(u, options?.protocols, { headers: options?.headers }) as never,
    });
    await client.connect();
    await client.addProject(repo);

    const page = await (await context()).newPage();
    await pairFirst(page, url, host);
    await page.locator('[aria-label="Storage"]').filter({ visible: true }).first().click();
    const state = page.locator(".sto-state");
    await state.filter({ hasText: "Scanned just now" }).waitFor({ timeout: 90_000 });
    check(true, "opening Storage scans by itself");
    const tab = (name: string) => page.locator(".sto-tabs .seg-opt").filter({ hasText: name });
    await tab("Worktrees").click();
    await page.locator(".sto-wt").getByText("acme-side").first().waitFor({ timeout: T });
    await tab("Clean up").click();

    await page.getByRole("button", { name: "None", exact: true }).click();
    const clean = page.getByRole("button", { name: "Clean selected" });
    check(await clean.isDisabled(), "nothing ticked, nothing to clean");
    await page.locator(".sto-an-open").filter({ hasText: "node_modules" }).click();
    // The worktree was made seconds ago, so the host counts it as in use but idle.
    const items = page.locator(".sto-an-item");
    await items.first().waitFor({ timeout: T });
    check((await items.count()) === 2, "both build folders are listed on their own");
    await items.filter({ hasText: "acme-side" }).locator("input").check();
    if (shots) await page.screenshot({ path: path.join(shots, "clean-real.png") });
    await clean.click();
    await page
      .locator(".pn-confirm")
      .getByRole("button", { name: /^Remove/ })
      .click();
    await page.locator(".sto-an-done").getByText("1 removed").waitFor({ timeout: 60_000 });
    check(!existsSync(side) && existsSync(mine), "only the ticked folder is gone");
    await state.filter({ hasText: "Scanned just now" }).waitFor({ timeout: 90_000 });
    check((await items.filter({ hasText: "acme-side" }).count()) === 0, "it left the list");
    await client.close();
  },
);

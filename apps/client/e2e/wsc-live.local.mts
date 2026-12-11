// Throwaway live check for workspace cleanup (not committed). STAGE=pair|toast|restore.
import { createReadStream, existsSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import path from "node:path";
import { chromium, type Page } from "playwright";

const root = "/home/frogg/.frogg-next/worktrees/fb-ws-cleanup";
const dist = path.join(root, "apps/client/ui/dist");
const SHOTS = "/tmp/ws-cleanup-shots";
const STATE = "/tmp/wsc-live/browser-state.json";
const stage = process.env.STAGE ?? "pair";
const log = (m: string) => console.log(`[wsc ${stage}] ${m}`);

function csp(html: string): string {
  const conf = JSON.parse(
    readFileSync(path.join(root, "apps/client/src-tauri/tauri.conf.json"), "utf8"),
  );
  const { csp: policy, dangerousDisableAssetCspModification: off = false } = conf.app.security;
  const untouched = (d: string) => off === true || (Array.isArray(off) && off.includes(d));
  const hashes = (tag: string) =>
    [...html.matchAll(new RegExp(`<${tag}(?![^>]*\\bsrc=)[^>]*>([\\s\\S]*?)</${tag}>`, "g"))]
      .map((m) => m[1])
      .filter((b) => b.trim() !== "")
      .map((b) => `'sha256-${createHash("sha256").update(b).digest("base64")}'`);
  return (policy as string)
    .split(";")
    .map((d) => d.trim())
    .map((d) => {
      const name = d.split(/\s+/)[0];
      const tag = ({ "script-src": "script", "style-src": "style" } as Record<string, string>)[
        name
      ];
      return !tag || untouched(name) ? d : [d, ...hashes(tag)].join(" ");
    })
    .join("; ");
}

const policy = csp(readFileSync(path.join(dist, "index.html"), "utf8"));
const web = createServer((req, res) => {
  const url = new URL(req.url ?? "/", "http://x");
  let file = path.join(dist, decodeURIComponent(url.pathname));
  if (!file.startsWith(dist) || !existsSync(file) || statSync(file).isDirectory())
    file = path.join(dist, "index.html");
  const ext = path.extname(file);
  const type =
    {
      ".html": "text/html; charset=utf-8",
      ".js": "text/javascript",
      ".wasm": "application/wasm",
      ".css": "text/css",
      ".svg": "image/svg+xml",
      ".png": "image/png",
      ".woff2": "font/woff2",
      ".json": "application/json",
    }[ext] ?? "application/octet-stream";
  res.writeHead(200, {
    "content-type": type,
    ...(type.startsWith("text/html") ? { "content-security-policy": policy } : {}),
  });
  createReadStream(file).pipe(res);
});
await new Promise<void>((r) => web.listen(6816, "127.0.0.1", () => r()));

const browser = await chromium.launch();
const ctx = await browser.newContext({
  viewport: { width: 1440, height: 900 },
  ...(stage !== "pair" && existsSync(STATE) ? { storageState: STATE } : {}),
});
await ctx.route("https://api.github.com/**", (r) => r.fulfill({ json: [] }));
const page = await ctx.newPage();
page.on("pageerror", (e) => log(`pageerror: ${e.message}`));
page.on("console", (m) => log(`console.${m.type()}: ${m.text().slice(0, 300)}`));
page.on("crash", () => log("CRASH at " + new Date().toISOString()));
const shot = (n: string) => page.screenshot({ path: path.join(SHOTS, `${n}.png`) });

async function openTool(p: Page, label: string) {
  await p
    .locator(`[aria-label="${label}"], .snav, .col-search`)
    .filter({ visible: true })
    .first()
    .waitFor({ timeout: 20_000 });
  const direct = p.locator(`[aria-label="${label}"]`).filter({ visible: true });
  if (await direct.count()) return direct.first().click();
  await p.keyboard.press("Control+k");
  await p.locator(".palette-input").fill(label);
  await p.locator(".palette-row").filter({ hasText: label }).first().click();
}

try {
  await page.goto("http://127.0.0.1:6816/?daemon=127.0.0.1:6815");
  if (stage === "pair") {
    const offer = await fetch("http://127.0.0.1:6815/api/setup/offer", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{}",
    });
    const pairUrl = String(((await offer.json()) as { url: string }).url);
    await page.getByText("Welcome to Frogg").waitFor({ timeout: 30_000 });
    await page.locator(".ob-choice").filter({ hasText: "Expert" }).click();
    await page.getByRole("button", { name: "Continue" }).click();
    await page.locator(".ob-choice").first().click();
    await page.getByRole("button", { name: "Continue" }).click();
    await page.getByRole("button", { name: "Pair with a code or link" }).click();
    const input = page.getByPlaceholder(/frogg:\/\/pair/).first();
    await input.fill(pairUrl);
    await page.getByRole("button", { name: "Pair", exact: true }).click();
    await input.waitFor({ state: "detached", timeout: 20_000 });
    await page.locator(".ob-state.ok").first().waitFor({ timeout: 20_000 });
    await page.getByRole("button", { name: "Skip setup" }).click();
    await page.locator(".ob-title").waitFor({ state: "detached", timeout: 20_000 });
    await page.waitForTimeout(1500);
    await ctx.storageState({ path: STATE });
    await shot("00-paired");
    log("paired");
  }
  if (stage === "toast") {
    writeFileSync(
      "/tmp/wsc-live/fakegh/state.json",
      JSON.stringify({ branch: "fix-login", merged: true }),
    );
    const toast = page.locator(".toast").filter({ hasText: "Merged. Remove this workspace?" });
    await toast.first().waitFor({ timeout: 180_000 });
    await page.waitForTimeout(900);
    await shot("01-merge-toast");
    await toast.first().screenshot({ path: path.join(SHOTS, "01-merge-toast-closeup.png") });
    log(`toast: ${(await toast.first().innerText()).replace(/\n/g, " | ")}`);
    if (process.env.KEEP === "1") {
      await toast.getByRole("button", { name: "Keep" }).click();
      log("clicked Keep");
    } else {
      await toast.getByRole("button", { name: "Remove" }).click();
      const done = page
        .locator(".toast")
        .filter({ hasText: /Workspace removed|checkout kept|Couldn't remove|checkout stayed/ });
      await done.first().waitFor({ timeout: 120_000 });
      log(`result: ${(await done.first().innerText()).replace(/\n/g, " | ")}`);
      await page.waitForTimeout(600);
      await shot("02-removed-toast");
    }
  }
  if (stage === "settings") {
    await openTool(page, "Settings");
    await page.locator(".set-nav-item").filter({ hasText: "Automation" }).first().click();
    await page.getByText("Offer to remove merged workspaces").waitFor({ timeout: 20_000 });
    await page.waitForTimeout(800);
    await shot("03-settings-automation");
    log("settings shown");
  }
  if (stage === "restore") {
    await openTool(page, "Archive");
    const restore = page.locator("button.av-act.primary").filter({ hasText: "Restore" });
    await page.waitForTimeout(2000);
    await page
      .getByText(/^Shelved/)
      .first()
      .click()
      .catch(() => undefined);
    await page.waitForTimeout(800);
    await shot("04-archive-list");
    const n = await restore.count();
    log(`restore buttons: ${n}`);
    if (n === 0) {
      // Rows may need selecting first.
      await page
        .getByText("Fix the login bug")
        .first()
        .click()
        .catch(() => undefined);
      await page
        .getByText("fix-login")
        .first()
        .click()
        .catch(() => undefined);
      await page.waitForTimeout(800);
    }
    await restore.first().click();
    await page.waitForTimeout(8000);
    await shot("05-restored");
    log("restore clicked");
  }
} catch (e) {
  log(`FAILED: ${(e as Error).message}`);
  await shot(`fail-${stage}`).catch(() => undefined);
  process.exitCode = 1;
} finally {
  await browser.close();
  web.close();
}

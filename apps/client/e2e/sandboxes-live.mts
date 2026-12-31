// Sandboxes for real: a daemon of its own, a real container and the real client in a browser, as
// the owner who makes one and as the person who signs in to it. The provider is played here, so
// no account or key is used, and no tunnel is opened.
//
//   (cd apps/client/ui && FROGG_BRAND_DIR=<a brand with guestAccess.enabled> trunk build)
//   deploy/docker/sandbox/build.sh --daemon <frogg-daemond> --web apps/client/ui/dist --tag <image>
//   DAEMON=<frogg-daemond> IMAGE=<image> CLAUDE=<folder with claude> SHOTS=/tmp/shots \
//     node --import tsx apps/client/e2e/sandboxes-live.mts
//
// DAEMON must be built with the same brand. BUNDLE is an unpacked daemon bundle, for its Node and
// worker (default: the installed Frogg Next). Removes the containers it makes, by name.
import { execFileSync, spawn } from "node:child_process";
import {
  cpSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type Page } from "playwright";

type Json = Record<string, unknown>;
const need = (name: string) => {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set`);
  return value;
};
const here = path.dirname(fileURLToPath(import.meta.url));
const dist = process.env.DIST ?? path.join(here, "../ui/dist");
const bundle = process.env.BUNDLE ?? `${process.env.HOME}/.local/share/frogg-next/current`;
const shots = process.env.SHOTS ?? "/tmp/sandbox-live-shots";
mkdirSync(shots, { recursive: true });
const T = 60_000;
const DAEMON_PORT = 19_777;
const PAGE_PORT = 19_778;
const ANSWER = "The checkout total is right now.";

let failed = 0;
function check(ok: unknown, what: string) {
  console.log(`${ok ? "ok    " : "FAILED"} ${what}`);
  if (!ok) failed++;
}

const root = mkdtempSync(path.join(tmpdir(), "sandbox-live-"));
const put = (name: string, value: unknown) => {
  mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
  writeFileSync(path.join(root, name), typeof value === "string" ? value : JSON.stringify(value));
};

// The provider.
const seen: { model: unknown; effort: unknown; key: unknown }[] = [];
const provider = createServer((req, res) => {
  let text = "";
  req.on("data", (d) => (text += d));
  req.on("end", () => {
    if (req.method !== "POST") return res.writeHead(200).end();
    const body = JSON.parse(text || "{}") as Json;
    const effort = (body.output_config as Json | undefined)?.effort;
    seen.push({ model: body.model, effort, key: req.headers["x-api-key"] });
    const events: Json[] = [
      {
        type: "message_start",
        message: {
          id: "m",
          type: "message",
          role: "assistant",
          model: body.model,
          content: [],
          stop_reason: null,
          usage: { input_tokens: 1, output_tokens: 1 },
        },
      },
      {
        type: "content_block_start",
        index: 0,
        content_block: { type: "text", text: "" },
      },
      {
        type: "content_block_delta",
        index: 0,
        delta: { type: "text_delta", text: ANSWER },
      },
      { type: "content_block_stop", index: 0 },
      {
        type: "message_delta",
        delta: { stop_reason: "end_turn" },
        usage: { output_tokens: 9 },
      },
      { type: "message_stop" },
    ];
    res.writeHead(200, { "content-type": "text/event-stream" });
    res.end(events.map((e) => `event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`).join(""));
  });
});
await new Promise<void>((r) => provider.listen(0, "127.0.0.1", r));
const providerPort = (provider.address() as { port: number }).port;

// The host.
const repo = path.join(root, "web-shop");
put("web-shop/total.ts", "export const total = 1;\n");
execFileSync(
  "sh",
  ["-ec", "git init -q; git add .; git -c user.name=o -c user.email=o@example.com commit -qm one"],
  { cwd: repo },
);
const at = "2026-01-01T00:00:00.000Z";
put("home/projects/projects.json", [
  {
    projectId: "p",
    rootPath: repo,
    kind: "git",
    displayName: "web-shop",
    createdAt: at,
    updatedAt: at,
    archivedAt: null,
  },
]);
put("home/config.json", {
  daemon: { cors: { allowedOrigins: [`http://127.0.0.1:${PAGE_PORT}`] } },
  agents: {
    providers: {
      claude: {
        params: { noCost: true },
        env: {
          ANTHROPIC_API_KEY: "HOSTKEY",
          ANTHROPIC_BASE_URL: `http://127.0.0.1:${providerPort}`,
        },
      },
    },
  },
});
const log = openSync(path.join(root, "daemon.log"), "w");
const daemon = spawn(
  need("DAEMON"),
  [
    "--supervise",
    "--no-worker",
    "--node",
    `${bundle}/node/bin/node`,
    "--worker",
    `${bundle}/daemon/packages/server/dist/server/server/daemon-worker.js`,
  ],
  {
    stdio: ["ignore", log, log],
    env: {
      PATH: `${need("CLAUDE")}:/usr/bin:/bin`,
      HOME: path.join(root, "user"),
      FROGG_HOME: path.join(root, "home"),
      FROGG_LISTEN: `127.0.0.1:${DAEMON_PORT}`,
      FROGG_WEB_UI_ENABLED: "false",
      FROGG_SANDBOX_IMAGE: need("IMAGE"),
    },
  },
);
mkdirSync(path.join(root, "user"), { recursive: true });

// The owner's client.
const MIME: Record<string, string> = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
};
const files = createServer((req, res) => {
  const name = (req.url ?? "/").split("?")[0];
  try {
    const file = path.join(dist, name === "/" ? "index.html" : name);
    res.setHeader("content-type", MIME[path.extname(file)] ?? "application/octet-stream");
    res.end(readFileSync(file));
  } catch {
    res.writeHead(404).end();
  }
});
await new Promise<void>((r) => files.listen(PAGE_PORT, "127.0.0.1", r));

const browser = await chromium.launch();
const errors: string[] = [];
const open = async (phone: boolean) => {
  const ctx = await browser.newContext({
    viewport: phone ? { width: 390, height: 844 } : { width: 1440, height: 900 },
    hasTouch: phone,
    isMobile: phone,
    permissions: ["clipboard-read", "clipboard-write"],
  });
  ctx.setDefaultTimeout(T);
  const page = await ctx.newPage();
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => m.text().includes("panicked") && errors.push(m.text().slice(0, 500)));
  return page;
};
const shot = async (page: Page, name: string, phone: boolean) => {
  if (!phone) await page.mouse.move(1_300, 870);
  await page.waitForTimeout(600);
  await page.screenshot({
    path: path.join(shots, `${name}-${phone ? "phone" : "desktop"}.png`),
  });
};

/** Pictures every open page of a walk that failed, and closes them. */
async function leave(phone: boolean) {
  const size = phone ? "phone" : "desktop";
  for (const [i, ctx] of browser.contexts().entries()) {
    for (const page of ctx.pages())
      await page.screenshot({
        path: path.join(shots, `failed-${size}-${i}.png`),
      });
    await ctx.close();
  }
}

async function owner(phone: boolean) {
  const page = await open(phone);
  const token = readFileSync(path.join(root, "home/local-token"), "utf8").trim();
  await page.addInitScript(
    ([password, port]) => {
      if (localStorage.getItem("seeded")) return;
      localStorage.setItem("seeded", "1");
      localStorage.setItem("frogg.next.onboarding", JSON.stringify({ status: "finished" }));
      const host = {
        id: "h1",
        name: "Studio",
        endpoint: `127.0.0.1:${port}`,
        password,
      };
      localStorage.setItem(
        "frogg-next.hosts.v1",
        JSON.stringify({ hosts: [host], activeId: "h1" }),
      );
    },
    [token, DAEMON_PORT] as const,
  );
  await page.goto(`http://127.0.0.1:${PAGE_PORT}/`);
  return page;
}

async function devices(page: Page, phone: boolean) {
  await page.waitForTimeout(3_000);
  if (phone) {
    await page.locator(".tab").last().click();
    const settings = page.getByText("Settings", { exact: true }).last();
    if (await settings.isVisible()) await settings.click();
  } else {
    await page.keyboard.press("Control+k");
    await page.locator(".palette-input").fill("Settings: Devices");
    await page.keyboard.press("Enter");
  }
  const button = page.getByRole("button", { name: "New sandbox" });
  const there = await button.waitFor({ timeout: 4_000 }).then(
    () => true,
    () => false,
  );
  if (!there) {
    await page
      .getByRole("button", { name: "Host", exact: true })
      .or(page.getByRole("tab", { name: "Host" }))
      .first()
      .click();
    await page.getByText("Profile & devices").first().click();
    await button.waitFor();
  }
  return button;
}

async function walk(phone: boolean) {
  const size = phone ? "phone" : "desktop";
  const page = await owner(phone);
  await (await devices(page, phone)).click();
  const sheet = page.locator(".sheet");
  await sheet.locator(".gst-prov.on").waitFor();
  await shot(page, "1-dialog", phone);
  const link = sheet
    .locator("label, .gst-row, .set-row")
    .filter({ hasText: "Public link" })
    .getByRole("switch")
    .first();
  if ((await link.getAttribute("aria-checked")) !== "false") await link.click();
  await sheet.locator(".sheet-body").evaluate((e) => e.scrollTo(0, 9_999));
  await shot(page, "2-dialog-end", phone);
  const inputs = sheet.locator("input");
  const values = await inputs.evaluateAll((all) => all.map((e) => (e as HTMLInputElement).value));
  await page.getByRole("button", { name: "Create sandbox" }).click();
  await page.getByText(/ is ready/).waitFor({ timeout: 120_000 });
  await shot(page, "3-ready", phone);
  const text = await sheet.innerText();
  const all = [
    ...values,
    ...(await inputs.evaluateAll((l) => l.map((e) => (e as HTMLInputElement).value))),
    ...text.split(/\s+/),
  ];
  const url = all.find((v) => /^https?:\/\//.test(v)) ?? "";
  check(/^http:\/\/[^/]*:\d+/.test(url), `${size}: the owner's client made a sandbox: ${url}`);
  const guests = JSON.parse(
    readFileSync(path.join(root, "home/guests/guests.json"), "utf8"),
  ) as Json[];
  const made = guests.at(-1) as Json;
  const username = String(made.username);
  const password = /· (\S+)/.exec(text)?.[1] ?? "";
  check(JSON.stringify(made.grants).includes("key:claude"), `${size}: with the owner's API key`);
  await page.keyboard.press("Escape");
  await page
    .getByRole("button", { name: /Done|Close/ })
    .first()
    .click({ timeout: 2_000 })
    .catch(() => {});

  // The other side.
  const guest = await open(phone);
  await guest.goto(url);
  await guest.locator("#username").waitFor();
  await shot(guest, "4-sign-in", phone);
  await guest.locator("#username").fill(username);
  await guest.locator("#password, input[type=password]").first().fill("wrong password");
  await guest.keyboard.press("Enter");
  await guest.getByText("That username or password isn't right.").waitFor();
  check(true, `${size}: a wrong password stays outside`);
  await guest.locator("#username").fill(username);
  await guest.locator("#password, input[type=password]").first().fill(password);
  await guest.keyboard.press("Enter");
  await guest.locator(".guest-bar").waitFor();
  check(true, `${size}: one sign-in opens the sandbox`);
  await shot(guest, "5-inside", phone);
  await guest.locator(".guest-note").getByRole("button", { name: "New chat" }).click();
  const composer = guest
    .locator("textarea, [contenteditable=true]")
    .filter({ visible: true })
    .first();
  await composer.waitFor();
  await shot(guest, "5-new-chat", phone);
  check(
    (await guest
      .locator(".rail, .tab, .tb-host, .status-bar")
      .filter({ visible: true })
      .count()) === 0,
    `${size}: nothing of a full client shows`,
  );
  await composer.fill("Is the checkout total right?");
  if (phone) await guest.getByRole("button", { name: "Start chat" }).click();
  else await guest.keyboard.press("Enter");
  await guest.getByText(ANSWER).first().waitFor();
  check(true, `${size}: the agent answers`);
  await shot(guest, "6-chat", phone);
  await guest.reload();
  await guest.locator(".guest-bar").waitFor();
  check(true, `${size}: a reload stays signed in`);

  // Sign out.
  await guest.locator(".guest-user").click();
  await guest.waitForTimeout(500);
  await shot(guest, "7-menu", phone);
  await guest
    .getByText(/Sign out/)
    .last()
    .click();
  const sure = guest.locator(".sheet").getByRole("button", { name: /Sign out/ });
  if (await sure.isVisible().catch(() => false)) await sure.click();
  await guest.waitForTimeout(3_000);
  await guest.goto(url);
  const out = await guest
    .locator("#username")
    .waitFor({ timeout: 10_000 })
    .then(
      () => true,
      () => false,
    );
  check(out, `${size}: signing out asks for the password again`);
  await shot(guest, "8-signed-out", phone);

  // The owner stops, starts and removes it.
  const row = page.locator(".gst").filter({ hasText: username }).first();
  await row.scrollIntoViewIfNeeded();
  await shot(page, "9-list", phone);
  await row.getByRole("button", { name: "Stop" }).click();
  await row.getByRole("button", { name: "Start", exact: true }).waitFor();
  check(
    await fetch(url).then(
      () => false,
      () => true,
    ),
    `${size}: stopped, the page is gone`,
  );
  await row.getByRole("button", { name: "Start", exact: true }).click();
  await row.getByRole("button", { name: "Stop" }).waitFor({ timeout: 120_000 });
  let back = false;
  for (let i = 0; i < 120 && !back; i++) {
    back = await fetch(url, { headers: { accept: "text/html" } }).then(
      (r) => r.ok,
      () => false,
    );
    await page.waitForTimeout(500);
  }
  check(back, `${size}: started, it is back at the same address`);
  await row.getByRole("button", { name: "Remove…" }).click();
  await shot(page, "10-remove", phone);
  await page.getByRole("button", { name: "Remove and delete copy" }).click();
  await row.waitFor({ state: "detached" });
  const left = JSON.parse(
    readFileSync(path.join(root, "home/guests/guests.json"), "utf8"),
  ) as Json[];
  check(!left.some((g) => g.id === made.id), `${size}: removed`);
  await guest.context().close();
  await page.context().close();
}

try {
  for (let i = 0; i < 60; i++) {
    if (
      await fetch(`http://127.0.0.1:${DAEMON_PORT}/api/health`).then(
        (r) => r.ok,
        () => false,
      )
    )
      break;
    await new Promise((r) => setTimeout(r, 500));
  }
  for (const phone of [false, true]) {
    try {
      await walk(phone);
    } catch (error) {
      check(false, `${phone ? "phone" : "desktop"}: ${String(error).slice(0, 700)}`);
      await leave(phone);
    }
  }
  check(
    seen.length > 0 && seen.every((s) => s.key === "HOSTKEY"),
    `the provider got the real key: ${JSON.stringify([
      ...new Set(seen.map((s) => `${s.model} ${s.effort}`)),
    ])}`,
  );
  check(errors.length === 0, `no errors in the pages ${errors.join(" | ")}`);
} finally {
  await browser.close();
  daemon.kill("SIGTERM");
  await new Promise((r) => setTimeout(r, 5_000));
  const names = execFileSync("docker", ["ps", "-a", "--format", "{{.Names}} {{.Image}}"])
    .toString()
    .split("\n");
  for (const line of names) {
    const [name, image] = line.split(" ");
    if (name.startsWith("frogg-sandbox-") && image === need("IMAGE"))
      execFileSync("docker", ["rm", "-f", name]);
  }
  cpSync(path.join(root, "daemon.log"), path.join(shots, "daemon.log"));
  rmSync(root, { recursive: true, force: true });
}
process.exit(failed ? 1 : 0);

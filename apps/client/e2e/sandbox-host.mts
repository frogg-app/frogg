// What the live sandbox tests share: a provider played here, a daemon of its own with a project,
// the owner's client, and browsers. Importing it starts all but the daemon.
import { execFileSync, spawn, spawnSync, type ChildProcess } from "node:child_process";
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

export type Json = Record<string, unknown>;
export const need = (name: string) => {
  const value = process.env[name];
  if (!value) throw new Error(`${name} is not set`);
  return value;
};
const here = path.dirname(fileURLToPath(import.meta.url));
const dist = process.env.DIST ?? path.join(here, "../ui/dist");
const bundle = process.env.BUNDLE ?? `${process.env.HOME}/.local/share/frogg-next/current`;
export const shots = process.env.SHOTS ?? "/tmp/sandbox-live-shots";
mkdirSync(shots, { recursive: true });
export const T = 60_000;
export const DAEMON_PORT = 19_777;
export const PAGE_PORT = 19_778;
export const ANSWER = "The checkout total is right now.";

let failed = 0;
export const failures = () => failed;
export function check(ok: unknown, what: string) {
  console.log(`${ok ? "ok    " : "FAILED"} ${what}`);
  if (!ok) failed++;
}

export const root = mkdtempSync(path.join(tmpdir(), "sandbox-live-"));
export const put = (name: string, value: unknown) => {
  mkdirSync(path.dirname(path.join(root, name)), { recursive: true });
  writeFileSync(path.join(root, name), typeof value === "string" ? value : JSON.stringify(value));
};

// The provider.
export const seen: { model: unknown; effort: unknown; key: unknown }[] = [];
const provider = createServer((req, res) => {
  let text = "";
  req.on("data", (d) => (text += d));
  req.on("end", () => {
    if (req.method !== "POST") return res.writeHead(200).end();
    const body = JSON.parse(text || "{}") as Json;
    const effort = (body.output_config as Json | undefined)?.effort;
    seen.push({ model: body.model, effort, key: req.headers["x-api-key"] });
    // Asked to fail, as for a model that is not there.
    if (text.includes("FAIL please"))
      return res
        .writeHead(404, { "content-type": "application/json" })
        .end(
          JSON.stringify({ type: "error", error: { type: "not_found_error", message: "model" } }),
        );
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
const log = openSync(path.join(root, "daemon.log"), "a");
mkdirSync(path.join(root, "user"), { recursive: true });
let daemon: ChildProcess | undefined;

/** Starts the daemon and waits until it answers. `tools` is a folder of programs it finds first. */
export async function startDaemon(extra: Record<string, string> = {}, tools = "") {
  daemon = spawn(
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
        PATH: `${tools ? `${tools}:` : ""}${need("CLAUDE")}:/usr/bin:/bin`,
        HOME: path.join(root, "user"),
        FROGG_HOME: path.join(root, "home"),
        FROGG_LISTEN: `127.0.0.1:${DAEMON_PORT}`,
        FROGG_WEB_UI_ENABLED: "false",
        FROGG_SANDBOX_IMAGE: need("IMAGE"),
        ...extra,
      },
    },
  );
  for (let i = 0; i < 60; i++) {
    const up = await fetch(`http://127.0.0.1:${DAEMON_PORT}/api/health`).then(
      (r) => r.ok,
      () => false,
    );
    if (up) return;
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error("the daemon did not start");
}

export async function stopDaemon(signal: NodeJS.Signals = "SIGTERM") {
  const gone = daemon;
  daemon = undefined;
  if (!gone || gone.exitCode !== null) return;
  const ended = new Promise((r) => gone.once("exit", r));
  gone.kill(signal);
  await Promise.race([ended, new Promise((r) => setTimeout(r, 15_000))]);
}

/** The sandboxes as the daemon keeps them. */
export const sandboxes = () =>
  JSON.parse(readFileSync(path.join(root, "home/guests/guests.json"), "utf8")) as Json[];

/** Stops everything, removes the containers made here and leaves the log with the pictures. */
export async function finish() {
  await browser.close();
  await stopDaemon();
  const names = execFileSync("docker", ["ps", "-a", "--format", "{{.Names}} {{.Image}}"]);
  for (const line of names.toString().split("\n")) {
    const [name, image] = line.split(" ");
    if (name.startsWith("frogg-sandbox-") && image === need("IMAGE"))
      // The daemon may be removing it at this moment.
      spawnSync("docker", ["rm", "-f", name]);
  }
  cpSync(path.join(root, "home/daemon.log"), path.join(shots, "daemon.log"));
  rmSync(root, { recursive: true, force: true });
}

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

export const browser = await chromium.launch({
  args: (process.env.HOSTS ?? "").split(",").filter(Boolean).length
    ? [`--host-resolver-rules=${process.env.HOSTS}`]
    : [],
});
export const errors: string[] = [];
export const open = async (phone: boolean) => {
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
export const shot = async (page: Page, name: string, phone: boolean) => {
  if (!phone) await page.mouse.move(1_300, 870);
  await page.waitForTimeout(600);
  await page.screenshot({
    path: path.join(shots, `${name}-${phone ? "phone" : "desktop"}.png`),
  });
};

/** Pictures every open page of a walk that failed, and closes them. */
export async function leave(phone: boolean) {
  const size = phone ? "phone" : "desktop";
  for (const [i, ctx] of browser.contexts().entries()) {
    for (const page of ctx.pages())
      await page.screenshot({
        path: path.join(shots, `failed-${size}-${i}.png`),
      });
    await ctx.close();
  }
}

export async function owner(phone: boolean) {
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

export async function devices(page: Page, phone: boolean) {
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

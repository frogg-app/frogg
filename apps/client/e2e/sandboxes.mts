// Sandboxes on both sides against a daemon played by this file: the owner's "New sandbox" dialog
// and Settings › Devices, and what someone signed in to a sandbox sees. No daemon is started.
//
//   (cd apps/client/ui && FROGG_BRAND_DIR=<a brand with guestAccess.enabled> trunk build)
//   SHOTS=/tmp/shots node --import tsx apps/client/e2e/sandboxes.mts
//
// Env: SHOTS (screenshots, optional), DIST, THEMES (comma separated, for a shot of each side in
// them), THEMES_ONLY=1 (just those), BRAND_OFF=1 (the
// bundle was built for a brand without them).
import { mkdirSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import type { AddressInfo } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, type BrowserContext, type Page } from "playwright";

type Json = Record<string, unknown>;
const here = path.dirname(fileURLToPath(import.meta.url));
const dist = process.env.DIST ?? path.join(here, "../ui/dist");
const shots = process.env.SHOTS;
if (shots) mkdirSync(shots, { recursive: true });
const T = 15_000;

function check(ok: unknown, what: string) {
  if (!ok) throw new Error(what);
  console.log(`· ${what}`);
}

const MIME: Record<string, string> = {
  ".html": "text/html",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".css": "text/css",
};
const NOW = "2026-12-31T09:00:00.000Z";
const level = (id: string, label: string) => ({ id, label });
const EFFORTS = [
  level("off", "Off"),
  level("low", "Low"),
  level("medium", "Medium"),
  level("high", "High"),
  level("max", "Max"),
];
const providerEntry = (id: string, label: string, models: Json[]) => ({
  provider: id,
  label,
  status: "ready",
  enabled: true,
  models: models.map((m) => ({ provider: id, ...m })),
});
const SNAPSHOT = [
  providerEntry("claude", "Claude Code", [
    { id: "opus", label: "Opus 5.5", isDefault: true, thinkingOptions: EFFORTS },
    { id: "sonnet", label: "Sonnet 5", thinkingOptions: EFFORTS, defaultThinkingOptionId: "max" },
    { id: "haiku", label: "Haiku 5" },
  ]),
  providerEntry("codex", "Codex", [
    { id: "gpt", label: "GPT-6", isDefault: true, thinkingOptions: EFFORTS.slice(1, 4) },
  ]),
  providerEntry("copilot", "Copilot", [{ id: "cp", label: "Copilot" }]),
  providerEntry("antigravity", "Antigravity", [{ id: "g", label: "Gemini 4 Pro" }]),
  providerEntry("opencode", "OpenCode", [{ id: "local", label: "Qwen 4 (local)" }]),
];
const account = (p: string, id: string, name: string, authKind: string, extra: Json = {}) => ({
  id,
  provider: p,
  name,
  configDir: "/x",
  linkedFolders: [],
  createdAt: NOW,
  authenticated: true,
  isActive: false,
  authKind,
  ...extra,
});
const ACCOUNTS = [
  account("claude", "a1", "Personal", "subscription", { isActive: true }),
  account("claude", "a2", "Old laptop", "subscription", { authenticated: false }),
  account("codex", "c1", "Plus", "subscription", { isActive: true }),
];
const KEYS = [
  account("claude", "key:claude", "ANTHROPIC_API_KEY", "apiKey"),
  account("opencode", "key:opencode", "Ollama", "local"),
];
const project = {
  projectKey: "p1",
  projectName: "web-shop",
  checkout: {
    isGit: true,
    cwd: "/srv/web-shop",
    currentBranch: "main",
    isFroggOwnedWorktree: false,
  },
};
const agent = (id: string, title: string, extra: Json = {}) => ({
  id,
  provider: "claude",
  cwd: "/srv/web-shop",
  model: "opus",
  thinkingOptionId: "high",
  createdAt: NOW,
  updatedAt: NOW,
  lastUserMessageAt: NOW,
  status: "idle",
  capabilities: {
    supportsStreaming: true,
    supportsSessionPersistence: true,
    supportsDynamicModes: true,
    supportsMcpServers: true,
    supportsReasoningStream: true,
    supportsToolInvocations: true,
    supportsRewindConversation: false,
    supportsRewindFiles: false,
    supportsRewindBoth: false,
  },
  currentModeId: "default",
  availableModes: [{ id: "default", label: "Ask first" }],
  pendingPermissions: [],
  persistence: null,
  title,
  labels: {},
  ...extra,
});
const AGENTS = [
  agent("s1", "Fix checkout total"),
  agent("s2", "Landing page copy", { updatedAt: "2026-12-30T09:00:00.000Z" }),
];
const ITEMS = [
  {
    type: "user_message",
    messageId: "m1",
    text: "The checkout total is wrong when a discount code is used. Can you find out why?",
  },
  {
    type: "assistant_message",
    text: "The discount is applied after tax, so the tax is charged on the full price. I'll move it before the tax step and add a test. See `src/checkout/total.ts` and http://localhost:3000.",
  },
  {
    type: "tool_call",
    callId: "t1",
    name: "Bash",
    status: "completed",
    error: null,
    detail: { type: "shell", command: "npm test -- checkout", output: "14 passed", exitCode: 0 },
  },
  {
    type: "assistant_message",
    text: "Fixed. A 10% code on a $50 basket now gives $49.50 with tax.",
  },
];
const GRANTS = [
  { provider: "claude", models: ["opus", "sonnet"], maxEffort: "high", login: "copied" },
  { provider: "codex", models: ["gpt"], maxEffort: "medium", login: "guest" },
];

/** One daemon: what it says it is, and the sandboxes it has. */
class Daemon {
  sent: Json[] = [];
  unknown = new Set<string>();
  guests: Json[] = [];
  /** Whether Codex was signed in to inside the sandbox. */
  signedIn = false;
  /** Whether it still knows this browser. */
  knows = true;
  /** An error a provider reports. */
  broken: Record<string, string> = {};
  /** What a created sandbox ends as. */
  outcome: Json = { state: "running", url: "https://calm-river-1822.trycloudflare.com" };
  constructor(
    readonly id: string,
    readonly info: Json,
  ) {}

  last(type: string): Json | undefined {
    return this.sent.findLast((m) => m.type === type);
  }

  answer(m: Json): Json | null {
    const guest = this.guests.find((g) => g.id === m.id);
    switch (m.type) {
      case "fetch_agents_request":
        return {
          subscriptionId: "sub",
          entries: AGENTS.map((a) => ({ agent: a, project })),
          pageInfo: { nextCursor: null, prevCursor: null, hasMore: false },
        };
      case "fetch_agent_timeline_request":
        return {
          agentId: m.agentId,
          agent: AGENTS.find((a) => a.id === m.agentId),
          direction: "tail",
          projection: "projected",
          epoch: "e",
          reset: false,
          staleCursor: false,
          gap: false,
          window: { minSeq: 1, maxSeq: 4, nextSeq: 5 },
          startCursor: null,
          endCursor: null,
          hasOlder: false,
          hasNewer: false,
          entries: ITEMS.map((item, i) => ({
            provider: "claude",
            item,
            timestamp: NOW,
            seqStart: i + 1,
            seqEnd: i + 1,
            sourceSeqRanges: [],
            collapsed: [],
          })),
          error: null,
        };
      case "get_providers_snapshot_request":
        return {
          entries: SNAPSHOT.map((e) => {
            const error = this.broken[e.provider];
            return error ? Object.assign({}, e, { status: "error", error }) : e;
          }),
          generatedAt: NOW,
        };
      case "provider.account.list.request": {
        const all = m.includeKeyAccounts ? [...ACCOUNTS, ...KEYS] : ACCOUNTS;
        const signedOut =
          this.info.guest && !this.signedIn
            ? all.map((a) => Object.assign({}, a, { authenticated: a.provider !== "codex" }))
            : all;
        return { accounts: signedOut, capabilities: [], activeAccountIds: {}, error: null };
      }
      case "project.list.request":
        return {
          projects: [
            ["p1", "web-shop", "/srv/web-shop", "git"],
            ["p2", "api", "/srv/api", "git"],
            ["p3", "notes", "/srv/notes", "directory"],
          ].map(([projectId, projectDisplayName, projectRootPath, projectKind]) => ({
            projectId,
            projectKey: projectId,
            projectDisplayName,
            projectRootPath,
            projectKind,
          })),
        };
      case "device.list.request":
        return {
          callerLevel: this.info.callerRole,
          devices: [
            {
              id: "d1",
              name: "Desktop",
              level: this.info.callerRole,
              current: true,
              connected: true,
              hasKey: true,
              keyEpoch: 1,
              userName: "Ada",
            },
          ],
        };
      case "guest.provider_login.start.request":
      case "guest.provider_login.get.request":
        return {
          provider: m.provider,
          state: "running",
          output: "Open https://auth.example/oauth/authorize\nPaste code here if prompted > ",
          error: null,
        };
      case "guest.provider_login.submit_code.request":
        this.signedIn = m.code === "good";
        return {
          provider: m.provider,
          state: this.signedIn ? "done" : "failed",
          output: "Invalid code",
          error: null,
        };
      case "guest.provider_login.cancel.request":
        return { provider: m.provider, state: "idle", output: "", error: null };
      case "device.revoke.request":
      case "guests.set_password.request":
        return { ok: true };
      case "guests.list.request": {
        const guests = this.guests.map((g) => Object.assign({}, g));
        for (const g of this.guests) if (g.state === "starting") Object.assign(g, this.outcome);
        return { guests };
      }
      case "guests.create.request": {
        const g = {
          id: `new${this.guests.length}`,
          username: m.username,
          projectName: "web-shop",
          grants: m.grants,
          spendLimitUsd: m.spendLimitUsd,
          spentUsd: 0,
          state: "starting",
          createdAt: NOW,
        };
        this.guests.push(g);
        return { guest: { ...g } };
      }
      case "guests.start.request":
        Object.assign(guest ?? {}, { state: "starting", error: undefined });
        return { guest: { ...guest } };
      case "guests.stop.request":
        Object.assign(guest ?? {}, { state: "stopped" });
        return { guest: { ...guest } };
      case "guests.remove.request":
        this.guests = this.guests.filter((g) => g.id !== m.id);
        return { ok: true };
      default:
        this.unknown.add(String(m.type));
        return null;
    }
  }

  async serve(ctx: BrowserContext, host: string) {
    await ctx.routeWebSocket(new RegExp(`//${host}`), (ws) => {
      const say = (type: string, payload: Json) =>
        ws.send(JSON.stringify({ type: "session", message: { type, payload } }));
      ws.onMessage((raw) => {
        if (typeof raw !== "string") return;
        const f = JSON.parse(raw) as Json;
        if (f.type === "ping") ws.send(JSON.stringify({ type: "pong" }));
        if (f.type === "hello" && !this.knows) {
          ws.close({ code: 4401, reason: "Unauthorized" });
          return;
        }
        if (f.type === "hello") {
          say("status", {
            status: "server_info",
            serverId: this.id,
            hostname: this.id,
            version: "1.8.0",
            ...this.info,
          });
        }
        if (f.type !== "session") return;
        const m = f.message as Json;
        this.sent.push(m);
        const p = this.answer(m);
        const type = String(m.type).replace(/([._])request$/, "$1response");
        if (p) say(type, { requestId: m.requestId, ...p });
        else if (m.requestId)
          say("rpc_error", { requestId: m.requestId, requestType: m.type, error: "not played" });
      });
    });
  }
}

const FEATURES = {
  userProfiles: true,
  providerAccounts: true,
  terminals: true,
  hostUsage: true,
  storageScan: true,
  agentCleanCut: true,
  agentForkContext: true,
};
const owner = (extra: Json = {}) =>
  new Daemon("studio", {
    callerRole: "owner",
    features: { ...FEATURES, guestAccess: true },
    ...extra,
  });
const sandbox = () =>
  new Daemon("box", {
    callerRole: "developer",
    features: FEATURES,
    guest: { username: "web-shop", grants: GRANTS },
  });

let onSignIn = () => {};
// The bundle; `/served` is the page as a daemon's own web client serves it.
const server = createServer((req, res) => {
  const name = (req.url ?? "/").split("?")[0];
  // As a sandbox answers a browser that holds its cookie.
  if (name === "/login" && req.method === "POST") {
    let text = "";
    req.on("data", (d) => (text += d));
    req.on("end", () => {
      const ok = (JSON.parse(text) as Json).password === "right";
      if (ok) onSignIn();
      res.writeHead(ok ? 201 : 401, { "content-type": "application/json" });
      res.end(JSON.stringify(ok ? { credential: "new", serverId: "box", role: "developer" } : {}));
    });
    return;
  }
  if (name === "/login") return res.writeHead(303, { location: "/" }).end();
  if (name === "/pair") return res.writeHead(404).end();
  const file = path.join(dist, name === "/" || name === "/served" ? "index.html" : name);
  try {
    let body: Buffer | string = readFileSync(file);
    if (name === "/served") {
      const hint = { listen: "box.test:1", useTls: false, label: "web-shop" };
      const script = `window.__FROGG_INITIAL_DAEMON_CONNECTION__=${JSON.stringify(hint)}`;
      body = String(body).replace("<head>", `<head><script>${script}</script>`);
    }
    res.setHeader("content-type", MIME[path.extname(file)] ?? "application/octet-stream");
    res.end(body);
  } catch {
    res.writeHead(404).end();
  }
});
await new Promise<void>((r) => server.listen(0, "127.0.0.1", r));
const ORIGIN = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;

const browser = await chromium.launch();
const errors: string[] = [];

async function open(
  daemon: Daemon,
  { phone = false, theme = "material", signedIn = false, query = "" } = {},
) {
  const ctx = await browser.newContext({
    viewport: phone ? { width: 390, height: 844 } : { width: 1440, height: 900 },
    hasTouch: phone,
    isMobile: phone,
    permissions: ["clipboard-read", "clipboard-write"],
  });
  await daemon.serve(ctx, "box.test");
  await ctx.addInitScript(
    ([themeId, fromLogin]) => {
      if (window.top !== window || localStorage.getItem("seeded")) return;
      localStorage.setItem("seeded", "1");
      localStorage.setItem("frogg.next.theme", JSON.stringify({ id: themeId }));
      if (fromLogin) {
        // As `web_login.html` leaves it.
        const login = { credential: "c", serverId: "box", role: "developer" };
        sessionStorage.setItem("frogg.web-login", JSON.stringify(login));
        return;
      }
      localStorage.setItem("frogg.next.onboarding", JSON.stringify({ status: "finished" }));
      const host = { id: "h1", name: "Studio", endpoint: "box.test:1", password: "p" };
      localStorage.setItem(
        "frogg-next.hosts.v1",
        JSON.stringify({ hosts: [host], activeId: "h1" }),
      );
    },
    [theme, signedIn] as const,
  );
  const page = await ctx.newPage();
  page.on("pageerror", (e) => errors.push(e.message));
  if (process.env.DEBUG) page.on("console", (m) => console.log(m.text().slice(0, 300)));
  page.on("console", (m) => m.text().includes("panicked") && errors.push(m.text().slice(0, 500)));
  await page.goto(`${ORIGIN}/${signedIn ? "served" : ""}${query}`);
  return page;
}

async function shot(page: Page, name: string, phone: boolean) {
  if (!shots) return;
  // Off the rail, which opens under the pointer.
  if (!phone) await page.mouse.move(1_300, 870);
  await page.waitForTimeout(500);
  await page.screenshot({ path: path.join(shots, `${name}-${phone ? "phone" : "desktop"}.png`) });
}

async function fits(page: Page, what: string) {
  const over = await page.evaluate(() => {
    const w = document.documentElement.clientWidth;
    return [...document.querySelectorAll(".sheet *, .gst *, .guest-bar *")]
      .filter((e) => e.getBoundingClientRect().right > w + 1)
      .map((e) => e.className);
  });
  check(over.length === 0, `${what} fits the window ${over.join(" ")}`);
}

async function openSession(page: Page, phone: boolean) {
  if (phone) await page.locator(".tab").filter({ hasText: "Sessions" }).click();
  else await page.mouse.move(1_300, 870);
  await page.locator(".srow2").filter({ hasText: "Fix checkout total" }).first().click();
  await page.locator(".chat-title").filter({ hasText: "Fix checkout" }).waitFor({ timeout: T });
}

async function openDialog(page: Page, phone: boolean) {
  await openSession(page, phone);
  await page.getByLabel("Session actions").click();
  await page.getByText("New sandbox…").click();
  await page.locator(".gst-prov.on").waitFor({ timeout: T });
}

async function ownerWalk(phone: boolean) {
  const d = owner();
  const page = await open(d, { phone });
  await openDialog(page, phone);
  const sheet = page.locator(".sheet");
  check(
    await sheet.getByText("Your sign-in is copied into this sandbox.").isVisible(),
    "the warning shows by the subscription",
  );
  check((await sheet.locator(".gst-prov").count()) === 4, "only providers a sandbox can run");
  const make = page.getByRole("button", { name: "Create sandbox" });
  check(await make.isEnabled(), "everything is filled in: one press makes it");
  check(
    (await sheet.getByText("Spending limit", { exact: true }).count()) === 0,
    "no spending limit without a key",
  );
  await fits(page, "the dialog");
  await shot(page, "dialog", phone);
  await sheet.locator(".sheet-body").evaluate((e) => e.scrollTo(0, 420));
  await shot(page, "dialog-providers", phone);

  await sheet.locator(".gst-prov").filter({ hasText: "OpenCode" }).getByRole("switch").click();
  await sheet.locator(".gst-prov").filter({ hasText: "Antigravity" }).getByRole("switch").click();
  check(
    await sheet.getByText("Spending limit", { exact: true }).isVisible(),
    "a local server or key has one",
  );
  await fits(page, "the dialog with three providers");
  await sheet.locator(".sheet-body").evaluate((e) => e.scrollTo(0, 9_999));
  await shot(page, "dialog-more", phone);
  await make.click();
  await page.getByText("Starting web-shop…").waitFor();
  await shot(page, "starting", phone);
  await page.getByText("web-shop is ready").waitFor({ timeout: T });
  await fits(page, "the result");
  await shot(page, "ready", phone);
  const req = d.last("guests.create.request") as Json;
  check(
    JSON.stringify(req.grants) ===
      JSON.stringify([
        {
          provider: "claude",
          account: "a1",
          models: ["opus", "sonnet", "haiku"],
          maxEffort: "max",
        },
        { provider: "opencode", account: "key:opencode", models: ["local"], maxEffort: "max" },
        { provider: "antigravity", account: "guest", models: ["g"], maxEffort: "max" },
      ]),
    "a grant per provider, with the highest effort",
  );
  check(
    req.projectPath === "/srv/web-shop" && req.tunnel === true && req.spendLimitUsd === 10,
    "project, link and limit as shown",
  );
  check(
    d.sent.filter((m) => m.includeKeyAccounts).length === 1,
    "keys are asked for by the dialog only",
  );
  await page.getByRole("button", { name: "Done" }).click();
  await page.locator(".sheet").waitFor({ state: "detached" });

  d.outcome = {
    state: "error",
    error: "Docker isn't running on this host: cannot connect to /var/run/docker.sock",
  };
  await page.getByLabel("Session actions").click();
  await page.getByText("New sandbox…").click();
  await page.locator(".gst-prov.on").waitFor({ timeout: T });
  check(
    (await page.getByPlaceholder("web-shop", { exact: true }).inputValue()) === "web-shop-2",
    "a taken name gets a number",
  );
  await make.click();
  await page.getByText("couldn’t start").waitFor({ timeout: T });
  await shot(page, "error", phone);
  await page.context().close();
}

async function devicesWalk(phone: boolean) {
  const d = owner();
  const link = "https://calm-river-1822.trycloudflare.com";
  const grant = (
    providerId: string,
    models: string[],
    maxEffort: string | undefined,
    enforced: boolean,
  ) => ({
    provider: providerId,
    account: "x",
    models,
    maxEffort,
    enforced,
  });
  d.guests = [
    {
      id: "g1",
      username: "web-shop",
      projectName: "web-shop",
      state: "running",
      url: link,
      spentUsd: 3.2,
      spendLimitUsd: 10,
      grants: [
        grant("claude", ["opus", "sonnet"], "high", false),
        grant("codex", ["gpt"], "medium", true),
        grant("opencode", ["local"], undefined, true),
        grant("antigravity", ["g"], undefined, false),
      ],
    },
    {
      id: "g2",
      username: "api",
      projectName: "api",
      state: "stopped",
      grants: [grant("claude", ["opus"], "max", false)],
    },
    {
      id: "g3",
      username: "a-rather-long-project-name-2",
      projectName: "a-rather-long-project-name",
      state: "error",
      error: "Docker isn't running on this host",
      spendLimitUsd: 5,
      spentUsd: 4.9,
      grants: [grant("codex", ["gpt"], "high", true)],
    },
  ];
  const page = await open(d, { phone });
  await page
    .locator(phone ? ".tab" : ".srow2")
    .first()
    .waitFor({ timeout: T });
  if (phone) {
    await page.locator(".tab").last().click();
    const settings = page.getByText("Settings", { exact: true }).last();
    if (await settings.isVisible()) await settings.click();
  } else {
    await page.keyboard.press("Control+k");
    await page.locator(".palette-input").fill("Settings: Devices");
    await page.keyboard.press("Enter");
  }
  const mine = page.locator(".gst").first();
  if (
    !(await mine.waitFor({ timeout: 3_000 }).then(
      () => true,
      () => false,
    ))
  ) {
    await page
      .getByRole("button", { name: "Host", exact: true })
      .or(page.getByRole("tab", { name: "Host" }))
      .first()
      .click();
    await page.getByText("Profile & devices").first().click();
    await mine.waitFor({ timeout: T });
  }
  await mine.scrollIntoViewIfNeeded();
  check((await page.locator(".gst").count()) === 3, "every sandbox is listed");
  await page
    .getByText("Sandboxes", { exact: true })
    .last()
    .evaluate((e) => e.scrollIntoView());
  await fits(page, "the list");
  await shot(page, "devices", phone);
  await mine.getByRole("button", { name: "New password" }).click();
  await shot(page, "devices-password", phone);
  const typed = await mine.locator("input").inputValue();
  await page.waitForTimeout(4_500);
  check((await mine.locator("input").inputValue()) === typed, "a poll keeps the new password");
  await mine.getByRole("button", { name: "Save password" }).click();
  await mine.locator("input").waitFor({ state: "detached" });
  check((d.last("guests.set_password.request") as Json).password === typed, "and it is saved");
  await mine.getByRole("button", { name: "Stop" }).click();
  await mine.getByRole("button", { name: "Start", exact: true }).waitFor({ timeout: T });
  await mine.getByRole("button", { name: "Remove…" }).click();
  await page.locator(".sheet").getByText("sign out everywhere").waitFor();
  await fits(page, "the question");
  await shot(page, "remove", phone);
  await page.getByRole("button", { name: "Remove and delete copy" }).click();
  await page.waitForFunction(() => document.querySelectorAll(".gst").length === 2);
  check(true, "removing asks first, then it is gone");
  await page.context().close();
}

async function guestWalk(phone: boolean) {
  const d = sandbox();
  // As the sign-in page hands over, with a link asking for more than there is.
  const query = `?pair=${encodeURIComponent("frogg://h/elsewhere/performance")}`;
  const page = await open(d, { phone, signedIn: true, query });
  await page.locator(".guest-bar").waitFor({ timeout: T });
  await page.locator(".chat-title").filter({ hasText: "Fix checkout" }).waitFor({ timeout: T });
  check(true, "signing in lands in the session");
  check((await page.getByText(/pair/i).count()) === 0, "and a link elsewhere offers no pairing");
  const gone =
    ".rail, .snav, .side, .tab, .status-bar, .ob-title, .tb-host, .tb-search, .usage-meter";
  check(
    (await page.locator(gone).filter({ visible: true }).count()) === 0,
    "nothing else is shown",
  );
  await page.getByText("Codex isn’t signed in here yet.").waitFor();
  check(
    (await page.locator(".guest-signin").count()) === 1,
    "only the sign-in left to it is asked for",
  );
  await page.locator(".guest-signin").evaluate((e) => ((e as HTMLElement).style.display = "none"));
  await fits(page, "the sandbox");
  await shot(page, "guest", phone);
  await page.locator(".guest-signin").evaluate((e) => ((e as HTMLElement).style.display = ""));
  await shot(page, "guest-signin", phone);

  for (const k of ["Control+k", "Control+`"]) await page.keyboard.press(k);
  await page.waitForTimeout(300);
  check(
    (await page.locator(".palette, .term, .xterm").count()) === 0,
    "no palette or terminal by shortcut",
  );
  check(!d.last("create_terminal_request"), "and none is asked of the daemon");
  await page.getByLabel("Session actions").click();
  const menu = await page.locator(".menu .mrow").allInnerTexts();
  check(
    !menu.some((t) => /archive|sandbox|window|terminal/i.test(t)),
    `the menu keeps to the chat: ${menu.map((t) => t.split("\n")[0]).join(", ")}`,
  );
  await shot(page, "guest-menu", phone);
  await page.keyboard.press("Escape");

  const models = page.locator('.composer-ctl [data-k="model"] button').first();
  await models.click();
  const offered = await page.locator(".floating").innerText();
  check(
    /Opus/.test(offered) && /Sonnet/.test(offered) && !/Haiku/.test(offered),
    "only allowed models",
  );
  await shot(page, "guest-models", phone);
  await page.keyboard.press("Escape");
  await page.locator(".floating").waitFor({ state: "detached" });
  await page.locator('.composer-ctl [data-k="thinking"] button').first().click();
  await page.locator(".floating").getByText("Low").waitFor();
  const levels = await page.locator(".floating").innerText();
  check(
    /High/.test(levels) && !/Max/.test(levels),
    `only allowed effort: ${levels.replaceAll("\n", " ")}`,
  );
  await page.keyboard.press("Escape");
  await page.locator(".floating").waitFor({ state: "detached" });

  await page.getByRole("button", { name: "New chat" }).click();
  await page.getByPlaceholder("What should the agent do?").fill("Add a test for the total");
  const form = page.locator(phone ? ".ns-phone" : ".ns-box");
  await form.getByText("Claude Code").first().waitFor({ timeout: T });
  const text = await form.innerText();
  check(
    !/Terminal|Worktree|Isolation|Extra flags|Account|\/srv|Copilot/.test(text),
    "a new chat asks only what to do and with what",
  );
  check((await form.locator(".ns-error").count()) === 0, "with nothing asked that it may refuse");
  await shot(page, "guest-new-chat", phone);
  await page.getByRole("button", { name: "Start chat" }).click();
  await page.waitForTimeout(500);
  const made = d.last("create_agent_request") as { config: Json; worktree?: unknown };
  check(made.config.cwd === "/srv/web-shop" && !made.worktree, "in the same project");
  await page.keyboard.press("Escape");
  await form.waitFor({ state: "detached" });

  await page.locator(".guest-signin").getByRole("button", { name: "Sign in" }).click();
  await page.getByPlaceholder("Paste code").waitFor({ timeout: T });
  check(!d.last("create_terminal_request"), "a provider's sign-in needs no terminal");
  await shot(page, "guest-provider-login", phone);
  await page.getByPlaceholder("Paste code").fill("good");
  await page.getByRole("button", { name: "Submit" }).click();
  await page.getByRole("button", { name: "Done" }).click();
  await page.locator(".guest-signin").waitFor({ state: "detached", timeout: T });
  check(true, "and once done nothing asks for it");

  await page.locator(".guest-chats").click();
  await page.locator(".menu").getByText("Landing page copy").click();
  await page.locator(".chat-title").filter({ hasText: "Landing" }).waitFor({ timeout: T });
  check(true, "the other chat opens");
  await page.reload();
  await page.locator(".guest-bar").waitFor({ timeout: T });
  check((await page.locator(".rail, .snav, .tab").count()) === 0, "a reload stays in the sandbox");
  await page.locator(".guest-user").click();
  await shot(page, "guest-account", phone);
  await page.getByText("Sign out", { exact: true }).click();
  await page.waitForFunction(
    () => !localStorage.getItem("frogg-next.hosts.v1")?.includes('"password"'),
    null,
    { timeout: T },
  );
  check(
    (d.last("device.revoke.request") as Json)?.deviceId === "d1",
    "signing out removes the device",
  );
  await page.context().close();
}

/** The cookie still opens the page, but the app's credential is gone or no longer known. */
async function lostWalk(phone: boolean) {
  for (const kept of [false, true]) {
    const d = sandbox();
    const page = await open(d, { phone, signedIn: true });
    await page.locator(".guest-bar").waitFor({ timeout: T });
    d.knows = false;
    if (!kept)
      await page.evaluate(() => (localStorage.clear(), localStorage.setItem("seeded", "1")));
    await page.goto(`${ORIGIN}/served`);
    await page.locator(".guest-login").waitFor({ timeout: T });
    check(
      (await page.getByText(/pair|Welcome to/i).count()) === 0,
      `${kept ? "a refused" : "no"} credential: a sign-in, not pairing`,
    );
    await page.getByLabel("Username").fill("web-shop");
    await page.getByLabel("Password").fill("wrong");
    await page.getByRole("button", { name: "Sign in" }).click();
    await page.getByText("isn't right").waitFor();
    await shot(page, "guest-sign-in", phone);
    onSignIn = () => (d.knows = true);
    await page.getByLabel("Password").fill("right");
    await page.keyboard.press("Enter");
    await page.locator(".chat-title").waitFor({ timeout: T });
    check(true, "and it leads back to the session");
    await page.context().close();
  }
  const d = sandbox();
  d.broken.claude =
    "The Claude sign-in copied into this sandbox has expired. Make another sandbox to use it.";
  const page = await open(d, { phone, signedIn: true });
  await page.getByText("has expired").waitFor({ timeout: T });
  await fits(page, "why it ended");
  await shot(page, "guest-expired", phone);
  await page.context().close();
}

try {
  for (const phone of process.env.THEMES_ONLY || process.env.BRAND_OFF ? [] : [false, true]) {
    console.log(phone ? "phone" : "desktop");
    await ownerWalk(phone);
    await devicesWalk(phone);
    await guestWalk(phone);
    await lostWalk(phone);
  }
  // The daemon says no, or (BRAND_OFF=1) the build does: nothing of it shows.
  const off = await open(process.env.BRAND_OFF ? owner() : owner({ features: FEATURES }));
  await openSession(off, false);
  await off.getByLabel("Session actions").click();
  await off.getByText("Copy session ID").waitFor();
  check(
    (await off.getByText("New sandbox…").count()) === 0,
    "the owner's side is hidden when it is off",
  );
  await off.context().close();
  for (const theme of (process.env.THEMES ?? "").split(",").filter(Boolean)) {
    const page = await open(owner(), { theme });
    await openDialog(page, false);
    await shot(page, `theme-${theme}-dialog`, false);
    await page.context().close();
    const inside = await open(sandbox(), { theme, signedIn: true });
    await inside.locator(".chat-title").waitFor({ timeout: T });
    await shot(inside, `theme-${theme}-guest`, false);
    await inside.context().close();
  }
  check(errors.length === 0, `no page errors ${errors.join("\n")}`);
} catch (e) {
  for (const c of browser.contexts())
    for (const p of c.pages())
      if (shots) await p.screenshot({ path: path.join(shots, "failed.png") }).catch(() => {});
  console.error(errors.join("\n"));
  throw e;
} finally {
  await browser.close();
  server.close();
}

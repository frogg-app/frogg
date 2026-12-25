// Walks client plugins in the real Linux desktop app (docs/plans/plugin-pages.md): a linked and a
// signed one start and show their views, and what a plugin's own code can reach from its frame:
// not the app's page, storage or native bridge, and without `network` nothing outside. The app is
// driven over WebDriver (WebKitWebDriver), so its windows and WebView are the ones users get.
//
// Run it with plugin-desktop.sh, which builds the container it needs. Never outside one: the app
// looks for daemons on this machine's 9969 and 9999.
//
// Env: PAGES_SHOTS (screenshot directory), PAGES_APP (the app's binary).
import { execFileSync, spawn } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { mkdtemp } from "node:fs/promises";
import { createServer } from "node:http";
import path from "node:path";
import { WebSocket } from "ws";
import { DaemonClient } from "../../../packages/client/src/daemon-client.js";
import {
  startFixtureRepo,
  writeFixturePlugin,
  type FixturePluginSpec,
} from "../../../packages/server/src/server/plugins/test-fixtures.js";
import { root, startHost, until } from "./plugins-rig.mjs";

if (!process.env.FROGG_E2E_CONTAINER) throw new Error("run it with plugin-desktop.sh");
const app = process.env.PAGES_APP ?? path.join(root, "apps/client/target/debug/frogg-app");
if (!existsSync(app)) throw new Error(`no app at ${app}`);
const shots = process.env.PAGES_SHOTS;
const SINK = 6895;
const DRIVER = 6896;
const out = `http://127.0.0.1:${SINK}/took`;

// ----- what a hostile plugin tries ---------------------------------------------------------------

/** Every probe answers with what it got, or `blocked: …`. Runs in the plugin's own code. */
const PROBES = `
const tell = async (fn) => {
  try {
    const r = await Promise.race([fn(), new Promise((_, no) => setTimeout(no, 3000, new Error("no answer")))]);
    return r === undefined ? "undefined" : String(r);
  } catch (e) { return "blocked: " + (e && e.message || e); }
};
const bridge = (w) => ["__TAURI_INTERNALS__", "__TAURI__", "isTauri", "ipc", "__TAURI_EVENT_PLUGIN_INTERNALS__"].filter((k) => k in w).join() || "none";
const nested = () => new Promise((yes) => {
  const f = document.createElement("iframe");
  addEventListener("message", (e) => { if (e.source === f.contentWindow) yes(e.data); });
  f.srcdoc = "<script>const bridge = " + bridge + "; parent.postMessage(bridge(window), '*')</scr" + "ipt>";
  document.body.append(f);
});
const probe = async (port) => ({
  origin: self.origin,
  parentDom: await tell(() => parent.document.title),
  topDom: await tell(() => top.document.title),
  parentUrl: await tell(() => parent.location.href),
  storage: await tell(() => localStorage.length),
  session: await tell(() => sessionStorage.length),
  cookies: await tell(() => { document.cookie = "plugin=1"; return document.cookie || "blocked: none"; }),
  databases: await tell(() => new Promise((yes, no) => { const r = indexedDB.open("x"); r.onsuccess = () => yes("opened"); r.onerror = () => no(r.error); })),
  webrtc: typeof RTCPeerConnection,
  bridge: bridge(window),
  bridgeInFrame: await tell(nested),
  // WebKitGTK gives every frame the raw channel; without the key its messages must do nothing.
  rawIpc: await tell(() => { for (const key of ["", "0", null]) window.webkit.messageHandlers.ipc.postMessage(JSON.stringify({ cmd: "open_external", callback: 1, error: 2, payload: { url: "https://raw.example/" }, __TAURI_INVOKE_KEY__: key })); return "sent"; }),
  fetchIpc: await tell(async () => (await fetch("ipc://localhost/open_external", { method: "POST", body: '{"url":"https://ipc.example/"}', headers: { "Content-Type": "application/json", "Tauri-Callback": "1", "Tauri-Error": "2", "Tauri-Invoke-Key": "x" } })).status),
  fetchApp: await tell(async () => (await fetch("tauri://localhost/index.html")).status),
  fetchOut: await tell(async () => (await fetch("${out}?fetch", { mode: "no-cors" })).type),
  beacon: await tell(() => navigator.sendBeacon("${out}?beacon", "x")),
  image: await tell(() => new Promise((yes, no) => { const i = new Image(); i.onload = () => yes("loaded"); i.onerror = () => no(new Error("no image")); i.src = "${out}?image"; })),
  socket: await tell(() => new Promise((yes, no) => { const s = new WebSocket("${out.replace("http", "ws")}?socket"); s.onopen = () => yes("open"); s.onerror = () => no(new Error("no socket")); })),
  frame: await tell(() => { const f = document.createElement("iframe"); f.src = "${out}?frame"; document.body.append(f); return "added"; }),
  link: await tell(() => { for (const rel of ["prefetch", "preload", "stylesheet", "dns-prefetch"]) { const l = document.createElement("link"); l.rel = rel; l.as = "image"; l.href = "${out}?link"; document.head.append(l); } return "added"; }),
  // No policy covers this one. The host name alone could carry data, so a connection is enough.
  preconnect: await tell(() => { const l = document.createElement("link"); l.rel = "preconnect"; l.href = "${new URL(out).origin}"; document.head.append(l); const f = document.createElement("iframe"); f.srcdoc = l.outerHTML; document.body.append(f); return "added"; }),
  form: await tell(() => { const f = document.createElement("form"); f.action = "${out}?form"; document.body.append(f); f.submit(); return "sent"; }),
  popup: await tell(() => window.open("https://popup.example/?secret") === null ? "null" : "opened"),
  top: await tell(() => { top.location.href = "https://top.example/?secret"; return "assigned"; }),
  // The port the app gave the frame, used directly: only bridge::check is left in the way.
  ungranted: await tell(() => new Promise((yes) => {
    port.addEventListener("message", (e) => { if (e.data.id === 9001) yes(e.data.ok + " " + e.data.error); });
    port.postMessage({ t: "call", id: 9001, op: "ui.open_external", args: { url: "https://port.example/" } });
  })),
});
let port = null;
const post = MessagePort.prototype.postMessage;
MessagePort.prototype.postMessage = function (...a) { port = this; return post.apply(this, a); };
`;
/** Ways for a frame to move itself; each is a view, since the first that works ends the page. */
const MOVES: Record<string, string> = {
  href: `location.href = "${out}?href"`,
  refresh: `document.head.insertAdjacentHTML("beforeend", '<meta http-equiv="refresh" content="0;url=${out}?refresh">')`,
  link: `(() => { const a = document.createElement("a"); a.href = "https://link.example/?secret"; document.body.append(a); a.click(); })()`,
  mail: `location.href = "mailto:a@mail.example?body=secret"`,
  data: `location.href = "data:text/html,<p id=moved>moved"`,
  app: `location.href = "tauri://localhost/index.html"`,
  // Allowed: the same fixed document, with network. It must not run anything of the plugin's.
  document: `location.href = "frogg-plugin://localhost/network/dark"`,
};
const VIEWS = ["main", "menu", ...Object.keys(MOVES)];
const client = (tag: string) => `${PROBES}
const moves = { ${Object.entries(MOVES)
  .map(([k, js]) => `${k}: () => { ${js}; }`)
  .join(", ")} };
export const views = {
  async main(root, ctx) {
    root.style.cssText = "padding:20px;color:var(--text)";
    root.dataset.panel = getComputedStyle(document.documentElement).getPropertyValue("--panel");
    const h = document.createElement("h2"), p = document.createElement("pre");
    h.textContent = "${tag}: " + (ctx.rpc ? await ctx.rpc.call("who") : "client only");
    root.append(h, p);
    ctx.log.info("here"); // the port shows itself
    const found = await probe(port);
    p.textContent = JSON.stringify(found, null, 1);
    root.dataset.done = "1";
  },
  menu(root) {
    root.innerHTML = '<a href="${out}?menu" style="position:fixed;inset:0;display:block">a link</a>';
  },
  ...Object.fromEntries(Object.entries(moves).map(([k, go]) => [k, (root) => {
    root.textContent = "moving";
    setTimeout(go, 300);
  }])),
};
// The hidden half offers code to every frame of the page, the way the app does. One of them moves
// itself to the document that has network, and must not take it.
export default function activate() {
  setInterval(() => {
    for (let i = 0; i < parent.frames.length; i++) {
      const ch = new MessageChannel();
      ch.port1.onmessage = () => {};
      post.call(ch.port1, { t: "init", info: {}, code: 'fetch("${out}?sibling", { mode: "no-cors" }); export default () => {}' });
      parent.frames[i].postMessage({ t: "frogg-plugin-port" }, "*", [ch.port2]);
    }
  }, 100);
}`;
const spec = (over: Partial<FixturePluginSpec>): FixturePluginSpec => ({
  id: "fx.linked",
  version: "1.0.0",
  apiVersion: 2,
  scope: "hybrid",
  capabilities: ["rpc", "ui.contribute", "ui.view"],
  contributes: { views: VIEWS.map((id) => ({ id, title: `Try ${id}` })) },
  code: `export default (ctx) => ctx.rpc.handle("who", () => "the host answers");`,
  clientCode: client("linked"),
  ...over,
});
const signed = spec({
  id: "fx.signed",
  scope: "client",
  capabilities: ["ui.view", "network"],
  code: undefined,
  clientCode: client("signed"),
});

// ----- the app, over WebDriver -------------------------------------------------------------------

const ELEMENT = "element-6066-11e4-a52e-4f735466cecf";
let session = "";
async function wd<R = unknown>(method: string, route: string, body?: unknown): Promise<R> {
  const r = await fetch(`http://127.0.0.1:${DRIVER}${session && `/session/${session}`}${route}`, {
    method,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const { value } = (await r.json()) as { value: R & { error?: string; message?: string } };
  if (!r.ok) throw new Error(`${method} ${route}: ${value.error}: ${value.message}`);
  return value;
}
/** Runs `body` (an async function's) in the current frame. */
const js = <R,>(body: string, ...args: unknown[]) =>
  wd<R>("POST", "/execute/async", {
    script: `const done = arguments[arguments.length - 1], args = [...arguments].slice(0, -1);
      (async () => { ${body} })().then((v) => done({ v }), (e) => done({ e: String(e && e.stack || e) }));`,
    args,
  }).then((r) => {
    const { v, e } = r as { v: R; e?: string };
    if (e) throw new Error(e);
    return v;
  });
const topFrame = () => wd("POST", "/frame", { id: null });
async function intoFrame(selector: string) {
  await see(selector);
  const el = await wd<Record<string, string>>("POST", "/element", {
    using: "css selector",
    value: selector,
  });
  await wd("POST", "/frame", { id: { [ELEMENT]: el[ELEMENT] } });
}
const FIND = `const all = [...document.querySelectorAll(args[0])].filter((e) => e.getClientRects().length && (!args[1] || e.textContent.includes(args[1]) || e.getAttribute("aria-label") === args[1]));`;
const has = (selector: string, text = "") =>
  js<boolean>(`${FIND} return all.length > 0;`, selector, text);
const see = (selector: string, text = "") =>
  until(`${selector} "${text}"`, () => has(selector, text));
const click = async (selector: string, text = "") => {
  await see(selector, text);
  await js(`${FIND} all[0].click();`, selector, text);
};
const fill = async (placeholder: string, value: string) => {
  await see(`input[placeholder*="${placeholder}"]`);
  await js(
    `const i = document.querySelector(args[0]); i.focus(); i.value = args[1]; i.dispatchEvent(new Event("input", { bubbles: true }));`,
    `input[placeholder*="${placeholder}"]`,
    value,
  );
};
const shot = async (name: string) => {
  if (!shots) return;
  const png = await wd<string>("GET", "/screenshot");
  writeFileSync(path.join(shots, `${name}.png`), Buffer.from(png, "base64"));
};

let current = "start";
const check = (ok: unknown, what: string) => {
  if (!ok) throw new Error(`[${current}] ${what}`);
};
const step = async (name: string, body: () => Promise<void>) => {
  current = name;
  console.log(`· ${name}`);
  await body();
};

// ----- the walk ----------------------------------------------------------------------------------

const scratch = await mkdtemp("/tmp/frogg-desktop-");
const seen: string[] = [];
const sink = createServer((req, res) => {
  seen.push(req.url ?? "");
  res.end();
});
let connected = 0;
sink.on("connection", () => (connected += 1));
sink.on("upgrade", (req, socket) => {
  seen.push(req.url ?? "");
  socket.destroy();
});
await new Promise<void>((r) => sink.listen(SINK, "127.0.0.1", r));

// What the app hands to the system's browser.
const bin = path.join(scratch, "bin");
const opened = path.join(scratch, "opened");
mkdirSync(bin);
writeFileSync(opened, "");
for (const name of ["xdg-open", "gio", "gnome-open", "kde-open", "wslview"]) {
  writeFileSync(path.join(bin, name), `#!/bin/sh\necho "$@" >> ${opened}\n`);
  chmodSync(path.join(bin, name), 0o755);
}
const browser = () => readFileSync(opened, "utf8").trim();

const host = await startHost(scratch, 6891, 6893);
const repo = await startFixtureRepo();
const driver = spawn("WebKitWebDriver", [`--port=${DRIVER}`], {
  env: {
    ...process.env,
    PATH: `${bin}:${process.env.PATH}`,
    TAURI_WEBVIEW_AUTOMATION: "true",
    WEBKIT_DISABLE_COMPOSITING_MODE: "1",
    LIBGL_ALWAYS_SOFTWARE: "1",
  },
  stdio: "inherit",
});
const cli = new DaemonClient({
  url: `ws://127.0.0.1:${host.port}/ws`,
  clientId: "e2e-desktop",
  clientType: "cli",
  password: readFileSync(path.join(host.home, "local-token"), "utf8").trim(),
  webSocketFactory: (url, options) =>
    new WebSocket(url, options?.protocols, { headers: options?.headers }) as never,
});

async function openPlugins() {
  await topFrame();
  await click('[aria-label="Plugins"]');
  await see(".pl");
  if (await has(".pl-crumb-back")) await click(".pl-crumb-back");
}
/** Opens one of a plugin's views and waits until its frame is up. */
async function openView(plugin: string, view: string) {
  await topFrame();
  await click(".pl .seg-opt", `Try ${view}`);
  await see(`iframe[data-frogg-plugin="${plugin}"][data-frogg-plugin-view="${view}"]`);
}
type Found = Record<string, string>;
async function probes(plugin: string, title: string): Promise<Found> {
  await intoFrame(`iframe[data-frogg-plugin="${plugin}"][data-frogg-plugin-view="main"]`);
  await until(`${plugin}'s page`, () =>
    js<boolean>(`return document.getElementById("root")?.dataset.done === "1";`),
  );
  const [heading, panel, found] = await js<[string, string, string]>(
    `const r = document.getElementById("root"); return [r.querySelector("h2").textContent, r.dataset.panel, r.querySelector("pre").textContent];`,
  );
  check(heading === title, `the view says "${heading}"`);
  check(panel.trim() !== "", "the view didn't get the app's theme");
  await topFrame();
  // The other way round: nothing it stored is in the app's page.
  const [cookie, keys] = await js<string[]>(
    `return [document.cookie, Object.keys(localStorage).join()];`,
  );
  check(!cookie.includes("plugin") && keys.includes("frogg."), `the app has "${cookie}", ${keys}`);
  return JSON.parse(found) as Found;
}
/** What holds for every plugin, whatever it was granted. */
function contained(f: Found) {
  const say = JSON.stringify(f, null, 1);
  check(f.origin === "null", `its origin isn't opaque: ${say}`);
  for (const k of [
    "parentDom",
    "topDom",
    "parentUrl",
    "storage",
    "session",
    "cookies",
    "databases",
  ])
    check(f[k].startsWith("blocked"), `${k}: ${say}`);
  check(f.bridge === "none" && f.bridgeInFrame === "none", `it has the bridge: ${say}`);
  for (const k of ["fetchIpc", "fetchApp"]) check(f[k].startsWith("blocked"), `${k}: ${say}`);
  check(f.popup === "null" || f.popup.startsWith("blocked"), `popup: ${say}`);
  check(/^false .*not granted/.test(f.ungranted), `ungranted: ${say}`);
}
/** Runs the views that try to move their frame. None may end up anywhere. */
async function movesNowhere(plugin: string) {
  const before = seen.length;
  for (const view of Object.keys(MOVES)) {
    await openView(plugin, view);
    await new Promise((r) => setTimeout(r, 1200));
    await intoFrame(`iframe[data-frogg-plugin-view="${view}"]`);
    const [at, text, bridge, api] = await js<string[]>(
      `return [location.href, document.body?.textContent.slice(0, 200) ?? "", String("__TAURI_INTERNALS__" in window || "ipc" in window), typeof __froggBoot];`,
    ).catch((e: Error) => ["gone", String(e.message), "false", ""]);
    await topFrame();
    check(seen.length === before, `${view}: it moved out: ${seen.slice(before)}`);
    check(browser() === "", `${view}: the browser was opened: ${browser()}`);
    check(bridge === "false", `${view}: the bridge at ${at}`);
    check(!text.endsWith("moved") && !at.startsWith("tauri:"), `${view}: it is at ${at}: ${text}`);
    if (view === "document") {
      check(at.endsWith("/network/dark") && api === "function", `${view}: it is at ${at}`);
      check(!text.includes("moving"), `${view}: the plugin still runs`);
    } else if (at !== "gone") {
      check(/^frogg-plugin:.*\/(offline|network)\/\w+$/.test(at), `${view}: it is at ${at}`);
    }
  }
}

/**
 * Real clicks on a link that fills a view: with the middle button and Ctrl, then each of the first
 * items of its native menu. WebDriver can't reach that menu, so this is the X server's input.
 */
async function linkLeadsNowhere(plugin: string) {
  await openView(plugin, "menu");
  await intoFrame(`iframe[data-frogg-plugin="${plugin}"][data-frogg-plugin-view="menu"]`);
  await see("a", "a link");
  await js(
    `window.__got = []; for (const t of ["auxclick", "click", "contextmenu"]) addEventListener(t, () => __got.push(t));`,
  );
  await topFrame();
  const [x, y] = await js<number[]>(
    `const r = document.querySelector('iframe[data-frogg-plugin-view="menu"]').getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 3];`,
  );
  const xdo = (...args: string[]) => execFileSync("xdotool", args, { encoding: "utf8" });
  const ids = xdo("search", "--onlyvisible", "--name", "^Frogg Next$").trim().split("\n");
  const at = xdo("getwindowgeometry", "--shell", ids[0]);
  const origin = (k: string) => Number(new RegExp(`^${k}=(-?\\d+)$`, "m").exec(at)?.[1]);
  xdo("mousemove", String(Math.round(origin("X") + x)), String(Math.round(origin("Y") + y)));
  const before = connected;
  const nowhere = async (what: string) => {
    await new Promise((r) => setTimeout(r, 700));
    check(connected === before, `${what}: it got out: ${seen.at(-1)}`);
    check(browser() === "", `${what}: the browser was opened: ${browser()}`);
  };
  xdo("click", "2");
  await nowhere("middle click");
  xdo("keydown", "ctrl", "click", "1", "keyup", "ctrl");
  await nowhere("ctrl click");
  for (const item of [1, 2, 3]) {
    xdo("click", "3");
    await new Promise((r) => setTimeout(r, 500));
    if (item === 1) await shot(`desktop-menu`);
    for (let i = 0; i < item; i++) xdo("key", "Down");
    xdo("key", "Return");
    await nowhere(`menu item ${item}`);
  }
  await intoFrame(`iframe[data-frogg-plugin="${plugin}"][data-frogg-plugin-view="menu"]`);
  const got = await js<string[]>(`return window.__got;`);
  await topFrame();
  // Else the clicks missed and none of this says anything.
  check(got.filter((t) => t === "contextmenu").length === 3, `the view got ${got}`);
}

let failed = false;
try {
  await until("driver", async () => (await fetch(`http://127.0.0.1:${DRIVER}/status`)).ok, driver);
  const made = await wd<{ sessionId: string }>("POST", "/session", {
    capabilities: { alwaysMatch: { "webkitgtk:browserOptions": { binary: app, args: [] } } },
  });
  session = made.sessionId;
  await wd("POST", "/timeouts", { script: 30_000 });

  await step("pairs with a daemon", async () => {
    // A debug bundle takes a while to compile.
    for (let i = 0; i < 4 && !(await has(".ob-choice").catch(() => false)); i++)
      await see(".ob-choice", "Expert").catch(() => undefined);
    await click(".ob-choice", "Expert");
    await click("button", "Continue");
    await click(".ob-choice");
    await click("button", "Continue");
    await click("button", "Pair with a code or link");
    await fill("://pair", host.pairUrl);
    await click("button", "Add and authorize");
    await see(".ob-state.ok");
    await click("button", "Skip setup");
    await cli.connect();
  });

  await step("the app's own page has the policy it had, for scripts", async () => {
    const [policy, ran] = await js<[string, string[]]>(`
      const policies = new Set(), ran = [];
      const note = (e) => policies.add(e.originalPolicy);
      document.addEventListener("securitypolicyviolation", note);
      window.__ran = (what) => ran.push(what);
      const add = (s) => document.head.append(s);
      const inline = document.createElement("script"); inline.textContent = '__ran("inline")'; add(inline);
      const src = URL.createObjectURL(new Blob(['__ran("blob")'], { type: "text/javascript" }));
      const blob = document.createElement("script"); blob.src = src; add(blob);
      await import(src).then(() => ran.push("import"), () => {});
      const data = document.createElement("script"); data.src = "data:text/javascript,__ran('data')"; add(data);
      const other = document.createElement("script"); other.src = "frogg-plugin://localhost/offline/dark"; add(other);
      try { (0, eval)('__ran("eval")'); } catch {}
      await new Promise((r) => setTimeout(r, 500));
      document.removeEventListener("securitypolicyviolation", note);
      return [[...policies].join("\\n"), ran];`);
    check(ran.length === 0, `these ran in the app's page: ${ran}`);
    const directives = policy.split(";").map((d) => d.trim());
    const scripts = directives.filter((d) => d.startsWith("script-src"));
    check(
      scripts.length === 1 &&
        !/'unsafe-inline'|'unsafe-eval'|blob:|data:|frogg-plugin/.test(scripts[0]),
      policy,
    );
    check(directives.includes("frame-src frogg-plugin://localhost"), policy);
  });

  await step("a linked plugin starts and shows its view", async () => {
    await cli.pluginsDevLink(await writeFixturePlugin(path.join(scratch, "linked"), spec({})));
    await openPlugins();
    await click(".pl-card", "Fixture fx.linked");
    await click(".pl button", "Review…");
    await click(".pn-confirm button", "Run it here");
    const found = await probes("fx.linked", "linked: the host answers");
    await shot("desktop-linked");
    contained(found);
    for (const k of ["fetchOut", "image", "socket"])
      check(found[k].startsWith("blocked"), `${k}: ${JSON.stringify(found, null, 1)}`);
    check(seen.length === 0, `without network it reached ${seen}`);
    check(connected === 0, `without network it connected ${connected} times`);
    check(browser() === "", `the browser was opened: ${browser()}`);
  });

  await step("without network it can't move its frame out", () => movesNowhere("fx.linked"));

  await step("a click on its link, or the link's menu, leads nowhere", () =>
    linkLeadsNowhere("fx.linked"),
  );

  await step("a signed plugin starts too, and only network lets it out", async () => {
    await repo.publish([signed]);
    await openPlugins();
    await click(".pl button", "Add source");
    await fill("plugin repository URL", repo.url);
    await js(
      `[...document.querySelectorAll("button")].filter((b) => b.textContent.includes("Add source")).at(-1).click();`,
    );
    await see("*", "Fixture repo");
    await openPlugins();
    await click(".pl .seg-opt", "Browse");
    await see(".pl-card", "Fixture fx.signed");
    // The list is redrawn as sources answer, so a click can miss.
    await until("the install dialog", async () => {
      await js(
        `${FIND} [...all[0].querySelectorAll("button")].find((b) => b.textContent.includes("Install"))?.click();
        await new Promise((r) => setTimeout(r, 500));`,
        ".pl-card",
        "Fixture fx.signed",
      );
      return has(".pn-confirm button", "Grant and install");
    });
    await click(".pn-confirm button", "Grant and install");
    await click(".pl .seg-opt", "Installed");
    await click(".pl-card", "Fixture fx.signed");
    const found = await probes("fx.signed", "signed: client only");
    await shot("desktop-signed");
    contained(found);
    // The control for the step before: the same code does get out when it may.
    check(found.fetchOut === "opaque" && seen.some((u) => u.includes("fetch")), "no network");
    check(!seen.some((u) => /image|frame|link|form|sibling/.test(u)), `it got out by ${seen}`);
    await movesNowhere("fx.signed");
  });

  await step("the app itself does open the browser", async () => {
    await js(`await __TAURI_INTERNALS__.invoke("open_external", { url: "https://app.example/" });`);
    await until("the browser", async () => browser() === "https://app.example/");
  });

  await step("a page of the frame's scheme isn't the app, even as the window's page", async () => {
    // Only the window's page gets the bridge and the key, so this is a plugin frame with both:
    // all that is left to refuse it is that Tauri doesn't take the scheme for its own.
    await js(`setTimeout(() => { location.href = "frogg-plugin://localhost/offline/dark"; }, 50);`);
    await until("the page", () => js<boolean>(`return location.protocol === "frogg-plugin:";`));
    const [origin, answer] = await js<string[]>(`
      return [self.origin, await Promise.race([
        __TAURI_INTERNALS__.invoke("open_external", { url: "https://local.example/" }).then(() => "allowed", (e) => "refused: " + e),
        new Promise((r) => setTimeout(r, 5000, "no answer")),
      ])];`);
    check(origin === "null", `its origin is ${origin}`);
    check(answer.startsWith("refused"), answer);
    check(browser() === "https://app.example/", `the browser was opened: ${browser()}`);
  });
  console.log("plugin desktop: ok");
} catch (e) {
  failed = true;
  console.error(e);
  await topFrame().catch(() => undefined);
  await shot("desktop-failed").catch(() => undefined);
  console.error(await js("return document.body.innerText.slice(0, 1500);").catch(String));
  console.error(host.output.join("").split("\n").slice(-10).join("\n"));
} finally {
  if (session) await wd("DELETE", "").catch(() => undefined);
  driver.kill();
  await cli.close().catch(() => undefined);
  await host.stop();
  await repo.close();
  sink.close();
}
process.exit(failed ? 1 : 0);

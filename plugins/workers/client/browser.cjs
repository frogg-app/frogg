// Sends a Playwright script's browser to a Frogg Worker, without changing the script:
//   NODE_OPTIONS="--require=/path/to/browser.cjs" node script.mjs
// Falls back to a browser on this machine when no worker is free, or when the script needs
// something only this machine has. Set FROGG_BROWSER=local to turn it off.
//
// Frogg can set this for every agent, so it is loaded by every Node program they run: it has to work
// in old versions of Node, cost nothing without Playwright, and never throw.
"use strict";

const url = process.env.FROGG_BROWSER_URL || "ws://127.0.0.1:6971/";
const said = new Set();
const say = (m) => {
  if (said.has(m)) return;
  said.add(m);
  process.stderr.write(`[frogg-workers] ${m}\n`);
};
// Options the worker's browser takes as they are. Anything else keeps the browser here.
const PASS = new Set(["args", "ignoreDefaultArgs", "headless", "chromiumSandbox"]);
const HERE = new Set([
  "timeout",
  "slowMo",
  "logger",
  "handleSIGINT",
  "handleSIGTERM",
  "handleSIGHUP",
]);
/** Flags that name something on this machine. */
const LOCAL_FLAG =
  /^--(user-data-dir|load-extension|disable-extensions-except|proxy-|remote-debugging|host-resolver-rules|use-file-for|use-fake-ui-for|js-flags=.*[/\\])/;
/** Chromium as Playwright or the system installs it: the worker's own does the same. */
const USUAL =
  /[/\\]ms-playwright[/\\]chromium[^/\\]*[/\\]|^\/(usr|snap)\/(local\/)?(s?bin|lib\/chromium)\/(chromium|chrome)[\w-]*$/;
/** A script adds this when it may be drawn by the worker's graphics card. Chromium ignores it. */
const GPU = "--frogg-worker-gpu";
const SOFTWARE =
  /^--(use-gl=|use-angle=|disable-gpu($|-)|enable-unsafe-swiftshader$|use-webgpu-adapter=swiftshader)/;
const REASONS = [
  [/ 503 /, "no worker is free"],
  [/ECONNREFUSED/, "Frogg Workers isn't running"],
  [/ 428 |version mismatch/i, "no worker has this project's Playwright version"],
];
/** After a failure that took long, how long the browsers of this program stay here. */
const REST_MS = 60_000;
const LONG_MS = 5000;
const done = new WeakSet();
let restUntil = 0;

/** The flags for the worker. With its graphics card, software drawing is only the fallback. */
function flags(args) {
  if (!args.includes(GPU)) return args;
  return [
    ...args.filter((a) => a !== GPU && !SOFTWARE.test(a)),
    "--enable-gpu",
    "--ignore-gpu-blocklist",
    "--enable-gpu-rasterization",
    "--enable-unsafe-swiftshader",
  ];
}

/** Why the browser has to stay here, or nothing. */
function local(options) {
  const why = Object.keys(options).filter((k) => {
    const v = options[k];
    if (v === undefined || PASS.has(k) || HERE.has(k)) return false;
    if (k === "channel") return v !== "chromium";
    if (k === "executablePath") return !USUAL.test(String(v));
    return true;
  });
  if (options.headless === false) why.push("headless: false");
  const args = Array.isArray(options.args) ? options.args : [];
  return why.concat(args.filter((a) => LOCAL_FLAG.test(a)).map((a) => a.split("=")[0]));
}

function wrap(chromium) {
  if (done.has(chromium)) return;
  done.add(chromium);
  const launch = chromium.launch.bind(chromium);
  chromium.launch = async (options = {}) => {
    const other = local(options);
    if (other.length > 0) {
      say(`browser stays on this machine (${other.join(", ")})`);
      return launch(options);
    }
    if (Date.now() < restUntil) return launch(options);
    const remote = { channel: "chromium" };
    for (const k of PASS) if (options[k] !== undefined) remote[k] = options[k];
    if (remote.args) remote.args = flags(remote.args);
    const t = Date.now();
    try {
      const browser = await chromium.connect(url, {
        // The sandbox has no network. Pages load through this script, as they would from here.
        exposeNetwork: "*",
        timeout: 45_000,
        slowMo: options.slowMo,
        headers: { "x-playwright-launch-options": JSON.stringify(remote) },
      });
      say(`browser runs on a Frogg Worker (ready in ${((Date.now() - t) / 1000).toFixed(1)} s)`);
      let closing = false;
      const close = browser.close.bind(browser);
      browser.close = (o) => ((closing = true), close(o));
      browser.on("disconnected", () => {
        if (!closing)
          say(
            "the worker stopped the browser (its computer may be busy). Run this again, or with FROGG_BROWSER=local.",
          );
      });
      require("./files.cjs").serveFiles(browser);
      return browser;
    } catch (e) {
      const known = REASONS.find(([pattern]) => pattern.test(e.message));
      if (Date.now() - t > LONG_MS) restUntil = Date.now() + REST_MS;
      say(`browser stays on this machine: ${known ? known[1] : e.message.split("\n")[0]}`);
      return launch(options);
    }
  };
}

if (process.env.FROGG_BROWSER !== "local") {
  const Module = require("node:module");
  const load = Module._load;
  Module._load = function (request, parent, ...rest) {
    const out = load.call(this, request, parent, ...rest);
    if (parent && parent.filename && parent.filename.includes("playwright")) {
      try {
        const c =
          (out && out.chromium) ||
          (out && out.inprocess && out.inprocess.playwright && out.inprocess.playwright.chromium);
        if (c && typeof c.launch === "function" && typeof c.connect === "function") wrap(c);
      } catch {}
    }
    return out;
  };
}

module.exports = { flags, local };

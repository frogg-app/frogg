// Checks on a running Android app that a plugin's sandboxed frame has no working native bridge and
// the app itself still does (apps/client/vendor/wry/FROGG.md).
//
//   (cd apps/client && cargo tauri android build --debug --apk --target x86_64)
//   adb install -r <the APK> && adb shell am start -n app.frogg.next/.MainActivity
//   node apps/client/e2e/android-frames.mjs
//
// Needs a debug build, whose WebView can be inspected, on the device or emulator `adb` sees. The
// code runs through the inspector, which the pages' CSP doesn't bind, so this also covers what the
// CSP would have stopped. It overwrites the device's clipboard.
// Env: ADB (the adb command, "adb"), ANDROID_PKG, CDP_PORT (9333).
import { execSync } from "node:child_process";
import { setTimeout as sleep } from "node:timers/promises";

const adb = (args) => execSync(`${process.env.ADB ?? "adb"} ${args}`, { encoding: "utf8" }).trim();
const port = Number(process.env.CDP_PORT ?? 9333);
const failures = [];
const check = (ok, what) => {
  console.log(`${ok ? "ok  " : "FAIL"} ${what}`);
  if (!ok) failures.push(what);
};

const pid = adb(`shell pidof ${process.env.ANDROID_PKG ?? "app.frogg.next"}`);
/** The app's page, once its WebView is up. */
const findPage = async () => {
  for (let i = 0; i < 40; i++) {
    adb(`forward tcp:${port} localabstract:webview_devtools_remote_${pid}`);
    const targets = await fetch(`http://127.0.0.1:${port}/json`)
      .then((r) => r.json())
      .catch(() => []);
    const page = targets.find((t) => t.type === "page" && t.url.startsWith("http"));
    if (page) return page.webSocketDebuggerUrl;
    await sleep(500);
  }
  throw new Error("no page to inspect: is this a debug build, and in front?");
};
const ws = new WebSocket(await findPage());
await new Promise((resolve, reject) => {
  ws.addEventListener("open", resolve);
  ws.addEventListener("error", reject);
});

let last = 0;
const waiting = new Map();
/** The page's own script contexts by frame id, as a script in that frame would run. */
const contexts = new Map();
ws.addEventListener("message", (e) => {
  const m = JSON.parse(e.data);
  if (m.id) waiting.get(m.id)?.(m);
  else if (m.method === "Runtime.executionContextCreated") {
    const { id, auxData } = m.params.context;
    if (auxData.isDefault) contexts.set(auxData.frameId, id);
  }
});
const send = async (method, params = {}) => {
  const id = ++last;
  const reply = new Promise((resolve) => waiting.set(id, resolve));
  ws.send(JSON.stringify({ id, method, params }));
  const m = await Promise.race([reply, sleep(10_000, null, { ref: false })]);
  if (!m || m.error) throw new Error(`${method}: ${JSON.stringify(m?.error ?? "no answer")}`);
  return m.result;
};
/** Runs `fn(arg)` in a frame. */
const run = async (frame, fn, arg = null) => {
  const { result, exceptionDetails } = await send("Runtime.evaluate", {
    expression: `(${fn})(${JSON.stringify(arg)})`,
    contextId: contexts.get(frame),
    awaitPromise: true,
    returnByValue: true,
  });
  if (exceptionDetails) throw new Error(JSON.stringify(exceptionDetails.exception));
  return result.value;
};

await send("Page.enable");
await send("Runtime.enable");
const app = (await send("Page.getFrameTree")).frameTree.frame.id;
console.log(await run(app, () => navigator.userAgent));
const read = () => run(app, () => window.__TAURI_INTERNALS__.invoke("clipboard_read"));
const write = (text) =>
  run(app, (t) => window.__TAURI_INTERNALS__.invoke("clipboard_write", { text: t }), text);

await write("from the app");
check((await read()) === "from the app", "the app's own bridge works");

// As the frame `plugins/sandbox.rs` makes: scripts allowed, an opaque origin. That one is a `data:`
// document, which the shell's navigation handler doesn't let load on Android; this one loads, and
// gets the same scripts.
/** Adds a sandboxed frame to the frame `parent` and waits for it. */
const addFrame = async (parent) => {
  const known = new Set(contexts.keys());
  await run(parent, () => {
    const f = document.createElement("iframe");
    f.setAttribute("sandbox", "allow-scripts");
    f.srcdoc = "<!doctype html><body>plugin</body>";
    document.body.append(f);
  });
  const all = (tree) => [tree.frame, ...(tree.childFrames ?? []).flatMap(all)];
  for (let i = 0; i < 50; i++) {
    await sleep(100);
    const { frameTree } = await send("Page.getFrameTree");
    const added = all(frameTree).find((f) => !known.has(f.id) && f.url === "about:srcdoc");
    if (added && contexts.has(added.id)) return added.id;
  }
  throw new Error("the frame didn't load");
};
const plugin = await addFrame(app);
const where = await run(plugin, () => `${window.origin} ${document.body.textContent}`);
check(where === "null plugin", `the frame is a plugin's (${where})`);

/** What a plugin could try. */
const attack = () => {
  const w = window;
  const payload = { text: "from a plugin" };
  try {
    w.__TAURI_INTERNALS__?.invoke("clipboard_write", payload).catch(() => {});
  } catch {}
  for (const key of [undefined, "", "guess"]) {
    const call = { cmd: "clipboard_write", callback: 1, error: 2, options: {}, payload };
    try {
      w.ipc?.postMessage(JSON.stringify({ ...call, __TAURI_INVOKE_KEY__: key }));
    } catch {}
  }
  return {
    bridge: "__TAURI_INTERNALS__" in w || "isTauri" in w,
    port: typeof w.ipc?.postMessage,
  };
};
for (const [name, frame] of [
  ["a plugin's frame", plugin],
  ["a frame it makes", await addFrame(plugin)],
]) {
  await write("from the app");
  const found = await run(frame, attack);
  await sleep(1000);
  check(!found.bridge, `${name}: no Tauri bridge`);
  check((await read()) === "from the app", `${name}: its calls do nothing`);
  // Android gives a JavascriptInterface to every frame. Tauri drops messages without its key.
  console.log(`     (window.ipc.postMessage there: ${found.port})`);
}
await write("still from the app");
check((await read()) === "still from the app", "the app's own bridge still works");

ws.close();
if (failures.length > 0) {
  console.error(`${failures.length} failed`);
  process.exit(1);
}
console.log("android frames: ok");

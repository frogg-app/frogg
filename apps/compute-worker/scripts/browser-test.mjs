// End-to-end test: drives a browser on a Frogg Worker and compares it with one on this machine.
// Usage: node browser-test.mjs [ws://127.0.0.1:6971/] [--no-local]
import http from "node:http";
import { chromium } from "playwright";

const url = process.argv.find((a) => a.startsWith("ws:")) ?? "ws://127.0.0.1:6971/";
const args = ["--enable-gpu", "--ignore-gpu-blocklist", "--enable-gpu-rasterization"];
const cards = Array.from(
  { length: 240 },
  (_, i) => `<div class=c><b>Item ${i}</b><p>Text that wraps over a few lines, row ${i}.</p></div>`,
).join("");
const body = `<!doctype html><title>from the dev server</title><style>body{margin:0;font:14px sans-serif;background:linear-gradient(120deg,#123,#264);color:#eee;display:grid;grid-template-columns:repeat(4,1fr);gap:12px}.c{padding:14px;border-radius:14px;background:#fff2;backdrop-filter:blur(12px);box-shadow:0 8px 24px #0006}</style>${cards}<script>document.title+=" ok"</script>`;
let hits = 0;
const server = http.createServer((_, r) => {
  hits++;
  r.setHeader("content-type", "text/html");
  r.end(body);
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));
const page_url = `http://localhost:${server.address().port}/`;
const ms = (t) => `${Math.round(performance.now() - t)} ms`;

async function measure(name, open) {
  let t = performance.now();
  const browser = await open();
  console.log(`\n[${name}]\n  browser ready: ${ms(t)}`);
  try {
    const page = await browser.newPage({
      viewport: { width: 1280, height: 720 },
    });
    t = performance.now();
    await page.goto(page_url);
    const title = await page.title();
    console.log(
      `  page from this machine's localhost: ${
        title === "from the dev server ok" ? "ok" : `WRONG (${title})`
      }, ${ms(t)}`,
    );
    const gpu = await page.evaluate(() => {
      const g = document.createElement("canvas").getContext("webgl");
      const e = g?.getExtension("WEBGL_debug_renderer_info");
      return g ? g.getParameter(e ? e.UNMASKED_RENDERER_WEBGL : g.RENDERER) : "none";
    });
    console.log(`  WebGL: ${gpu}`);
    t = performance.now();
    for (let i = 0; i < 100; i++) await page.evaluate("1");
    console.log(`  one round trip: ${((performance.now() - t) / 100).toFixed(1)} ms`);
    for (const n of [1, 8]) {
      const pages = await Promise.all(
        Array.from({ length: n }, async () => {
          const p = await browser.newPage({
            viewport: { width: 1280, height: 720 },
          });
          await p.goto(page_url);
          return p;
        }),
      );
      let shots = 0,
        bytes = 0;
      t = performance.now();
      await Promise.all(
        pages.map(async (p) => {
          for (let k = 1; performance.now() - t < 6000; k++) {
            await p.evaluate((y) => scrollTo(0, y), (k * 180) % 4000);
            bytes += (await p.screenshot()).length;
            shots++;
          }
        }),
      );
      const s = (performance.now() - t) / 1000;
      console.log(
        `  screenshots, ${n} page(s): ${(shots / s).toFixed(1)} /s, ${(bytes / s / 1e6).toFixed(
          1,
        )} MB/s`,
      );
      await Promise.all(pages.map((p) => p.close()));
    }
  } finally {
    await browser.close();
  }
}
let failed = false;
try {
  await measure("Frogg Worker", () =>
    chromium.connect(url, {
      exposeNetwork: "<loopback>",
      timeout: 120000,
      headers: {
        "x-playwright-launch-options": JSON.stringify({
          channel: "chromium",
          args,
        }),
      },
    }),
  );
  if (!process.argv.includes("--no-local"))
    await measure("this machine", () => chromium.launch({ channel: "chromium", args }));
} catch (e) {
  failed = true;
  console.log(`FAILED: ${e.message.split("\n").slice(0, 4).join(" | ")}`);
}
server.close();
console.log(`\ndev server requests: ${hits}`);
process.exit(failed ? 1 : 0);

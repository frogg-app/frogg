// Draws the worker's icon: Frogg's gem (apps/client/ui/src/components/logo.rs) with the frog in its
// corner. Writes assets/icon.ico, logo-32.png and logo-64.png. Usage: node make-icon.mjs [preview.png]
import { readFileSync, writeFileSync } from "node:fs";
import { chromium } from "playwright";

const assets = new URL("../assets/", import.meta.url);
const frog = `data:image/png;base64,${readFileSync(new URL("frog.png", assets), "base64")}`;
const HEX = "12,1 22,7 22,17 12,23 2,17 2,7";

function svg(size) {
  // Small icons need a bigger frog and a wider gap round it.
  const small = size <= 24;
  const [k, gap] = small ? [15, 1.1] : [13.5, 0.8];
  const image = `<image href="${frog}" x="${24 - k}" y="${24 - k * 0.92}" width="${k}" height="${k}" style="filter:brightness(${small ? 1.45 : 1.2})"/>`;
  const ring = Array.from({ length: 16 }, (_, i) => {
    const a = (i * Math.PI) / 8;
    return `<use href="#dark" x="${gap * Math.cos(a)}" y="${gap * Math.sin(a)}"/>`;
  }).join("");
  return `<svg xmlns="http://www.w3.org/2000/svg" width="${size}" height="${size}" viewBox="0 0 24 24"><defs>
<linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#a9c1f7"/><stop offset="1" stop-color="#3f5fae"/></linearGradient>
<filter id="f"><feColorMatrix values="0 0 0 0 0  0 0 0 0 0  0 0 0 0 0  0 0 0 4 0"/></filter>
<g id="dark" filter="url(#f)">${image}</g>
<mask id="m"><rect width="24" height="24" fill="#fff"/>${ring}</mask></defs>
<g mask="url(#m)"><polygon points="${HEX}" fill="url(#g)"/><polygon points="12,1 22,7 12,12" fill="#fff" opacity=".28"/><polygon points="2,17 12,12 12,23" opacity=".25"/></g>${image}</svg>`;
}

const browser = await chromium.launch();
const page = await browser.newPage();
const shot = async (width, height, html, omitBackground) => {
  await page.setViewportSize({ width, height });
  await page.setContent(`<body style="margin:0">${html}`);
  await page.waitForTimeout(150);
  return page.screenshot({ omitBackground });
};
const sizes = [16, 24, 32, 48, 64, 256];
const png = {};
for (const s of sizes)
  png[s] = await shot(s, s, svg(s).replace("<svg", '<svg style="display:block"'), true);
writeFileSync(new URL("logo-32.png", assets), png[32]);
writeFileSync(new URL("logo-64.png", assets), png[64]);

const head = Buffer.alloc(6 + 16 * sizes.length);
head.writeUInt16LE(1, 2);
head.writeUInt16LE(sizes.length, 4);
let at = head.length;
sizes.forEach((s, i) => {
  const o = 6 + 16 * i;
  head[o] = head[o + 1] = s & 255;
  head.writeUInt16LE(1, o + 4);
  head.writeUInt16LE(32, o + 6);
  head.writeUInt32LE(png[s].length, o + 8);
  head.writeUInt32LE(at, o + 12);
  at += png[s].length;
});
writeFileSync(new URL("icon.ico", assets), Buffer.concat([head, ...sizes.map((s) => png[s])]));

if (process.argv[2]) {
  const img = (s, z) =>
    `<img src="data:image/png;base64,${png[s].toString("base64")}" height="${z}" style="margin:8px;image-rendering:${z > s ? "pixelated" : "auto"}">`;
  const row = (bg) =>
    `<div style="background:${bg}">${img(256, 200)}${img(32, 128)}${img(16, 128)}${img(32, 32)}${img(24, 24)}${img(16, 16)}</div>`;
  writeFileSync(process.argv[2], await shot(680, 450, row("#1b1c20") + row("#eee"), false));
}
await browser.close();

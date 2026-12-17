// Markdown tables in a card's text become PNG images: Discord renders neither markdown tables nor
// SVG, and code-block tables wrap on phones. Drawn as SVG, rasterised with ImageMagick `convert`.
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const TABLE = /(?:^\|.*\|[ \t]*\n){2,}(?:^\|.*\|[ \t]*(?:\n|$))*/gm;
const SEP = /^\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?$/;

const cells = (line) =>
  line
    .trim()
    .replace(/^\||\|$/g, "")
    .split("|")
    .map((c) => c.trim().replace(/`|\*\*/g, ""));
const esc = (s) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

export function tableSvg(rows) {
  const n = Math.max(...rows.map((r) => r.length));
  const CH = 13.2,
    PAD = 18,
    RH = 56;
  const widths = Array.from(
    { length: n },
    (_, i) => Math.min(48, Math.max(...rows.map((r) => (r[i] ?? "").length))) * CH + PAD * 2,
  );
  const W = widths.reduce((a, b) => a + b, 0) + 20,
    H = RH * rows.length + 20;
  const s = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}"><rect width="100%" height="100%" rx="12" fill="#1e1f22"/>`,
  ];
  rows.forEach((r, i) => {
    const y = 10 + i * RH;
    if (i === 0)
      s.push(`<rect x="10" y="${y}" width="${W - 20}" height="${RH}" rx="8" fill="#2b2d31"/>`);
    else if (i % 2 === 0)
      s.push(`<rect x="10" y="${y}" width="${W - 20}" height="${RH}" fill="#232428"/>`);
    let x = 10;
    for (let c = 0; c < n; c++) {
      const t = r[c] ?? "";
      const text = t.length > 48 ? t.slice(0, 47) + "…" : t;
      const mono = c === 0 && i > 0;
      s.push(
        `<text x="${x + PAD}" y="${y + 36}" font-family="${mono ? "DejaVu Sans Mono" : "DejaVu Sans"}" font-size="22" font-weight="${i === 0 ? "bold" : "normal"}" fill="${c === 0 ? "#7dd3a0" : "#e3e5e8"}">${esc(text)}</text>`,
      );
      x += widths[c];
    }
  });
  s.push("</svg>");
  return s.join("");
}

// Returns { text, images }: each table swapped for a PNG path. A table that fails to render stays as text.
export function tablesToImages(text) {
  const images = [];
  const out = text.replace(TABLE, (block) => {
    const lines = block.trim().split("\n");
    if (!SEP.test(lines[1]?.trim() ?? "")) return block;
    const rows = [lines[0], ...lines.slice(2)].map(cells);
    const dir = mkdtempSync(join(tmpdir(), "discord-table-"));
    const svg = join(dir, "table.svg"),
      png = join(dir, "table.png");
    writeFileSync(svg, tableSvg(rows));
    const r = spawnSync("convert", ["-background", "none", "-density", "144", svg, `PNG32:${png}`]);
    if (r.status !== 0) return block;
    images.push(png);
    return "";
  });
  return { text: out.replace(/\n{3,}/g, "\n\n").trim(), images };
}

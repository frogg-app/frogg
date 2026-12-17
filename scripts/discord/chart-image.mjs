// Chart templates for triage cards. A fenced block ```chart bar|timeline|grid``` in a card's text is
// drawn as a PNG in the card (SVG rasterised with ImageMagick `convert`; Discord shows neither SVG nor
// markdown charts). Formats, one item per line:
//   bar:      Label: 12
//   timeline: 14:05 | Label | ok|fail|run|skip
//   grid:     first line is the header (| col | col), then Row | ok | fail | run | skip
import { spawnSync } from "node:child_process";
import { mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const BG = "#1e1f22",
  PANEL = "#2b2d31",
  TEXT = "#e3e5e8",
  DIM = "#949ba4",
  ACCENT = "#7dd3a0";
const STATUS = { ok: "#3ba55d", fail: "#ed4245", run: "#faa61a", skip: "#4e5058" };
const SANS = "DejaVu Sans",
  MONO = "DejaVu Sans Mono";
const esc = (s) => String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const cut = (s, n) => (s.length > n ? s.slice(0, n - 1) + "…" : s);
const text = (
  x,
  y,
  s,
  { size = 22, fill = TEXT, font = SANS, weight = "normal", anchor = "start" } = {},
) =>
  `<text x="${x}" y="${y}" font-family="${font}" font-size="${size}" font-weight="${weight}" fill="${fill}" text-anchor="${anchor}">${esc(s)}</text>`;
const frame = (W, H, body) =>
  `<svg xmlns="http://www.w3.org/2000/svg" width="${W}" height="${H}"><rect width="100%" height="100%" rx="12" fill="${BG}"/>${body.join("")}</svg>`;
function statusOf(raw) {
  const s = raw.trim().toLowerCase();
  if (STATUS[s]) return s;
  if (/pass|success|done|green/.test(s)) return "ok";
  if (/err|red|fail/.test(s)) return "fail";
  if (/progress|pending|queued|running/.test(s)) return "run";
  return "skip";
}

export function barSvg(lines) {
  const items = lines.map((l) => {
    const i = l.lastIndexOf(":");
    return [cut(l.slice(0, i).trim(), 28), Number(l.slice(i + 1)) || 0];
  });
  const max = Math.max(1, ...items.map(([, v]) => v));
  const LW = Math.max(...items.map(([l]) => l.length)) * 12.5 + 40,
    BW = 520,
    RH = 48,
    W = LW + BW + 110;
  const body = items.flatMap(([l, v], i) => {
    const y = 20 + i * RH,
      w = Math.max(4, (v / max) * BW);
    return [
      text(24, y + 31, l, { font: MONO, fill: ACCENT }),
      `<rect x="${LW}" y="${y + 8}" width="${BW}" height="30" rx="6" fill="${PANEL}"/>`,
      `<rect x="${LW}" y="${y + 8}" width="${w}" height="30" rx="6" fill="${ACCENT}"/>`,
      text(LW + BW + 16, y + 31, v, { weight: "bold" }),
    ];
  });
  return frame(W, items.length * RH + 40, body);
}

export function timelineSvg(lines) {
  const items = lines.map((l) => l.split("|").map((c) => c.trim()));
  const RH = 60,
    W = 760;
  const body = [
    `<line x1="120" y1="20" x2="120" y2="${items.length * RH + 20}" stroke="${PANEL}" stroke-width="4"/>`,
  ];
  items.forEach(([t, label = "", st = ""], i) => {
    const y = 20 + i * RH + RH / 2;
    body.push(
      text(96, y + 8, t, { font: MONO, fill: DIM, anchor: "end", size: 20 }),
      `<circle cx="120" cy="${y}" r="11" fill="${STATUS[statusOf(st)]}" stroke="${BG}" stroke-width="4"/>`,
      text(150, y + 8, cut(label, 44)),
    );
  });
  return frame(W, items.length * RH + 40, body);
}

export function gridSvg(lines) {
  const rows = lines.map((l) =>
    l
      .trim()
      .replace(/^\||\|$/g, "")
      .split("|")
      .map((c) => c.trim()),
  );
  const [head, ...data] = rows;
  const LW = Math.max(...data.map((r) => r[0].length), 4) * 12.5 + 40,
    CW = Math.max(110, ...head.slice(1).map((h) => h.length * 13 + 30)),
    RH = 52;
  const W = LW + CW * (head.length - 1) + 20;
  const body = [`<rect x="10" y="10" width="${W - 20}" height="${RH}" rx="8" fill="${PANEL}"/>`];
  head.slice(1).forEach((h, c) =>
    body.push(
      text(LW + c * CW + CW / 2, 10 + 34, cut(h, 12), {
        weight: "bold",
        anchor: "middle",
        size: 20,
      }),
    ),
  );
  data.forEach((r, i) => {
    const y = 10 + (i + 1) * RH;
    body.push(text(24, y + 34, cut(r[0], 28), { font: MONO, fill: ACCENT }));
    r.slice(1).forEach((s, c) =>
      body.push(
        `<rect x="${LW + c * CW + 12}" y="${y + 10}" width="${CW - 24}" height="${RH - 20}" rx="6" fill="${STATUS[statusOf(s)]}"/>`,
        text(LW + c * CW + CW / 2, y + 33, statusOf(s), {
          size: 18,
          anchor: "middle",
          weight: "bold",
          fill: BG,
        }),
      ),
    );
  });
  return frame(W, (data.length + 1) * RH + 20, body);
}

const KINDS = { bar: barSvg, timeline: timelineSvg, grid: gridSvg };
const BLOCK = /```chart[ \t]+(bar|timeline|grid)[ \t]*\n([\s\S]*?)```/g;

// Returns { text, images }: each chart block swapped for a PNG path. A block that fails stays as text.
export function chartsToImages(src) {
  const images = [];
  const out = src.replace(BLOCK, (block, kind, raw) => {
    const lines = raw
      .split("\n")
      .map((l) => l.trim())
      .filter(Boolean);
    if (!lines.length) return block;
    const dir = mkdtempSync(join(tmpdir(), "discord-chart-"));
    const svg = join(dir, "chart.svg"),
      png = join(dir, "chart.png");
    try {
      writeFileSync(svg, KINDS[kind](lines));
    } catch {
      return block;
    }
    if (spawnSync("convert", ["-density", "144", svg, png]).status !== 0) return block;
    images.push(png);
    return "";
  });
  return { text: out.replace(/\n{3,}/g, "\n\n").trim(), images };
}

// Chart templates for triage cards. A fenced block ```chart bar|timeline|grid``` in a card's text is
// drawn as a PNG in the card (SVG rasterised with ImageMagick `convert`; Discord shows neither SVG nor
// markdown charts). Formats, one item per line:
//   bar:      Label: 12
//   timeline: 14:05 | Label | ok|fail|run|skip
//   grid:     first line is the header (| col | col), then Row | ok | fail | run | skip
//   diff:     path/to/file +12 -3
//   stats:    Label: value            (2-4 big tiles)
//   spark:    Label: 3 5 4 8 12       (one trend per line)
//   flow:     A -> B -> C             (one chain per row)
//   meter:    Label: 63/100 or Label: 63%
// Text after the kind is a small title: ```chart meter Host memory
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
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

export function barSvg(lines, fit = 0) {
  const items = lines.map((l) => {
    const i = l.lastIndexOf(":");
    return [cut(l.slice(0, i).trim(), 28), Number(l.slice(i + 1)) || 0];
  });
  const max = Math.max(1, ...items.map(([, v]) => v));
  const LW = Math.max(...items.map(([l]) => l.length)) * 12.5 + 40,
    BW = fit ? fit - LW - 110 : 520,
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

export function timelineSvg(lines, fit = 0) {
  const items = lines.map((l) => l.split("|").map((c) => c.trim()));
  const RH = 60,
    W = fit || 760;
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

export function gridSvg(lines, fit = 0) {
  const rows = lines.map((l) =>
    l
      .trim()
      .replace(/^\||\|$/g, "")
      .split("|")
      .map((c) => c.trim()),
  );
  const [head, ...data] = rows;
  const LW = Math.max(...data.map((r) => r[0].length), 4) * 12.5 + 40,
    CW = fit
      ? (fit - LW - 20) / (head.length - 1)
      : Math.max(110, ...head.slice(1).map((h) => h.length * 13 + 30)),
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

export function diffSvg(lines, fit = 0) {
  const items = lines.map((l) => {
    const m = l.match(/^(.*?)\s+\+(\d+)\s+-(\d+)\s*$/);
    return m ? [cut(m[1], 40), +m[2], +m[3]] : [cut(l, 40), 0, 0];
  });
  const max = Math.max(1, ...items.map(([, a, d]) => a + d));
  const LW = Math.max(...items.map(([l]) => l.length)) * 12.5 + 40,
    BW = fit ? fit - LW - 170 : 300,
    RH = 44,
    W = LW + BW + 170;
  const body = items.flatMap(([l, a, d], i) => {
    const y = 20 + i * RH,
      aw = (a / max) * BW,
      dw = (d / max) * BW;
    return [
      text(24, y + 29, l, { font: MONO, size: 20 }),
      `<rect x="${LW}" y="${y + 10}" width="${aw}" height="22" rx="4" fill="${STATUS.ok}"/>`,
      `<rect x="${LW + aw}" y="${y + 10}" width="${dw}" height="22" rx="4" fill="${STATUS.fail}"/>`,
      text(LW + BW + 16, y + 29, `+${a}`, { fill: STATUS.ok, weight: "bold", size: 20 }),
      text(LW + BW + 86, y + 29, `−${d}`, { fill: STATUS.fail, weight: "bold", size: 20 }),
    ];
  });
  return frame(W, items.length * RH + 40, body);
}

export function statsSvg(lines, fit = 0) {
  const items = lines.slice(0, 4).map((l) => {
    const i = l.indexOf(":");
    return [l.slice(0, i).trim(), l.slice(i + 1).trim()];
  });
  const G = 16,
    TW = fit ? (fit - G) / items.length - G : 260,
    TH = 150,
    W = items.length * (TW + G) + G;
  const body = items.flatMap(([l, v], i) => {
    const x = G + i * (TW + G);
    return [
      `<rect x="${x}" y="${G}" width="${TW}" height="${TH}" rx="10" fill="${PANEL}"/>`,
      text(x + 24, G + 90, cut(v, 10), { size: 56, weight: "bold", fill: ACCENT }),
      text(x + 24, G + 130, cut(l, 20), { size: 20, fill: DIM }),
    ];
  });
  return frame(W, TH + G * 2, body);
}

export function sparkSvg(lines, fit = 0) {
  const items = lines.map((l) => {
    const i = l.indexOf(":");
    return [
      cut(l.slice(0, i).trim(), 22),
      l
        .slice(i + 1)
        .trim()
        .split(/[\s,]+/)
        .map(Number)
        .filter((n) => !Number.isNaN(n)),
    ];
  });
  const LW = Math.max(...items.map(([l]) => l.length)) * 12 + 40,
    SW = fit ? fit - LW - 120 : 420,
    RH = 64,
    W = LW + SW + 120;
  const body = items.flatMap(([l, vs], i) => {
    const y = 20 + i * RH,
      lo = Math.min(...vs),
      hi = Math.max(...vs),
      span = hi - lo || 1;
    const pts = vs.map((v, j) => [
      LW + (j / Math.max(1, vs.length - 1)) * SW,
      y + 50 - ((v - lo) / span) * 40,
    ]);
    const [lx, ly] = pts[pts.length - 1] ?? [LW, y + 30];
    return [
      text(24, y + 38, l),
      `<polyline points="${pts.map((p) => p.join(",")).join(" ")}" fill="none" stroke="${ACCENT}" stroke-width="3" stroke-linejoin="round" stroke-linecap="round"/>`,
      `<circle cx="${lx}" cy="${ly}" r="5" fill="${ACCENT}"/>`,
      text(LW + SW + 20, y + 38, vs[vs.length - 1] ?? "", { weight: "bold" }),
    ];
  });
  return frame(W, items.length * RH + 40, body);
}

export function flowSvg(lines, fit = 0) {
  const rows = lines.map((l) => l.split(/\s*(?:->|→)\s*/).map((n) => cut(n.trim(), 18)));
  const most = Math.max(...rows.map((r) => r.length)),
    AG = 60,
    BW = fit
      ? (fit - 40 + AG) / most - AG
      : Math.max(...rows.flat().map((n) => n.length)) * 12.5 + 40,
    BH = 56,
    RH = BH + 40;
  const W = Math.max(...rows.map((r) => r.length)) * (BW + AG) - AG + 40;
  const body = [];
  rows.forEach((r, i) =>
    r.forEach((n, j) => {
      const x = 20 + j * (BW + AG),
        y = 20 + i * RH;
      body.push(
        `<rect x="${x}" y="${y}" width="${BW}" height="${BH}" rx="10" fill="${PANEL}" stroke="${ACCENT}" stroke-width="2"/>`,
        text(x + BW / 2, y + 36, n, { anchor: "middle" }),
      );
      if (j < r.length - 1) {
        // Drawn arrowhead: ImageMagick ignores SVG markers.
        const ax = x + BW + AG - 6,
          ay = y + BH / 2;
        body.push(
          `<line x1="${x + BW + 6}" y1="${ay}" x2="${ax - 10}" y2="${ay}" stroke="${DIM}" stroke-width="3"/>`,
          `<polygon points="${ax - 14},${ay - 8} ${ax},${ay} ${ax - 14},${ay + 8}" fill="${DIM}"/>`,
        );
      }
    }),
  );
  return frame(W, rows.length * RH, body);
}

export function meterSvg(lines, fit = 0) {
  const items = lines.map((l) => {
    const i = l.indexOf(":"),
      v = l.slice(i + 1).trim();
    const m = v.match(/^([\d.]+)\s*(?:\/\s*([\d.]+)|%)?/);
    const pct = m ? Math.min(1, +m[1] / (m[2] ? +m[2] : 100)) : 0;
    return [cut(l.slice(0, i).trim(), 22), v, pct];
  });
  const LW = Math.max(...items.map(([l]) => l.length)) * 12 + 40,
    BW = fit ? fit - LW - 150 : 440,
    RH = 56,
    W = LW + BW + 150;
  const body = items.flatMap(([l, v, p], i) => {
    const y = 20 + i * RH,
      fill = [STATUS.fail, STATUS.run, ACCENT][p >= 0.9 ? 0 : 2 - Number(p >= 0.7)];
    return [
      text(24, y + 34, l),
      `<rect x="${LW}" y="${y + 14}" width="${BW}" height="26" rx="13" fill="${PANEL}"/>`,
      `<rect x="${LW}" y="${y + 14}" width="${Math.max(26, p * BW)}" height="26" rx="13" fill="${fill}"/>`,
      text(LW + BW + 16, y + 34, cut(v, 10), { weight: "bold" }),
    ];
  });
  return frame(W, items.length * RH + 40, body);
}

const KINDS = {
  bar: barSvg,
  timeline: timelineSvg,
  grid: gridSvg,
  diff: diffSvg,
  stats: statsSvg,
  spark: sparkSvg,
  flow: flowSvg,
  meter: meterSvg,
};
const BLOCK = /```chart[ \t]+(\w+)([^\n]*)\n([\s\S]*?)```/g;

// Charts in one card share a width (at least MIN_FIT px), and each one's content stretches to fill it.
const MIN_FIT = 900;
const widthOf = (svg) => Number(svg.match(/width="([\d.]+)"/)[1]);

// Returns { text, images }: each chart block swapped for a PNG path. A block that fails stays as text.
export function chartsToImages(src) {
  const found = [];
  for (const [block, kind, title, raw] of src.matchAll(BLOCK)) {
    const lines = raw
      .split("\n")
      .map((l) => l.trim())
      .filter(Boolean);
    if (!KINDS[kind] || !lines.length) continue;
    try {
      found.push({ block, kind, title: title.trim(), lines, w: widthOf(KINDS[kind](lines)) });
    } catch {
      // stays as text
    }
  }
  const fit = Math.max(MIN_FIT, ...found.map((f) => f.w));
  const images = [];
  let out = src;
  for (const f of found) {
    const dir = mkdtempSync(join(tmpdir(), "discord-chart-"));
    const svg = join(dir, "chart.svg"),
      png = join(dir, "chart.png");
    try {
      writeFileSync(svg, titled(KINDS[f.kind](f.lines, fit), f.title));
    } catch {
      continue;
    }
    if (
      spawnSync("convert", ["-background", "none", "-density", "144", svg, `PNG32:${png}`])
        .status !== 0
    )
      continue;
    images.push(png);
    out = out.replace(f.block, "");
  }
  return { text: out.replace(/\n{3,}/g, "\n\n").trim(), images };
}

// A small title above the chart: the body shifts down 40px under it.
function titled(svg, title) {
  if (!title) return svg;
  const h = Number(svg.match(/height="(\d+(?:\.\d+)?)"/)[1]) + 40;
  return svg
    .replace(/height="[\d.]+"/, `height="${h}"`)
    .replace(
      /(<rect width="100%"[^>]*\/>)([\s\S]*)<\/svg>$/,
      (_, bg, body) =>
        `${bg}${text(24, 38, title, { size: 18, fill: DIM, weight: "bold" })}<g transform="translate(0,30)">${body}</g></svg>`,
    );
}

// Widen an image's SVG (kept beside its PNG) to `w` and re-render, so stacked charts line up.
function widen(png, w) {
  const svgPath = png.replace(/\.png$/, ".svg");
  if (!existsSync(svgPath)) return png;
  const svg = readFileSync(svgPath, "utf8").replace(/width="[\d.]+"/, `width="${w}"`);
  const out = png.replace(/\.png$/, "-w.png"),
    src = svgPath.replace(/\.svg$/, "-w.svg");
  writeFileSync(src, svg);
  return spawnSync("convert", ["-background", "none", "-density", "144", src, `PNG32:${out}`])
    .status === 0
    ? out
    : png;
}
const svgWidth = (png) => {
  const p = png.replace(/\.png$/, ".svg");
  return existsSync(p) ? Number(readFileSync(p, "utf8").match(/width="([\d.]+)"/)[1]) : 0;
};

// Several charts in one card are stacked into a single image: Discord's gallery crops side-by-side tiles.
export function stackImages(paths) {
  if (paths.length < 2) return paths;
  const out = join(mkdtempSync(join(tmpdir(), "discord-stack-")), "charts.png");
  // A 16px transparent gap between charts.
  const w = Math.max(...paths.map(svgWidth));
  paths = paths.map((p) => (w && svgWidth(p) < w ? widen(p, w) : p));
  const args = paths.flatMap((p, i) => (i ? ["-size", "1x16", "xc:none", p] : [p]));
  const r = spawnSync("convert", ["-background", "none", ...args, "-append", out]);
  return r.status === 0 ? [out] : paths;
}

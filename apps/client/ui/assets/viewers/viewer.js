// Puts a file the WebView can't show by itself into `host`: PDF pages, HEIC and TIFF pictures, a
// font's letters. Loaded on demand by ui/src/views/panels/media_view.rs.

const at = (path) => new URL(path, import.meta.url).href;
const cleanups = new WeakMap();

/** Shows `url` (a blob URL) as `kind`; rejects when it can't be shown. */
export async function mount(host, kind, url) {
  const state = { gone: false, undo: [] };
  cleanups.set(host, state);
  const buffer = await (await fetch(url)).arrayBuffer();
  if (state.gone) return;
  const show = { pdf, font }[kind] ?? picture;
  await show(host, buffer, state, kind);
}

export function unmount(host) {
  const state = cleanups.get(host);
  if (!state) return;
  state.gone = true;
  for (const undo of state.undo.splice(0)) undo();
}

function onGone(state, undo) {
  if (state.gone) undo();
  else state.undo.push(undo);
}

function el(tag, className, text) {
  const e = document.createElement(tag);
  e.className = className;
  if (text !== undefined) e.textContent = text;
  return e;
}

async function picture(host, buffer, state, kind) {
  const worker = new Worker(at("decode-worker.js"));
  onGone(state, () => worker.terminate());
  const image = await new Promise((resolve, reject) => {
    worker.addEventListener("error", (e) => reject(new Error(e.message)));
    worker.addEventListener("message", ({ data }) => {
      if (data.error) reject(new Error(data.error));
      else resolve(data.image);
    });
    worker.postMessage({ kind, buffer }, { transfer: [buffer] });
  });
  worker.terminate();
  if (state.gone) return;
  const canvas = el("canvas", "");
  canvas.width = image.width;
  canvas.height = image.height;
  canvas.getContext("2d").putImageData(new ImageData(image.data, image.width, image.height), 0, 0);
  host.replaceChildren(canvas);
}

let fonts = 0;

async function font(host, buffer, state) {
  const family = `frogg-preview-${++fonts}`;
  const face = await new FontFace(family, buffer).load();
  if (state.gone) return;
  document.fonts.add(face);
  onGone(state, () => document.fonts.delete(face));
  const sample = el("div", "pn-font");
  sample.style.fontFamily = `"${family}"`;
  sample.append(
    el("p", "pn-font-big", "Aa Bb Cc 123"),
    el("p", "pn-font-mid", "ABCDEFGHIJKLMNOPQRSTUVWXYZ"),
    el("p", "pn-font-mid", "abcdefghijklmnopqrstuvwxyz"),
    el("p", "pn-font-mid", "0123456789 !?&@#%$€£ ()[]{} +-*/="),
    el("p", "", "The quick brown fox jumps over the lazy dog."),
  );
  host.replaceChildren(sample);
}

const MIN_ZOOM = 0.5;
const MAX_ZOOM = 4;
// Canvases past this many pixels come out blank in some WebViews.
const MAX_CANVAS_PIXELS = 16_000_000;

async function pdf(host, buffer, state) {
  const lib = await import("./pdfjs/pdf.min.mjs");
  if (state.gone) return;
  lib.GlobalWorkerOptions.workerSrc = at("pdfjs/pdf.worker.min.mjs");
  const task = lib.getDocument({
    data: new Uint8Array(buffer),
    cMapUrl: at("pdfjs/cmaps/"),
    cMapPacked: true,
    standardFontDataUrl: at("pdfjs/standard_fonts/"),
    iccUrl: at("pdfjs/iccs/"),
    wasmUrl: at("pdfjs/wasm/"),
  });
  onGone(state, () => void task.destroy());
  // A locked PDF would otherwise wait for a password forever.
  const locked = new Promise((_, reject) => {
    task.onPassword = () => reject(new Error("password"));
  });
  const doc = await Promise.race([task.promise, locked]);
  const first = (await doc.getPage(1)).getViewport({ scale: 1 });
  if (state.gone) return;

  let zoom = 1;
  const bar = el("div", "pn-pdf-bar t-mono");
  const where = el("span", "", `1 / ${doc.numPages}`);
  const button = (label, name, run) => {
    const b = el("button", "icon-btn", label);
    b.type = "button";
    b.setAttribute("aria-label", name);
    b.addEventListener("click", run);
    return b;
  };
  const percent = el("span", "", "100%");
  const scroller = el("div", "pn-pdf-pages");
  bar.append(
    where,
    el("span", "spacer"),
    button("−", "Zoom out", () => setZoom(zoom / 1.25)),
    percent,
    button("+", "Zoom in", () => setZoom(zoom * 1.25)),
  );
  const pages = Array.from({ length: doc.numPages }, (_, i) => {
    const box = el("div", "pn-pdf-page");
    scroller.append(box);
    return { n: i + 1, box, width: first.width, height: first.height, near: false, job: 0 };
  });
  host.replaceChildren(bar, scroller);

  // Pages fit the width at 100%, up to a comfortable reading size.
  const scaleOf = (p) => {
    const room = Math.max(120, scroller.clientWidth - 32);
    return (Math.min(room, 1000) / p.width) * zoom;
  };
  const size = (p) => {
    const scale = scaleOf(p);
    p.box.style.width = `${Math.floor(p.width * scale)}px`;
    p.box.style.height = `${Math.floor(p.height * scale)}px`;
  };
  const clear = (p) => {
    p.job += 1;
    p.render?.cancel();
    p.render = null;
    p.box.replaceChildren();
  };
  const draw = async (p) => {
    p.job += 1;
    p.render?.cancel();
    const job = p.job;
    const stale = () => state.gone || p.job !== job;
    const page = await doc.getPage(p.n);
    if (stale()) return;
    ({ width: p.width, height: p.height } = page.getViewport({ scale: 1 }));
    size(p);
    const viewport = page.getViewport({ scale: scaleOf(p) });
    const wanted = window.devicePixelRatio || 1;
    const most = Math.sqrt(MAX_CANVAS_PIXELS / (viewport.width * viewport.height));
    const ratio = Math.min(wanted, most);
    const canvas = el("canvas", "");
    canvas.width = Math.floor(viewport.width * ratio);
    canvas.height = Math.floor(viewport.height * ratio);
    p.render = page.render({
      canvas,
      viewport,
      transform: ratio === 1 ? null : [ratio, 0, 0, ratio, 0, 0],
    });
    await p.render.promise;
    if (stale()) return;
    // Selectable text over the picture.
    const text = el("div", "pn-pdf-text");
    text.style.setProperty("--total-scale-factor", String(viewport.scale));
    p.box.replaceChildren(canvas, text);
    const layer = new lib.TextLayer({
      textContentSource: page.streamTextContent(),
      container: text,
      viewport,
    });
    await layer.render();
  };
  const redraw = (p) =>
    draw(p).catch((e) => {
      if (e?.name !== "RenderingCancelledException" && !state.gone) {
        console.warn(`PDF page ${p.n}: ${e?.message ?? e}`);
      }
    });
  const layout = () => {
    // Keep the same spot in view.
    const spot = scroller.scrollTop / Math.max(1, scroller.scrollHeight);
    for (const p of pages) size(p);
    scroller.scrollTop = spot * scroller.scrollHeight;
    for (const p of pages) if (p.near) redraw(p);
  };
  function setZoom(to) {
    zoom = Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, to));
    percent.textContent = `${Math.round(zoom * 100)}%`;
    layout();
  }

  for (const p of pages) size(p);
  // Only the pages near the screen hold a picture.
  const byBox = new Map(pages.map((p) => [p.box, p]));
  const seen = new IntersectionObserver(
    (entries) => {
      for (const e of entries) {
        const p = byBox.get(e.target);
        if (p.near === e.isIntersecting) continue;
        p.near = e.isIntersecting;
        if (p.near) redraw(p);
        else clear(p);
      }
    },
    { root: scroller, rootMargin: "800px 0px" },
  );
  for (const p of pages) seen.observe(p.box);
  scroller.addEventListener(
    "scroll",
    () => {
      const middle = scroller.getBoundingClientRect().top + scroller.clientHeight / 2;
      const below = pages.findIndex((p) => p.box.getBoundingClientRect().top > middle);
      const now = below < 0 ? pages.length : Math.max(1, below);
      where.textContent = `${now} / ${pages.length}`;
    },
    { passive: true },
  );
  let width = scroller.clientWidth;
  let timer = 0;
  const resized = new ResizeObserver(() => {
    if (scroller.clientWidth === width || !scroller.clientWidth) return;
    width = scroller.clientWidth;
    clearTimeout(timer);
    timer = setTimeout(layout, 120);
  });
  resized.observe(scroller);
  onGone(state, () => {
    clearTimeout(timer);
    seen.disconnect();
    resized.disconnect();
  });
}

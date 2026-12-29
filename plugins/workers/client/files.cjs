// Pages from file:// addresses for a browser on a worker, which has none of this machine's files.
// They come over HTTP from this program instead, on loopback, and only from the page's own project.
"use strict";
const { randomBytes } = require("node:crypto");
const fs = require("node:fs");
const http = require("node:http");
const path = require("node:path");
const { fileURLToPath } = require("node:url");

const TYPES = {
  html: "text/html",
  htm: "text/html",
  js: "text/javascript",
  mjs: "text/javascript",
  css: "text/css",
  json: "application/json",
  svg: "image/svg+xml",
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  avif: "image/avif",
  ico: "image/x-icon",
  wasm: "application/wasm",
  woff: "font/woff",
  woff2: "font/woff2",
  ttf: "font/ttf",
  otf: "font/otf",
  mp3: "audio/mpeg",
  ogg: "audio/ogg",
  wav: "audio/wav",
  mp4: "video/mp4",
  webm: "video/webm",
  txt: "text/plain",
  xml: "text/xml",
  pdf: "application/pdf",
};

/** The nearest folder above that is a project, or the file's own. */
function rootOf(file) {
  const own = path.dirname(file);
  for (let d = own; path.dirname(d) !== d; d = path.dirname(d))
    if ([".git", "package.json"].some((f) => fs.existsSync(path.join(d, f)))) return d;
  return own;
}

/** The file at `rel` in `root`, or null: nothing hidden and nothing outside, also not by a link. */
function find(root, rel) {
  try {
    const parts = decodeURIComponent(rel).split("/");
    if (parts.some((p) => p.startsWith(".") || p.includes("\\"))) return null;
    const file = fs.realpathSync(path.join(root, ...parts));
    const inside = path.relative(fs.realpathSync(root), file);
    if (inside.startsWith("..") || path.isAbsolute(inside)) return null;
    if (inside.split(path.sep).some((p) => p.startsWith("."))) return null;
    return fs.statSync(file).isFile() ? file : null;
  } catch {
    return null;
  }
}

class Files {
  constructor() {
    this.roots = new Map();
    this.server = null;
  }

  /** The address that stands in for a file:// one. */
  async address(url) {
    const at = new URL(url);
    const file = fileURLToPath(new URL(at.pathname, "file://"));
    const root = rootOf(file);
    if (!this.roots.has(root)) this.roots.set(root, randomBytes(16).toString("hex"));
    this.server = this.server || this.listen();
    const port = await this.server;
    const rel = path.relative(root, file).split(path.sep).map(encodeURIComponent).join("/");
    return `http://127.0.0.1:${port}/${this.roots.get(root)}/${rel}${at.search}${at.hash}`;
  }

  listen() {
    const server = http.createServer((q, r) => {
      const [, key, ...rest] = q.url.split(/[?#]/)[0].split("/");
      const root = [...this.roots].find(([, k]) => k === key);
      const file = root && find(root[0], rest.join("/"));
      if (!file || (q.method !== "GET" && q.method !== "HEAD")) return r.writeHead(404).end();
      const type = TYPES[path.extname(file).slice(1).toLowerCase()];
      r.writeHead(200, {
        "content-type": type || "application/octet-stream",
        "content-length": fs.statSync(file).size,
        "cache-control": "no-store",
      });
      if (q.method === "HEAD") return r.end();
      fs.createReadStream(file)
        .on("error", () => r.destroy())
        .pipe(r);
    });
    // The script ends when it is done, whether or not it closed the browser.
    server.unref();
    return new Promise((resolve, reject) => {
      server.on("error", reject);
      server.listen(0, "127.0.0.1", () => resolve(server.address().port));
    });
  }
}

/** Makes `goto` with a file:// address work in this browser's pages. */
function serveFiles(browser) {
  const files = new Files();
  const seen = new WeakSet();
  const page = (p) => {
    if (seen.has(p)) return p;
    seen.add(p);
    const go = p.goto.bind(p);
    p.goto = async (url, options) =>
      go(/^file:/i.test(String(url)) ? await files.address(String(url)) : url, options);
    return p;
  };
  const context = (c) => {
    if (seen.has(c)) return c;
    seen.add(c);
    c.on("page", page);
    const open = c.newPage.bind(c);
    c.newPage = async (...a) => page(await open(...a));
    return c;
  };
  const [newContext, newPage] = [browser.newContext.bind(browser), browser.newPage.bind(browser)];
  browser.newContext = async (...a) => context(await newContext(...a));
  browser.newPage = async (...a) => {
    const p = page(await newPage(...a));
    context(p.context());
    return p;
  };
}

module.exports = { Files, serveFiles };

// Renders site server: static @VFL_ROOT@/site + SSE live updates + POST /api/feedback.
// node server.mjs   (PORT=8794 HOST=0.0.0.0)
import http from "node:http"; import fs from "node:fs"; import path from "node:path";
import crypto from "node:crypto"; import { execFile } from "node:child_process";
const ROOT = process.env.SITE_ROOT || "@VFL_ROOT@/site", PASSF = process.env.VFL_PASS_FILE || "@VFL_ROOT@/feedback-pass", TOOLS = process.env.VFL_TOOLS || "@VFL_ROOT@/tools";
const PORT = +(process.env.PORT || @VFL_PORT@), HOST = process.env.HOST || "0.0.0.0";
const MAX_TEXT = 4000, MAX_BODY = 16 * 1024;
const TYPES = { ".html": "text/html; charset=utf-8", ".json": "application/json; charset=utf-8", ".png": "image/png",
  ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp", ".gif": "image/gif", ".svg": "image/svg+xml",
  ".css": "text/css", ".js": "text/javascript", ".txt": "text/plain; charset=utf-8", ".mp4": "video/mp4", ".webm": "video/webm" };
const log = (...a) => console.log(new Date().toISOString(), ...a);

// rate limits: per client, sliding window
const hits = new Map();
function limited(key, max, ms) { const t = Date.now(), a = (hits.get(key) || []).filter(x => t - x < ms);
  if (a.length >= max) { hits.set(key, a); return true } a.push(t); hits.set(key, a); return false }
setInterval(() => { const t = Date.now(); for (const [k, a] of hits) if (!a.some(x => t - x < 3600e3)) hits.delete(k) }, 600e3).unref();
const markBad = ip => { const a = hits.get("bad:" + ip) || []; a.push(Date.now()); hits.set("bad:" + ip, a) };
const clientIp = req => { const r = req.socket.remoteAddress || ""; const loop = /^(::ffff:)?127\.|^::1$/.test(r);
  return (loop && (req.headers["cf-connecting-ip"] || "")) || r };
const passOk = p => { if (process.env.VFL_FEEDBACK_OPEN === "1") return true; let want; try { want = fs.readFileSync(PASSF, "utf8").trim() } catch { return false }
  const a = crypto.createHash("sha256").update(String(p || "").trim()).digest(), b = crypto.createHash("sha256").update(want).digest();
  return want.length > 0 && crypto.timingSafeEqual(a, b) };
const send = (res, code, obj, hdr = {}) => { res.writeHead(code, { "content-type": "application/json", "cache-control": "no-store", ...hdr }); res.end(JSON.stringify(obj)) };

// SSE
const clients = new Set();
const readJ = f => { try { return fs.readFileSync(path.join(ROOT, f), "utf8") } catch { return null } };
const last = { "items.json": null, "feedback.json": null };
function push(file, to = clients) { const t = readJ(file); if (t == null) return; try { JSON.parse(t) } catch { return }
  if (to === clients) { if (t === last[file]) return; last[file] = t }
  const ev = file === "items.json" ? "items" : "feedback", data = `event: ${ev}\ndata: ${JSON.stringify(JSON.parse(t))}\n\n`;
  for (const c of to) c.write(data) }
const timers = {};
fs.watch(ROOT, (_e, f) => { if (f in last) { clearTimeout(timers[f]); timers[f] = setTimeout(() => push(f), 150) } });
setInterval(() => { push("items.json"); push("feedback.json") }, 3000).unref(); // safety net if watch misses
setInterval(() => { for (const c of clients) c.write("event: ping\ndata: 1\n\n") }, 8000).unref();

function serveStatic(req, res) {
  let p; try { p = decodeURIComponent(new URL(req.url, "http://x").pathname) } catch { res.writeHead(400); return res.end() }
  if (p.endsWith("/")) p += "index.html";
  const f = path.normalize(path.join(ROOT, p));
  if (!f.startsWith(ROOT + "/") || p.split("/").some(s => s.startsWith("."))) { res.writeHead(404); return res.end("not found") }
  fs.stat(f, (err, st) => {
    if (err || !st.isFile()) { res.writeHead(404); return res.end("not found") }
    const ext = path.extname(f).toLowerCase(), hdr = { "content-type": TYPES[ext] || "application/octet-stream", "content-length": st.size,
      "cache-control": ext === ".png" || ext === ".jpg" ? "public, max-age=60" : "no-store", "x-content-type-options": "nosniff" };
    res.writeHead(200, hdr); if (req.method === "HEAD") return res.end(); fs.createReadStream(f).pipe(res);
  });
}

function postFeedback(req, res) {
  const ip = clientIp(req);
  if (limited("post:" + ip, 6, 60e3) || limited("post-h:" + ip, 40, 3600e3) || limited("post-all", 120, 3600e3))
    return send(res, 429, { error: "Too many requests, try again in a minute." });
  let body = "", size = 0, dead = false;
  req.on("data", c => { size += c.length; if (size > MAX_BODY && !dead) { dead = true; send(res, 413, { error: "Too large." }); req.destroy() } else body += c });
  req.on("end", () => {
    if (dead) return;
    if (!passOk(req.headers["x-feedback-pass"] || new URL(req.url, "http://x").searchParams.get("k"))) { markBad(ip); log("bad pass", ip); return send(res, 401, { error: "Wrong passphrase." }) }
    let j; try { j = JSON.parse(body) } catch { return send(res, 400, { error: "Bad JSON." }) }
    const itemId = String(j.itemId || "").slice(0, 20), text = String(j.text || "").replace(/\r\n/g, "\n").trim(), author = String(j.author || "").trim().slice(0, 60);
    if (!text) return send(res, 400, { error: "Empty feedback." });
    if (text.length > MAX_TEXT) return send(res, 400, { error: `Keep it under ${MAX_TEXT} characters.` });
    let items; try { const d = JSON.parse(readJ("items.json")); items = Array.isArray(d) ? d : d.items } catch { items = [] }
    if (!items.some(x => String(x.id) === itemId)) return send(res, 400, { error: "Unknown item." });
    const p = execFile("python3", [path.join(TOOLS, "feedback.py"), "add"], { timeout: 10000, env: { ...process.env, FEEDBACK_JSON: path.join(ROOT, "feedback.json") } }, (err, out) => {
      if (err) { log("add failed", err.message); return send(res, 500, { error: "Could not save." }) }
      log("feedback", itemId, ip); send(res, 200, { ok: true, entry: JSON.parse(out) }); push("feedback.json");
    });
    p.stdin.end(JSON.stringify({ itemId, text, author }));
  });
}

// failed-pass lockout check (10 bad attempts / hour / client)
const lockedOut = ip => (hits.get("bad:" + ip) || []).filter(x => Date.now() - x < 3600e3).length >= 10;

http.createServer((req, res) => {
  const u = req.url.split("?")[0];
  if (u === "/api/events" && req.method === "GET") {
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache, no-transform", "x-accel-buffering": "no", connection: "keep-alive" });
    res.write(":" + " ".repeat(4096) + "\nretry: 3000\n\n"); res.flushHeaders?.(); clients.add(res); push("items.json", [res]); push("feedback.json", [res]);
    req.on("close", () => clients.delete(res)); return;
  }
  if (u === "/api/config" && req.method === "GET") {
    let serverId = ""; try { serverId = fs.readFileSync(path.join(process.env.HOME || "@HOME@", ".frogg/server-id"), "utf8").trim() } catch {}
    let cfg = {}; try { cfg = JSON.parse(fs.readFileSync(path.join(ROOT, "items.json"), "utf8")) } catch {}
    const appName = process.env.APP_NAME || cfg.appName || "@VFL_APP_NAME@", subtitle = process.env.APP_SUBTITLE || cfg.subtitle || "";
    return send(res, 200, { appName, subtitle, serverId, agentLinkBase: serverId ? `https://frogg.app/open/h/${serverId}/agent/` : "" });
  }
  const rm = u.match(/^\/api\/feedback\/([a-z0-9]{4,20})\/reply$/);
  if (rm && req.method === "POST") {
    const ip = clientIp(req);
    if (limited("post:" + ip, 10, 60e3) || limited("post-all", 300, 3600e3)) return send(res, 429, { error: "Too many requests, try again in a minute." });
    let body = "", size = 0, dead = false;
    req.on("data", c => { size += c.length; if (size > MAX_BODY && !dead) { dead = true; send(res, 413, { error: "Too large." }); req.destroy() } else body += c });
    req.on("end", () => {
      if (dead) return;
      let j; try { j = JSON.parse(body) } catch { return send(res, 400, { error: "Bad JSON." }) }
      const role = j.role === "agent" ? "agent" : "reviewer", text = String(j.text || "").trim(), author = String(j.author || role).slice(0, 60);
      if (!text) return send(res, 400, { error: "Empty reply." });
      if (text.length > MAX_TEXT) return send(res, 400, { error: `Keep it under ${MAX_TEXT} characters.` });
      execFile("python3", [path.join(TOOLS, "feedback.py"), "msg", rm[1], role, author, text], { timeout: 10000, env: { ...process.env, FEEDBACK_JSON: path.join(ROOT, "feedback.json") } }, (err, out, eo) => {
        if (err) return send(res, /no feedback/.test(eo) ? 404 : 500, { error: /no feedback/.test(eo) ? "Unknown feedback." : "Could not save." });
        log("reply", rm[1], role, ip); send(res, 200, { ok: true, ...JSON.parse(out) }); push("feedback.json");
      });
    });
    return;
  }
  if (u === "/api/feedback") {
    if (req.method !== "POST") return send(res, 405, { error: "POST only" });
    if (lockedOut(clientIp(req))) return send(res, 429, { error: "Too many wrong passphrases; try later." });
    return postFeedback(req, res);
  }
  if (u === "/api/check-pass" && req.method === "POST") {
    const ip = clientIp(req);
    if (lockedOut(ip) || limited("chk:" + ip, 10, 60e3)) return send(res, 429, { error: "Too many attempts." });
    const ok = passOk(req.headers["x-feedback-pass"]); if (!ok) markBad(ip);
    return send(res, ok ? 200 : 401, { ok });
  }
  if (req.method !== "GET" && req.method !== "HEAD") { res.writeHead(405); return res.end() }
  serveStatic(req, res);
}).listen(PORT, HOST, () => log(`renders server on ${HOST}:${PORT}`));

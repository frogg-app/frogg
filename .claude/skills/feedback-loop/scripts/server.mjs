// Renders site server: static @VFL_ROOT@/site + SSE live updates + POST /api/feedback.
// node server.mjs   (PORT=8794 HOST=0.0.0.0)
import http from "node:http"; import fs from "node:fs"; import path from "node:path";
import crypto from "node:crypto"; import { execFile } from "node:child_process";
import { startActivity } from "./activity.mjs";
import { createAuth } from "./auth.mjs";
const ROOT = process.env.SITE_ROOT || "@VFL_ROOT@/site", PASSF = process.env.VFL_PASS_FILE || "@VFL_ROOT@/feedback-pass", TOOLS = process.env.VFL_TOOLS || "@VFL_ROOT@/tools";
const PORT = +(process.env.PORT || @VFL_PORT@), HOST = process.env.HOST || "0.0.0.0";
const MAX_TEXT = 4000, MAX_BODY = 16 * 1024;
const TYPES = { ".html": "text/html; charset=utf-8", ".json": "application/json; charset=utf-8", ".png": "image/png",
  ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".webp": "image/webp", ".gif": "image/gif", ".svg": "image/svg+xml",
  ".css": "text/css", ".js": "text/javascript", ".txt": "text/plain; charset=utf-8", ".mp4": "video/mp4", ".webm": "video/webm" };
const log = (...a) => console.log(new Date().toISOString(), ...a);
const auth = createAuth({ root: ROOT, port: PORT, log, appName: () => { try { return process.env.APP_NAME || JSON.parse(fs.readFileSync(path.join(ROOT, "items.json"), "utf8")).appName || "@VFL_APP_NAME@" } catch { return process.env.APP_NAME || "@VFL_APP_NAME@" } } });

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
const last = { "items.json": null, "feedback.json": null, "activity.json": null };
function push(file, to = clients) { const t = readJ(file); if (t == null) return; try { JSON.parse(t) } catch { return }
  if (to === clients) { if (t === last[file]) return; last[file] = t }
  const ev = file.replace(/\.json$/, "").replace("items", "items"), data = `event: ${ev}\ndata: ${JSON.stringify(JSON.parse(t))}\n\n`;
  for (const c of to) c.write(data) }
const timers = {};
fs.watch(ROOT, (_e, f) => { if (f in last) { clearTimeout(timers[f]); timers[f] = setTimeout(() => push(f), 150) } });
setInterval(() => { push("items.json"); push("feedback.json"); push("activity.json") }, 3000).unref(); // safety net if watch misses
setInterval(() => { for (const c of clients) c.write("event: ping\ndata: 1\n\n") }, 8000).unref();

const UPLOADS = path.join(ROOT, "uploads"), MAX_FILE = 25 * 1024 * 1024, MAX_FILES = 10;
const SAFE_IMG = { ".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".gif": "image/gif", ".webp": "image/webp", ".avif": "image/avif" };
const saneName = n => { let b = path.basename(String(n || "file")).normalize("NFKC").replace(/[^\w.\- ]+/g, "_").replace(/\s+/g, "_").replace(/^\.+/, "").slice(-120); return b || "file" };
const saneScope = s => String(s || "misc").replace(/[^a-z0-9_-]/gi, "").slice(0, 24) || "misc";
// Validate client-supplied attachment refs: must point at an existing file under uploads/. Rebuilt server-side.
function checkAtts(list) {
  if (!Array.isArray(list)) return [];
  const out = [];
  for (const a of list.slice(0, MAX_FILES)) {
    const url = String(a && a.url || ""); if (!/^uploads\/[A-Za-z0-9_-]+\/[A-Za-z0-9_.\- ]+$/.test(url)) continue;
    const abs = path.normalize(path.join(ROOT, url)); if (!abs.startsWith(UPLOADS + "/")) continue;
    let st; try { st = fs.statSync(abs) } catch { continue } if (!st.isFile()) continue;
    const ext = path.extname(abs).toLowerCase();
    out.push({ name: String(a.name || path.basename(abs)).slice(0, 160), url, path: abs, type: SAFE_IMG[ext] || "application/octet-stream", size: st.size });
  }
  return out;
}
function upload(req, res) {
  const ip = clientIp(req);
  if (limited("up:" + ip, 40, 60e3) || limited("up-h:" + ip, 300, 3600e3) || limited("up-all", 1500, 3600e3)) return send(res, 429, { error: "Too many uploads, try again in a minute." });
  const q = new URL(req.url, "http://x").searchParams;
  const len = +(req.headers["content-length"] || 0); if (len > MAX_FILE) { req.resume(); return send(res, 413, { error: "Files are capped at 25 MB." }) }
  const name = saneName(q.get("name")), dir = path.join(UPLOADS, saneScope(q.get("scope")));
  fs.mkdirSync(dir, { recursive: true });
  const rel = crypto.randomBytes(6).toString("hex") + "-" + name, abs = path.join(dir, rel), tmp = abs + ".part";
  const ws = fs.createWriteStream(tmp, { mode: 0o644 }); let size = 0, dead = false;
  const fail = (code, msg) => { if (dead) return; dead = true; ws.destroy(); fs.rm(tmp, { force: true }, () => {}); send(res, code, { error: msg }); req.destroy() };
  req.on("data", c => { size += c.length; if (size > MAX_FILE) return fail(413, "Files are capped at 25 MB."); ws.write(c) });
  req.on("end", () => { if (dead) return; ws.end(() => {
    if (!size) { fs.rm(tmp, { force: true }, () => {}); return send(res, 400, { error: "Empty file." }) }
    fs.renameSync(tmp, abs); const ext = path.extname(abs).toLowerCase(), url = path.relative(ROOT, abs).split(path.sep).join("/");
    log("upload", url, size, ip); send(res, 200, { name: String(q.get("name") || name).slice(0, 160), url, path: abs, type: SAFE_IMG[ext] || "application/octet-stream", size });
  }) });
  req.on("error", () => fail(400, "Upload failed."));
}

function serveStatic(req, res) {
  let p; try { p = decodeURIComponent(new URL(req.url, "http://x").pathname) } catch { res.writeHead(400); return res.end() }
  if (p.endsWith("/")) p += "index.html";
  const f = path.normalize(path.join(ROOT, p));
  if (!f.startsWith(ROOT + "/") || p.split("/").some(s => s.startsWith(".")) || f.endsWith(".part")) { res.writeHead(404); return res.end("not found") }
  fs.stat(f, (err, st) => {
    if (err || !st.isFile()) { res.writeHead(404); return res.end("not found") }
    const ext = path.extname(f).toLowerCase(), hdr = { "content-type": TYPES[ext] || "application/octet-stream", "content-length": st.size,
      "cache-control": ext === ".png" || ext === ".jpg" ? "public, max-age=60" : "no-store", "x-content-type-options": "nosniff" };
    if (f.startsWith(UPLOADS + "/")) { // user uploads: only raster images inline; everything else is a download
      const img = SAFE_IMG[ext];
      hdr["content-type"] = img || "application/octet-stream"; hdr["cache-control"] = "public, max-age=3600";
      hdr["content-security-policy"] = "default-src 'none'; sandbox"; 
      hdr["content-disposition"] = (img ? "inline" : "attachment") + "; filename=\"" + path.basename(f).replace(/[^\w.\-]/g, "_") + "\"";
    }
    res.writeHead(200, hdr); if (req.method === "HEAD") return res.end(); fs.createReadStream(f).pipe(res);
  });
}

function postFeedback(req, res, who) {
  const ip = clientIp(req);
  if (limited("post:" + ip, 6, 60e3) || limited("post-h:" + ip, 40, 3600e3) || limited("post-all", 120, 3600e3))
    return send(res, 429, { error: "Too many requests, try again in a minute." });
  let body = "", size = 0, dead = false;
  req.on("data", c => { size += c.length; if (size > MAX_BODY && !dead) { dead = true; send(res, 413, { error: "Too large." }); req.destroy() } else body += c });
  req.on("end", () => {
    if (dead) return;
    if (!who && !passOk(req.headers["x-feedback-pass"] || new URL(req.url, "http://x").searchParams.get("k"))) { markBad(ip); log("bad pass", ip); return send(res, 401, { error: "Wrong passphrase." }) }
    let j; try { j = JSON.parse(body) } catch { return send(res, 400, { error: "Bad JSON." }) }
    const itemId = String(j.itemId || "").slice(0, 20), text = String(j.text || "").replace(/\r\n/g, "\n").trim(), author = who || String(j.author || "").trim().slice(0, 60);
    const atts = checkAtts(j.attachments);
    if (!text && !atts.length) return send(res, 400, { error: "Empty feedback." });
    if (text.length > MAX_TEXT) return send(res, 400, { error: `Keep it under ${MAX_TEXT} characters.` });
    let items; try { const d = JSON.parse(readJ("items.json")); items = Array.isArray(d) ? d : d.items } catch { items = [] }
    if (itemId !== "lead" && !items.some(x => String(x.id) === itemId)) return send(res, 400, { error: "Unknown item." });
    const p = execFile("python3", [path.join(TOOLS, "feedback.py"), "add"], { timeout: 10000, env: { ...process.env, FB_ATTACHMENTS: JSON.stringify(atts), FEEDBACK_JSON: path.join(ROOT, "feedback.json") } }, (err, out) => {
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
  if (auth.handle(req, res, u)) return;
  const g = auth.gate(req, res, u); if (!g) return;
  const who = g.email, remote = auth.enabled && !auth.isLocal(req);
  if (u === "/api/events" && req.method === "GET") {
    res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache, no-transform", "x-accel-buffering": "no", connection: "keep-alive" });
    res.write(":" + " ".repeat(4096) + "\nretry: 3000\n\n"); res.flushHeaders?.(); clients.add(res); push("items.json", [res]); push("feedback.json", [res]); push("activity.json", [res]);
    req.on("close", () => clients.delete(res)); return;
  }
  if (u === "/api/upload") { if (req.method !== "POST") return send(res, 405, { error: "POST only" }); return upload(req, res) }
  if (u === "/api/config" && req.method === "GET") {
    let serverId = ""; try { serverId = fs.readFileSync(path.join(process.env.HOME || "@HOME@", ".frogg/server-id"), "utf8").trim() } catch {}
    let cfg = {}; try { cfg = JSON.parse(fs.readFileSync(path.join(ROOT, "items.json"), "utf8")) } catch {}
    const appName = process.env.APP_NAME || cfg.appName || "@VFL_APP_NAME@", subtitle = process.env.APP_SUBTITLE || cfg.subtitle || "";
    return send(res, 200, { appName, subtitle, ghRepo: process.env.VFL_GH_REPO || cfg.ghRepo || "@VFL_GH_REPO@", serverId, agentLinkBase: serverId ? `https://frogg.app/open/h/${serverId}/agent/` : "" });
  }
  const dn = u.match(/^\/api\/items\/([A-Za-z0-9_-]{1,20})\/done$/);
  if (dn && req.method === "POST") {
    const ip = clientIp(req);
    if (limited("post:" + ip, 20, 60e3)) return send(res, 429, { error: "Too many requests." });
    let items = []; try { const d = JSON.parse(fs.readFileSync(path.join(ROOT, "items.json"), "utf8")); items = Array.isArray(d) ? d : d.items } catch {}
    if (!items.some(x => String(x.id) === dn[1])) return send(res, 404, { error: "Unknown item." });
    execFile("python3", [path.join(TOOLS, "items.py"), "status", dn[1], "done", `marked done by ${who || "reviewer"}`], { timeout: 10000, env: { ...process.env, FB_ACTOR: "reviewer", FB_ACTOR_EMAIL: who || "", ITEMS_JSON: path.join(ROOT, "items.json") } }, err => {
      if (err) return send(res, 500, { error: "Could not save." });
      log("done", dn[1], ip); send(res, 200, { ok: true }); push("items.json");
    });
    return;
  }
  const la = u.match(/^\/api\/lead\/action\/(a[0-9a-f]{8})\/(confirm|cancel)$/);
  if (la && req.method === "POST") {
    const ip = clientIp(req);
    if (limited("post:" + ip, 10, 60e3)) return send(res, 429, { error: "Too many requests." });
    const env = { ...process.env, FB_ACTOR: "reviewer", FB_ACTOR_EMAIL: who || "", FEEDBACK_JSON: path.join(ROOT, "feedback.json") };
    execFile("python3", [path.join(TOOLS, "feedback.py"), "decide", la[1], la[2] === "confirm" ? "confirmed" : "cancelled"], { timeout: 10000, env }, (err, out, eo) => {
      if (err) return send(res, /no action/.test(eo) ? 404 : 409, { error: String(eo || "").trim().slice(0, 120) || "Could not save." });
      log("lead action", la[1], la[2], ip); send(res, 200, { ok: true }); push("feedback.json");
    });
    return;
  }
  const ap = u.match(/^\/api\/feedback\/([a-z0-9]{4,20})\/approve$/);
  if (ap && req.method === "POST") {
    const ip = clientIp(req);
    if (limited("post:" + ip, 10, 60e3)) return send(res, 429, { error: "Too many requests, try again in a minute." });
    const env = { ...process.env, FB_ACTOR: "reviewer", FB_ACTOR_EMAIL: who || "", FEEDBACK_JSON: path.join(ROOT, "feedback.json"), ITEMS_JSON: path.join(ROOT, "items.json") };
    execFile("python3", [path.join(TOOLS, "feedback.py"), "approve", ap[1]], { timeout: 10000, env }, (err, out, eo) => {
      if (err) return send(res, /no feedback/.test(eo) ? 404 : 500, { error: /no feedback/.test(eo) ? "Unknown feedback." : "Could not save." });
      let e = {}; try { e = JSON.parse(out) } catch {}
      if (e.itemId) execFile("python3", [path.join(TOOLS, "items.py"), "status", String(e.itemId), "done", `approved by ${who || "reviewer"}`], { timeout: 10000, env }, () => push("items.json"));
      log("approve", ap[1], ip); send(res, 200, { ok: true }); push("feedback.json");
    });
    return;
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
      const role = j.role === "agent" && !remote ? "agent" : "reviewer", text = String(j.text || "").trim(), author = (role === "reviewer" && who) || String(j.author || role).slice(0, 60);
      const atts = checkAtts(j.attachments);
      if (!text && !atts.length) return send(res, 400, { error: "Empty reply." });
      if (text.length > MAX_TEXT) return send(res, 400, { error: `Keep it under ${MAX_TEXT} characters.` });
      execFile("python3", [path.join(TOOLS, "feedback.py"), "msg", rm[1], role, author, text], { timeout: 10000, env: { ...process.env, FB_ATTACHMENTS: JSON.stringify(atts), FEEDBACK_JSON: path.join(ROOT, "feedback.json") } }, (err, out, eo) => {
        if (err) return send(res, /no feedback/.test(eo) ? 404 : 500, { error: /no feedback/.test(eo) ? "Unknown feedback." : "Could not save." });
        log("reply", rm[1], role, ip); send(res, 200, { ok: true, ...JSON.parse(out) }); push("feedback.json");
      });
    });
    return;
  }
  if (u === "/api/feedback") {
    if (req.method !== "POST") return send(res, 405, { error: "POST only" });
    if (lockedOut(clientIp(req))) return send(res, 429, { error: "Too many wrong passphrases; try later." });
    return postFeedback(req, res, who);
  }
  if (u === "/api/check-pass" && req.method === "POST") {
    const ip = clientIp(req);
    if (lockedOut(ip) || limited("chk:" + ip, 10, 60e3)) return send(res, 429, { error: "Too many attempts." });
    const ok = !!who || passOk(req.headers["x-feedback-pass"]); if (!ok) markBad(ip);
    return send(res, ok ? 200 : 401, { ok });
  }
  if (req.method !== "GET" && req.method !== "HEAD") { res.writeHead(405); return res.end() }
  serveStatic(req, res);
}).listen(PORT, HOST, () => log(`renders server on ${HOST}:${PORT}`));
if (process.env.VFL_ACTIVITY !== "0") startActivity({ root: ROOT, onChange: () => push("activity.json"), log });
// GitHub issue sync (gh CLI, no agent tokens): new open issues become items, existing ones get title/state.
const GH_EVERY = +(process.env.VFL_GH_EVERY_MS || 300e3);
function ghSync() {
  execFile("python3", [path.join(TOOLS, "gh_sync.py")], { timeout: 120e3, env: { ...process.env, ITEMS_JSON: path.join(ROOT, "items.json") } }, (err, out, eo) => {
    if (err) return log("gh sync failed", String(eo || err.message).slice(0, 200));
    try { const r = JSON.parse(out); if (r.added.length || r.updated.length) { log("gh sync", out.trim()); push("items.json") } } catch {}
  });
}
if (process.env.VFL_GH_SYNC !== "0") { setTimeout(ghSync, 5000).unref(); setInterval(ghSync, GH_EVERY).unref() }

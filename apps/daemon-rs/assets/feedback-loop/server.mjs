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

// Origin metadata (#176), decided here from the session, never from the request body. A signed-in user is
// origin 'user'. A call with no session on a gated page (a local agent or script) is a relay: origin 'agent',
// with the caller's name and onBehalfOf. A page without sign-in has no identities, so its posts count as the reviewer.
const clip = (v, n = 60) => String(v || "").trim().slice(0, n);
function metaFor(who, j, role) {
  if (who) return { origin: "user", author: who, authorId: who, via: "page" };
  const name = clip(j.author) || (role === "agent" ? "agent" : "");
  if (role === "agent") return { origin: "agent", author: name, authorId: clip(j.agentId, 80) || name, via: "api" };
  if (!auth.enabled) return { origin: "user", author: name || "reviewer", authorId: name || "reviewer", via: "page" };
  return { origin: "agent", author: name || "agent", authorId: clip(j.agentId, 80) || name || "agent", via: "api", onBehalfOf: clip(j.onBehalfOf) || "reviewer" };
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
    const p = execFile("python3", [path.join(TOOLS, "feedback.py"), "add"], { timeout: 10000, env: { ...process.env, FB_ATTACHMENTS: JSON.stringify(atts), FB_META: JSON.stringify(metaFor(who, j, "reviewer")), FEEDBACK_JSON: path.join(ROOT, "feedback.json") } }, (err, out) => {
      if (err) { log("add failed", err.message); return send(res, 500, { error: "Could not save." }) }
      log("feedback", itemId, ip); send(res, 200, { ok: true, entry: JSON.parse(out) }); push("feedback.json");
    });
    p.stdin.end(JSON.stringify({ itemId, text, author }));
  });
}

// Cancel an agent's running task through the Frogg daemon (Board: drag out of In progress). VFL_CANCEL_MOCK=1 skips the daemon (scratch tests).
async function cancelAgent(agentId) {
  if (process.env.VFL_CANCEL_MOCK === "1") { log("cancel (mock)", agentId); return }
  const { connectToDaemon } = await import(path.join(process.env.FROGG_CLI_DIST || path.join(process.env.HOME || "@HOME@", ".local/share/frogg/current/daemon/apps/cli/dist"), "utils/client.js"));
  const c = await connectToDaemon({ host: process.env.VFL_HOST || "@VFL_HOST@", timeout: 20000 });
  try { await c.cancelAgent(agentId) } catch (e) { throw new Error("cancel failed: " + e.message) } finally { try { await c.close?.() } catch {} }
}
// GET /api/health: unauthenticated liveness for fl-deploy and monitors. No secrets: build id, uptime, data and worker freshness.
const STARTED = Date.now(), STATE_DIR = process.env.VFL_STATE_DIR || path.join(path.dirname(ROOT), "state");
let BUILD = {}; try { BUILD = JSON.parse(fs.readFileSync(path.join(TOOLS, "BUILD.json"), "utf8")) } catch {}
function health() {
  const data = {}; for (const f of ["items.json", "feedback.json"]) { try { JSON.parse(fs.readFileSync(path.join(ROOT, f), "utf8")); data[f] = true } catch { data[f] = false } }
  let hb = null; try { hb = Math.round((Date.now() - fs.statSync(path.join(STATE_DIR, "worker-heartbeat")).mtimeMs) / 1000) } catch {}
  const ok = Object.values(data).every(Boolean);
  return { ok, commit: BUILD.commit || "dev", item: BUILD.item || null, deployedAt: BUILD.deployedAt || null, startedAt: new Date(STARTED).toISOString(),
    uptimeS: Math.round((Date.now() - STARTED) / 1000), data, worker: { heartbeatAgeS: hb, fresh: hb !== null && hb < 90 } };
}
// failed-pass lockout check (10 bad attempts / hour / client)
let ghPeople = { at: 0, list: [] };
async function people() {
  const out = new Map(), addP = (name, github) => { name = String(name || "").trim().slice(0, 64); if (!name) return; const o = out.get(name) || { name, github: "" }; if (github && !o.github) o.github = String(github); out.set(name, o) };
  try { for (const p of JSON.parse(fs.readFileSync(path.join(ROOT, "people.json"), "utf8")).people || []) addP(p.name, p.github) } catch {}
  try { for (const n of Object.keys(JSON.parse(fs.readFileSync(path.join(ROOT, "users.json"), "utf8")).users || {})) addP(n) } catch {}
  if (process.env.VFL_GH_SYNC !== "0" && Date.now() - ghPeople.at > 1800e3) {
    ghPeople.at = Date.now();
    ghPeople.list = await new Promise(ok => execFile("gh", ["api", `repos/${process.env.VFL_GH_REPO || "@VFL_GH_REPO@"}/assignees`, "--paginate", "--jq", ".[].login"], { timeout: 30000 }, (e, o) => ok(e ? ghPeople.list : o.split(/\s+/).filter(Boolean))));
  }
  const linked = new Set([...out.values()].map(p => p.github.toLowerCase()).filter(Boolean));
  for (const l of ghPeople.list) if (!linked.has(l.toLowerCase())) addP(l, l);
  return [...out.values()].sort((a, b) => a.name.localeCompare(b.name));
}
const lockedOut = ip => (hits.get("bad:" + ip) || []).filter(x => Date.now() - x < 3600e3).length >= 10;

http.createServer((req, res) => {
  const u = req.url.split("?")[0];
  if (u === "/api/health" && (req.method === "GET" || req.method === "HEAD")) { const h = health(); return send(res, h.ok ? 200 : 503, h) }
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
  // Archive (#169): done tickets move to archive.json; restore moves them back
  const ar = u.match(/^\/api\/items\/([A-Za-z0-9_-]{1,20})\/(archive|restore)$/) || (u === "/api/archive-done" ? [u, "all", "archive-done"] : null);
  if (ar && req.method === "POST") {
    const ip = clientIp(req);
    if (limited("post:" + ip, 20, 60e3)) return send(res, 429, { error: "Too many requests." });
    execFile("python3", [path.join(TOOLS, "items.py"), ar[2], ar[1]], { timeout: 10000, env: { ...process.env, FB_ACTOR: "reviewer", FB_ACTOR_EMAIL: who || "", ITEMS_JSON: path.join(ROOT, "items.json") } }, (err, out, eo) => {
      if (err) return send(res, err.code === 2 ? 404 : 500, { error: String(eo || "Could not save.").trim().slice(0, 200) });
      log(ar[2], ar[1], ip); send(res, 200, { ok: true, ...(() => { try { return JSON.parse(out) } catch { return {} } })() }); push("items.json");
    });
    return;
  }
  // Assignees (#167): people = people.json ∪ page users ∪ GitHub assignable logins; GitHub-linked people sync to the issue
  if (u === "/api/people" && req.method === "GET") return people().then(p => send(res, 200, { people: p }));
  const as = u.match(/^\/api\/items\/([A-Za-z0-9_-]{1,20})\/assignees$/);
  if (as && req.method === "POST") {
    const ip = clientIp(req);
    if (limited("post:" + ip, 30, 60e3)) return send(res, 429, { error: "Too many requests." });
    let body = ""; req.on("data", c => { if (body.length < 2048) body += c });
    req.on("end", async () => {
      let j; try { j = JSON.parse(body || "{}") } catch { return send(res, 400, { error: "Bad JSON." }) }
      if (!Array.isArray(j.assignees) || j.assignees.length > 10) return send(res, 400, { error: "Bad assignees." });
      const ppl = await people(), byName = new Map(ppl.map(p => [p.name, p])), want = [...new Set(j.assignees.map(String))];
      let items = []; try { const d = JSON.parse(fs.readFileSync(path.join(ROOT, "items.json"), "utf8")); items = Array.isArray(d) ? d : d.items } catch {}
      const it = items.find(x => String(x.id) === as[1]); if (!it) return send(res, 404, { error: "Unknown item." });
      const cur = it.assignees || [], unknown = want.filter(n => !byName.has(n) && !cur.includes(n));
      if (unknown.length) return send(res, 400, { error: "Unknown person: " + unknown[0] });
      const login = n => (byName.get(n) || {}).github || "", add = want.filter(n => !cur.includes(n)).map(login).filter(Boolean), rem = cur.filter(n => !want.includes(n)).map(n => login(n) || (/^[A-Za-z0-9-]{1,39}$/.test(n) ? n : "")).filter(Boolean);
      const repo = process.env.VFL_GH_REPO || "@VFL_GH_REPO@", num = it.github && it.github.number;
      if (num && (add.length || rem.length) && process.env.VFL_GH_SYNC !== "0") {
        const args = ["issue", "edit", String(num), "--repo", repo]; if (add.length) args.push("--add-assignee", add.join(",")); if (rem.length) args.push("--remove-assignee", rem.join(","));
        const err = await new Promise(ok => execFile("gh", args, { timeout: 30000 }, (e, _o, eo) => ok(e ? String(eo || e.message).trim() : "")));
        if (err) { log("assign gh failed", as[1], err.slice(0, 160)); return send(res, 502, { error: "GitHub refused the assignee change." }) }
      }
      execFile("python3", [path.join(TOOLS, "items.py"), "assign", as[1], JSON.stringify(want)], { timeout: 10000, env: { ...process.env, ITEMS_JSON: path.join(ROOT, "items.json") } }, err => {
        if (err) return send(res, 500, { error: "Could not save." });
        log("assign", as[1], want.join(",") || "-", who || "", ip); send(res, 200, { ok: true }); push("items.json");
      });
    });
    return;
  }
  const mv = u.match(/^\/api\/items\/([A-Za-z0-9_-]{1,20})\/move$/);
  if (mv && req.method === "POST") { // Board drag/drop, the modal status menu and header Approve. Into In progress starts a per-item agent (lead.py start, #172).
    const ip = clientIp(req);
    if (limited("post:" + ip, 30, 60e3)) return send(res, 429, { error: "Too many requests." });
    let body = ""; req.on("data", c => { if (body.length < 512) body += c });
    req.on("end", async () => {
      const LBL = { open: "Backlog", todo: "To do", iterating: "In progress", "in-review": "Review", done: "Done" };
      let j; try { j = JSON.parse(body || "{}") } catch { return send(res, 400, { error: "Bad JSON." }) }
      const to = j.to == null ? null : String(j.to), order = j.order == null ? null : Number(j.order);
      if (to !== null && !LBL[to]) return send(res, 400, { error: "Bad status." });
      if (order !== null && !Number.isFinite(order)) return send(res, 400, { error: "Bad order." });
      if (to === null && order === null) return send(res, 400, { error: "Nothing to do." });
      let items = []; try { const d = JSON.parse(fs.readFileSync(path.join(ROOT, "items.json"), "utf8")); items = Array.isArray(d) ? d : d.items } catch {}
      if (!items.some(x => String(x.id) === mv[1])) return send(res, 404, { error: "Unknown item." });
      const by = who || "reviewer", env = { ...process.env, FB_ACTOR: "reviewer", FB_ACTOR_EMAIL: who || "", FEEDBACK_JSON: path.join(ROOT, "feedback.json"), ITEMS_JSON: path.join(ROOT, "items.json") };
      const run = (script, args) => new Promise((ok, no) => execFile("python3", [path.join(TOOLS, script), ...args], { timeout: 10000, env }, (err, out, eo) => err ? no(Object.assign(new Error(String(eo || err.message)), { code: err.code })) : ok(out)));
      try {
        if (to !== null) {
          let fl = []; try { fl = JSON.parse(fs.readFileSync(path.join(ROOT, "feedback.json"), "utf8")).feedback.filter(f => String(f.itemId) === mv[1]) } catch {}
          const last = fl[fl.length - 1], busy = [...fl].reverse().find(f => f.state === "in-progress" && f.agentId);
          if (to === "iterating") {
            if (!busy) try { await run("lead.py", ["start", mv[1], by]) } catch (e) { if (e.code === 3) return send(res, 409, { error: e.message.trim().slice(0, 200) }); throw e }
          } else {
          if (busy && !j.cancel) return send(res, 409, { error: "An agent is still working on this item.", agentId: busy.agentId });
          if (busy) { await cancelAgent(busy.agentId); await run("feedback.py", ["cancelled", busy.id, by]); log("cancel agent", busy.agentId, mv[1], ip) }
          if (to === "done" && last && last.state === "in-review") { await run("feedback.py", ["approve", last.id]); await run("items.py", ["status", mv[1], "done", `approved by ${by}`]) }
          else await run("items.py", ["status", mv[1], to, `${to === "done" ? "marked done" : "moved to " + LBL[to]} by ${by}`]);
          await run("feedback.py", ["moved", mv[1], to === "done" && last && last.state === "in-review" ? `Approved by ${by}` : `Moved to ${LBL[to]} by ${by}`]);
          }
        }
        if (order !== null) await run("items.py", ["order", mv[1], String(order)]);
      } catch (e) { log("move failed", mv[1], e.message.slice(0, 160)); return send(res, 500, { error: /cancel/i.test(e.message) ? "Could not cancel the agent." : "Could not save." }) }
      log("move", mv[1], to, order, ip); send(res, 200, { ok: true }); push("items.json"); push("feedback.json");
    });
    return;
  }
  const la = u.match(/^\/api\/lead\/action\/(a[0-9a-f]{8})\/(confirm|cancel)$/);
  if (la && req.method === "POST") {
    const ip = clientIp(req);
    if (limited("post:" + ip, 10, 60e3)) return send(res, 429, { error: "Too many requests." });
    const env = { ...process.env, FB_ACTOR: "reviewer", FB_ACTOR_EMAIL: who || "", FB_META: JSON.stringify(metaFor(who, {}, "reviewer")), FEEDBACK_JSON: path.join(ROOT, "feedback.json") };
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
      execFile("python3", [path.join(TOOLS, "feedback.py"), "msg", rm[1], role, author, text], { timeout: 10000, env: { ...process.env, FB_ATTACHMENTS: JSON.stringify(atts), FB_META: JSON.stringify(metaFor(who, j, role)), FEEDBACK_JSON: path.join(ROOT, "feedback.json") } }, (err, out, eo) => {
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
// Messages written before #176 get inferred origin metadata (idempotent; a no-op once done)
execFile("python3", [path.join(TOOLS, "feedback.py"), "migrate-origin"], { timeout: 30000, env: { ...process.env, FEEDBACK_JSON: path.join(ROOT, "feedback.json") } }, (err, out) => { if (!err && /migrated/.test(out)) { log("migrate-origin", out.trim()); push("feedback.json") } });
if (process.env.VFL_ACTIVITY !== "0") startActivity({ root: ROOT, onChange: () => push("activity.json"), log });
// GitHub issue sync (gh CLI, no agent tokens): new open issues become items, existing ones get title/state.
const GH_EVERY = +(process.env.VFL_GH_EVERY_MS || 300e3);
function ghSync() {
  execFile("python3", [path.join(TOOLS, "gh_sync.py")], { timeout: 120e3, env: { ...process.env, ITEMS_JSON: path.join(ROOT, "items.json") } }, (err, out, eo) => {
    if (err) return log("gh sync failed", String(eo || err.message).slice(0, 200));
    try { const r = JSON.parse(out); if (r.added.length || r.updated.length) { log("gh sync", out.trim()); push("items.json") } } catch {}
  });
}
// Optional auto-archive: done tickets untouched for VFL_ARCHIVE_DAYS days leave the board
const ARCHIVE_DAYS = +(process.env.VFL_ARCHIVE_DAYS || 0);
if (ARCHIVE_DAYS > 0) { const autoArchive = () => execFile("python3", [path.join(TOOLS, "items.py"), "archive-done", String(ARCHIVE_DAYS)], { timeout: 20000, env: { ...process.env, FB_ACTOR: "auto-archive", ITEMS_JSON: path.join(ROOT, "items.json") } }, (err, out) => { if (!err && !/\[\]/.test(out)) { log("auto-archive", out.trim()); push("items.json") } }); setTimeout(autoArchive, 15e3).unref(); setInterval(autoArchive, 3600e3).unref() }
if (process.env.VFL_GH_SYNC !== "0") { setTimeout(ghSync, 5000).unref(); setInterval(ghSync, GH_EVERY).unref() }

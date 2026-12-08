// Sign-in gating for a review page: dev username/password logins (VFL_AUTH=1).
// Real sign-in (OAuth via auth.frogg.app) is deferred: docs/plans/feedback-loop-plugin-auth.md.
//
// Files in VFL_AUTH_DIR (default <site>/../auth), written by the frogg.feedback-loop plugin:
//   users.json  {"salt": "<hex>", "users": {"<name>": "<scrypt(password, salt:name) hex>"}}
//   secret      session HMAC key, generated on first use
import fs from "node:fs"; import path from "node:path"; import crypto from "node:crypto";

const SESSION_DAYS = 14;
const esc = s => String(s).replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);

export const hashPassword = (password, salt, name) =>
  crypto.scryptSync(String(password), `${salt}:${String(name).toLowerCase()}`, 32).toString("hex");

export function parseCookies(h) {
  const out = {}; for (const p of String(h || "").split(";")) { const i = p.indexOf("="); if (i > 0) try { out[p.slice(0, i).trim()] = decodeURIComponent(p.slice(i + 1).trim()) } catch {} }
  return out;
}

export function createAuth({ root, port, appName = () => "Frogg", log = () => {} }) {
  const enabled = process.env.VFL_AUTH === "1";
  const dir = process.env.VFL_AUTH_DIR || path.join(path.dirname(root), "auth");
  const C_SESS = `fl_s_${port}`;
  const read = f => { try { return fs.readFileSync(path.join(dir, f), "utf8") } catch { return null } };
  let secret = null;
  const key = () => {
    if (secret) return secret;
    const s = read("secret"); if (s && s.trim().length >= 64) return (secret = Buffer.from(s.trim(), "hex"));
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 }); const k = crypto.randomBytes(32);
    fs.writeFileSync(path.join(dir, "secret"), k.toString("hex"), { mode: 0o600 }); return (secret = k);
  };
  const mac = v => crypto.createHmac("sha256", key()).update(v).digest("base64url");
  const db = () => { try { const j = JSON.parse(read("users.json")); return j && j.salt && j.users ? j : null } catch { return null } };
  const eq = (a, b) => a.length === b.length && crypto.timingSafeEqual(Buffer.from(a), Buffer.from(b));

  // Failed-login limits: 5 per client and 10 per username per 15 minutes.
  const fails = new Map();
  const recent = k => (fails.get(k) || []).filter(t => Date.now() - t < 15 * 60e3);
  const blocked = (ip, name) => recent("ip:" + ip).length >= 5 || recent("u:" + name).length >= 10;
  const fail = (ip, name) => { for (const k of ["ip:" + ip, "u:" + name]) fails.set(k, [...recent(k), Date.now()]) };
  setInterval(() => { for (const k of fails.keys()) if (!recent(k).length) fails.delete(k) }, 600e3).unref();

  // Loopback without a Cloudflare header: local tools, the worker and forks.
  const isLocal = req => /^(::ffff:)?127\.|^::1$/.test(req.socket.remoteAddress || "") && !req.headers["cf-connecting-ip"];
  const clientIp = req => req.headers["cf-connecting-ip"] || req.socket.remoteAddress || "";
  const secure = req => req.headers["x-forwarded-proto"] === "https" || !!req.headers["cf-connecting-ip"];
  const cookie = (req, value, maxAge) => `${C_SESS}=${encodeURIComponent(value)}; Path=/; HttpOnly; SameSite=Lax; Max-Age=${maxAge}${secure(req) ? "; Secure" : ""}`;

  function user(req) {
    const v = parseCookies(req.headers.cookie)[C_SESS]; if (!v) return null;
    const i = v.lastIndexOf("."); if (i < 0) return null;
    const body = v.slice(0, i); if (!eq(v.slice(i + 1), mac(body))) return null;
    let s; try { s = JSON.parse(Buffer.from(body, "base64url").toString("utf8")) } catch { return null }
    if (!s || s.exp < Date.now() / 1000) return null;
    const d = db(); return d && Object.hasOwn(d.users, s.u) ? s.u : null; // removing a user ends their sessions
  }
  const html = (res, code, body, hdr = {}) => {
    res.writeHead(code, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store", "x-frame-options": "DENY",
      "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'", ...hdr });
    res.end(body);
  };
  const loginPage = (err = "", name = "") => `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>Sign in · Frogg FL - ${esc(appName())}</title><style>
:root{color-scheme:dark}*{box-sizing:border-box}body{margin:0;min-height:100vh;min-height:100dvh;display:grid;place-items:center;padding:16px;background:radial-gradient(1200px 600px at 50% -10%,#16302a,#0b1210 60%);color:#e8efe9;font:15px/1.5 system-ui,-apple-system,Segoe UI,sans-serif}
.card{width:min(380px,100%);padding:30px 26px;border-radius:18px;background:#121b18;border:1px solid #22302b;box-shadow:0 20px 60px rgba(0,0,0,.45)}
.mark{display:flex;align-items:center;gap:10px;font-weight:800;font-size:17px}.mark b{display:grid;place-items:center;width:36px;height:36px;border-radius:10px;background:#3ddc97;color:#06120c;font-size:14px}
h1{font-size:20px;margin:22px 0 4px}p{color:#9fb3aa;margin:0 0 20px}label{display:block;font-size:13px;color:#9fb3aa;margin:12px 0 6px}
input{width:100%;padding:12px 14px;border-radius:12px;border:1px solid #2a3a34;background:#0d1512;color:#e8efe9;font:inherit;font-size:16px}input:focus{outline:2px solid #3ddc97;outline-offset:1px;border-color:transparent}
button{width:100%;margin-top:20px;padding:13px 16px;border:0;border-radius:12px;background:#3ddc97;color:#06120c;font:inherit;font-weight:700;cursor:pointer}button:hover{filter:brightness(1.08)}
.err{margin:16px 0 0;padding:10px 12px;border-radius:10px;background:#3a1a1a;color:#ffb4a8;font-size:14px}
</style></head><body><main class="card"><div class="mark"><b>FL</b>Frogg Feedback Loop</div>
<h1>${esc(appName())} review</h1><p>Sign in to view and comment.</p>
${err ? `<div class="err" role="alert">${esc(err)}</div>` : ""}
<form method="post" action="/auth/login"><label for="u">Username</label><input id="u" name="username" autocomplete="username" autocapitalize="none" spellcheck="false" required value="${esc(name)}" ${name ? "" : "autofocus"}>
<label for="p">Password</label><input id="p" name="password" type="password" autocomplete="current-password" required ${name ? "autofocus" : ""}>
<button type="submit">Sign in</button></form></main></body></html>`;

  // Handles /auth/* and /api/me. Returns true when it answered.
  function handle(req, res, u) {
    if (u === "/api/me" && req.method === "GET") {
      if (enabled && !isLocal(req) && !user(req)) return false; // falls through to the gate
      res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
      res.end(JSON.stringify({ gated: enabled, user: enabled ? user(req) : null, local: isLocal(req) })); return true;
    }
    if (!u.startsWith("/auth/")) return false;
    if (!enabled) { res.writeHead(404); res.end("not found"); return true }
    if (u === "/auth/login" && req.method === "GET") { html(res, 200, loginPage()); return true }
    if (u === "/auth/login" && req.method === "POST") {
      let body = "", dead = false;
      req.on("data", c => { body += c; if (body.length > 4096 && !dead) { dead = true; res.writeHead(413); res.end(); req.destroy() } });
      req.on("end", () => {
        if (dead) return;
        const f = new URLSearchParams(body), name = String(f.get("username") || "").trim().toLowerCase().slice(0, 64), pw = String(f.get("password") || "").slice(0, 256);
        const ip = clientIp(req);
        if (blocked(ip, name)) { log("login blocked", ip, name); return html(res, 429, loginPage("Too many failed attempts. Try again in 15 minutes.", name)) }
        const d = db(), want = d && Object.hasOwn(d.users, name) ? d.users[name] : null;
        const got = hashPassword(pw, d ? d.salt : "x", name); // hash even for unknown users: same timing
        if (!want || !eq(got, want)) { fail(ip, name); log("login failed", ip, name); return html(res, 401, loginPage("Wrong username or password.", name)) }
        const sess = Buffer.from(JSON.stringify({ u: name, exp: Math.floor(Date.now() / 1000) + SESSION_DAYS * 86400 })).toString("base64url");
        log("login ok", ip, name);
        res.writeHead(303, { location: "/", "cache-control": "no-store", "set-cookie": cookie(req, `${sess}.${mac(sess)}`, SESSION_DAYS * 86400) }); res.end();
      });
      return true;
    }
    if (u === "/auth/logout") { res.writeHead(303, { location: "/auth/login", "set-cookie": cookie(req, "", 0), "cache-control": "no-store" }); res.end(); return true }
    res.writeHead(404); res.end("not found"); return true;
  }

  // Lets the request through with {email: <user or null>}, or answers it (401 / redirect) and returns false.
  function gate(req, res, u) {
    if (!enabled || isLocal(req)) return { email: null };
    const name = user(req); if (name) return { email: name };
    if (u.startsWith("/api/")) { res.writeHead(401, { "content-type": "application/json", "cache-control": "no-store" }); res.end(JSON.stringify({ error: "Sign in first.", signIn: "/auth/login" })) }
    else { res.writeHead(302, { location: "/auth/login", "cache-control": "no-store" }); res.end() }
    return false;
  }
  return { enabled, handle, gate, user, isLocal };
}

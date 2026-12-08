// Sign-in gating for a published review page, via the Frogg auth broker (auth.frogg.app).
// See docs/plans/feedback-loop-plugin-auth.md. Enabled by VFL_AUTH=1.
//
// Files in VFL_AUTH_DIR (default <site>/../auth):
//   allowed-emails  one email per line (owned by the plugin; enrolment appends)
//   enrol.json      {"token","exp"} one-time "sign in to add me" token, written by the plugin
//   public-url      the page's public origin; falls back to VFL_PUBLIC_URL, ../tunnel-url, then Host
//   enrolled        emails added by enrolment, for the plugin to pick up
//   secret          session HMAC key, generated on first use
import fs from "node:fs"; import path from "node:path"; import crypto from "node:crypto";

const DEFAULT_BROKER = "https://auth.frogg.app";
// Pinned broker key; empty until Frogg's signing key exists. Override with VFL_AUTH_PUBKEY.
const DEFAULT_PUBKEY = "";
const SESSION_DAYS = 14;

const b64u = b => Buffer.from(b).toString("base64url");
const esc = s => String(s).replace(/[&<>"']/g, c => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]);
const normEmail = e => String(e || "").trim().toLowerCase();

export function parseCookies(h) {
  const out = {}; for (const p of String(h || "").split(";")) { const i = p.indexOf("="); if (i > 0) out[p.slice(0, i).trim()] = decodeURIComponent(p.slice(i + 1).trim()) }
  return out;
}

export function verifyAssertion(assertion, pubkeyB64u, { aud, nonce, now = Date.now() / 1000 }) {
  const [p, s] = String(assertion || "").split(".");
  if (!p || !s || !pubkeyB64u) return { error: "malformed" };
  let key; try { key = crypto.createPublicKey({ key: { kty: "OKP", crv: "Ed25519", x: pubkeyB64u }, format: "jwk" }) } catch { return { error: "bad key" } }
  if (!crypto.verify(null, Buffer.from(p), key, Buffer.from(s, "base64url"))) return { error: "bad signature" };
  let c; try { c = JSON.parse(Buffer.from(p, "base64url").toString("utf8")) } catch { return { error: "malformed" } }
  if (typeof c.exp !== "number" || c.exp < now) return { error: "expired" };
  if (typeof c.iat === "number" && c.iat > now + 60) return { error: "not yet valid" };
  if (c.aud !== aud) return { error: "wrong audience" };
  if (!nonce || c.nonce !== nonce) return { error: "nonce mismatch" };
  const email = normEmail(c.email); if (!email.includes("@")) return { error: "no email" };
  return { email, provider: String(c.provider || "") };
}

export function createAuth({ root, port, appName = () => "Frogg", log = () => {} }) {
  const enabled = process.env.VFL_AUTH === "1";
  const dir = process.env.VFL_AUTH_DIR || path.join(path.dirname(root), "auth");
  const broker = (process.env.VFL_AUTH_BROKER || DEFAULT_BROKER).replace(/\/+$/, "");
  const pubkey = process.env.VFL_AUTH_PUBKEY || DEFAULT_PUBKEY;
  const C_SESS = `fl_s_${port}`, C_NONCE = `fl_n_${port}`, C_ENROL = `fl_e_${port}`;
  const file = f => path.join(dir, f);
  const read = f => { try { return fs.readFileSync(file(f), "utf8") } catch { return null } };
  let secret = null;
  const key = () => {
    if (secret) return secret;
    const s = read("secret"); if (s && s.trim().length >= 32) return (secret = Buffer.from(s.trim(), "hex"));
    fs.mkdirSync(dir, { recursive: true, mode: 0o700 }); const k = crypto.randomBytes(32);
    fs.writeFileSync(file("secret"), k.toString("hex"), { mode: 0o600 }); return (secret = k);
  };
  const mac = v => crypto.createHmac("sha256", key()).update(v).digest("base64url");
  const allowed = () => new Set(String(read("allowed-emails") || "").split(/[\s,]+/).map(normEmail).filter(Boolean));

  // Loopback without a Cloudflare header: local tools, the worker and forks.
  const isLocal = req => /^(::ffff:)?127\.|^::1$/.test(req.socket.remoteAddress || "") && !req.headers["cf-connecting-ip"];
  const origin = req => {
    let pub = (read("public-url") || process.env.VFL_PUBLIC_URL || "").trim();
    if (!pub) try { pub = fs.readFileSync(path.join(dir, "..", "tunnel-url"), "utf8").trim() } catch {} // the skill's tunnel unit
    if (pub) { try { return new URL(pub).origin } catch {} }
    const proto = req.headers["x-forwarded-proto"] === "https" ? "https" : "http";
    return `${proto}://${req.headers.host}`;
  };
  const cookie = (req, name, value, maxAge) => {
    const secure = origin(req).startsWith("https:") ? "; Secure" : "";
    return `${name}=${encodeURIComponent(value)}; Path=/; HttpOnly; SameSite=Lax; Max-Age=${maxAge}${secure}`;
  };
  function user(req) {
    const v = parseCookies(req.headers.cookie)[C_SESS]; if (!v) return null;
    const i = v.lastIndexOf("."); if (i < 0) return null;
    const body = v.slice(0, i), sig = v.slice(i + 1), want = mac(body);
    if (sig.length !== want.length || !crypto.timingSafeEqual(Buffer.from(sig), Buffer.from(want))) return null;
    let s; try { s = JSON.parse(Buffer.from(body, "base64url").toString("utf8")) } catch { return null }
    if (!s || s.exp < Date.now() / 1000) return null;
    return allowed().has(normEmail(s.e)) ? normEmail(s.e) : null; // removal from the list revokes at once
  }
  const html = (res, code, body, hdr = {}) => {
    res.writeHead(code, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store", "x-frame-options": "DENY",
      "content-security-policy": "default-src 'none'; style-src 'unsafe-inline'; form-action 'self'; frame-ancestors 'none'", ...hdr });
    res.end(body);
  };
  const page = (title, inner) => `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">
<title>${esc(title)}</title><style>
:root{color-scheme:dark}body{margin:0;min-height:100vh;display:grid;place-items:center;background:#0b1210;color:#e8efe9;font:15px/1.5 system-ui,-apple-system,Segoe UI,sans-serif}
.card{width:min(380px,92vw);padding:32px 28px;border-radius:18px;background:#121b18;border:1px solid #22302b;box-shadow:0 20px 60px rgba(0,0,0,.45);text-align:center}
.mark{display:inline-flex;align-items:center;gap:10px;font-weight:800;letter-spacing:.2px;font-size:18px}
.mark b{display:grid;place-items:center;width:36px;height:36px;border-radius:10px;background:#3ddc97;color:#06120c;font-size:14px}
h1{font-size:20px;margin:22px 0 6px}p{color:#9fb3aa;margin:0 0 22px}
a.btn,button{all:unset;cursor:pointer;display:block;padding:12px 16px;border-radius:12px;background:#3ddc97;color:#06120c;font-weight:700}
a.btn:hover,button:hover{filter:brightness(1.08)}small{display:block;margin-top:18px;color:#6f857b}code{color:#e8efe9}
</style></head><body><main class="card"><div class="mark"><b>FL</b>Frogg Feedback Loop</div>${inner}</main></body></html>`;
  const loginPage = (note = "") => page(`Sign in · ${appName()}`,
    `<h1>${esc(appName())} review</h1><p>${note ? esc(note) : "Sign in with an account the page owner has allowed."}</p>
<a class="btn" href="/auth/start">Continue to sign in</a><small>Google, Apple, GitHub or Microsoft via auth.frogg.app</small>`);

  // Handles /auth/* and /api/me. Returns true when it answered the request.
  function handle(req, res, u) {
    if (u === "/api/me" && req.method === "GET") {
      res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
      res.end(JSON.stringify({ gated: enabled, email: enabled ? user(req) : null, local: isLocal(req) })); return true;
    }
    if (!u.startsWith("/auth/")) return false;
    if (!enabled) { res.writeHead(404); res.end("not found"); return true }
    const q = new URL(req.url, "http://x").searchParams;
    if (u === "/auth/login") {
      const enrol = q.get("enrol");
      const hdr = enrol && /^[A-Za-z0-9_-]{16,64}$/.test(enrol) ? { "set-cookie": cookie(req, C_ENROL, enrol, 900) } : {};
      html(res, 200, loginPage(hdr["set-cookie"] ? "Sign in once to add your account to this page's allowed list." : ""), hdr); return true;
    }
    if (u === "/auth/start") {
      if (!pubkey) { html(res, 503, page("Sign-in unavailable", `<h1>Sign-in is not set up</h1><p>The page owner must set the broker public key in the Feedback Loop plugin settings.</p>`)); return true }
      const nonce = crypto.randomBytes(18).toString("base64url");
      const to = `${broker}/start?return_to=${encodeURIComponent(origin(req) + "/auth/callback")}&nonce=${nonce}`;
      res.writeHead(302, { location: to, "set-cookie": cookie(req, C_NONCE, nonce, 600), "cache-control": "no-store" }); res.end(); return true;
    }
    if (u === "/auth/callback") {
      const ck = parseCookies(req.headers.cookie);
      const r = verifyAssertion(q.get("assertion"), pubkey, { aud: origin(req), nonce: ck[C_NONCE] });
      const clear = [cookie(req, C_NONCE, "", 0)];
      if (r.error) { log("auth reject", r.error); html(res, 401, loginPage(`Sign-in failed (${r.error}). Try again.`), { "set-cookie": clear }); return true }
      const enrol = ck[C_ENROL];
      if (enrol) {
        clear.push(cookie(req, C_ENROL, "", 0));
        let e = null; try { e = JSON.parse(read("enrol.json")) } catch {}
        if (e && typeof e.token === "string" && e.token.length === enrol.length && crypto.timingSafeEqual(Buffer.from(e.token), Buffer.from(enrol)) && e.exp > Date.now()) {
          fs.rmSync(file("enrol.json"), { force: true });
          if (!allowed().has(r.email)) fs.appendFileSync(file("allowed-emails"), `${r.email}\n`, { mode: 0o600 });
          fs.appendFileSync(file("enrolled"), `${r.email}\n`, { mode: 0o600 }); // the plugin moves these into its settings
          log("auth enrolled", r.email);
        }
      }
      if (!allowed().has(r.email)) {
        log("auth not allowed", r.email);
        html(res, 403, page("Not allowed", `<h1>Not on the list</h1><p><code>${esc(r.email)}</code> is not allowed on this page. Ask the owner to add it.</p><a class="btn" href="/auth/login">Use another account</a>`), { "set-cookie": clear });
        return true;
      }
      const body = b64u(JSON.stringify({ e: r.email, p: r.provider, exp: Math.floor(Date.now() / 1000) + SESSION_DAYS * 86400 }));
      log("auth ok", r.email, r.provider);
      res.writeHead(302, { location: "/", "cache-control": "no-store", "set-cookie": [...clear, cookie(req, C_SESS, `${body}.${mac(body)}`, SESSION_DAYS * 86400)] });
      res.end(); return true;
    }
    if (u === "/auth/logout") {
      res.writeHead(302, { location: "/auth/login", "set-cookie": cookie(req, C_SESS, "", 0) }); res.end(); return true;
    }
    res.writeHead(404); res.end("not found"); return true;
  }

  // Gate: returns null when the request may proceed (with the actor email, or null for local/ungated),
  // or answers it (401 for /api, redirect to login otherwise) and returns false.
  function gate(req, res, u) {
    if (!enabled || isLocal(req)) return { email: null };
    const email = user(req); if (email) return { email };
    if (u.startsWith("/api/")) { res.writeHead(401, { "content-type": "application/json", "cache-control": "no-store" }); res.end(JSON.stringify({ error: "Sign in first.", signIn: "/auth/login" })) }
    else { res.writeHead(302, { location: "/auth/login", "cache-control": "no-store" }); res.end() }
    return false;
  }
  return { enabled, handle, gate, user, isLocal };
}

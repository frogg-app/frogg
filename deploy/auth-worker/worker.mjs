// Frogg FL auth broker (auth.frogg.app). Stateless: OAuth state is HMAC-signed,
// identity is returned as an Ed25519-signed assertion. Plain ESM, WebCrypto only.

const enc = new TextEncoder();
const dec = new TextDecoder();
const STATE_TTL = 600;
const ASSERTION_TTL = 300;

const PROVIDERS = {
  google: {
    label: "Google",
    configured: (e) => e.GOOGLE_CLIENT_ID && e.GOOGLE_CLIENT_SECRET,
    authorize: (e, redirect, state) =>
      url("https://accounts.google.com/o/oauth2/v2/auth", {
        client_id: e.GOOGLE_CLIENT_ID,
        redirect_uri: redirect,
        response_type: "code",
        scope: "openid email",
        state,
        prompt: "select_account",
      }),
    async email(e, code, redirect) {
      const tok = await tokenExchange("https://oauth2.googleapis.com/token", {
        client_id: e.GOOGLE_CLIENT_ID,
        client_secret: e.GOOGLE_CLIENT_SECRET,
        code,
        redirect_uri: redirect,
        grant_type: "authorization_code",
      });
      const c = jwtPayload(tok.id_token);
      if (!c.email || (c.email_verified !== true && c.email_verified !== "true"))
        throw new AuthError("Google did not return a verified email.");
      return c.email;
    },
  },
  microsoft: {
    label: "Microsoft",
    configured: (e) => e.MICROSOFT_CLIENT_ID && e.MICROSOFT_CLIENT_SECRET,
    authorize: (e, redirect, state) =>
      url("https://login.microsoftonline.com/common/oauth2/v2.0/authorize", {
        client_id: e.MICROSOFT_CLIENT_ID,
        redirect_uri: redirect,
        response_type: "code",
        response_mode: "query",
        scope: "openid email profile",
        state,
        prompt: "select_account",
      }),
    async email(e, code, redirect) {
      const tok = await tokenExchange(
        "https://login.microsoftonline.com/common/oauth2/v2.0/token",
        {
          client_id: e.MICROSOFT_CLIENT_ID,
          client_secret: e.MICROSOFT_CLIENT_SECRET,
          code,
          redirect_uri: redirect,
          grant_type: "authorization_code",
          scope: "openid email profile",
        },
      );
      const c = jwtPayload(tok.id_token);
      const email = [c.email, c.preferred_username].find(looksLikeEmail) ?? null;
      if (!email) throw new AuthError("Microsoft did not return an email address.");
      return email;
    },
  },
  github: {
    label: "GitHub",
    configured: (e) => e.GITHUB_CLIENT_ID && e.GITHUB_CLIENT_SECRET,
    authorize: (e, redirect, state) =>
      url("https://github.com/login/oauth/authorize", {
        client_id: e.GITHUB_CLIENT_ID,
        redirect_uri: redirect,
        scope: "read:user user:email",
        state,
        allow_signup: "false",
      }),
    async email(e, code, redirect) {
      const tok = await tokenExchange("https://github.com/login/oauth/access_token", {
        client_id: e.GITHUB_CLIENT_ID,
        client_secret: e.GITHUB_CLIENT_SECRET,
        code,
        redirect_uri: redirect,
      });
      if (!tok.access_token) throw new AuthError("GitHub sign-in failed.");
      const res = await fetch("https://api.github.com/user/emails", {
        headers: {
          authorization: `Bearer ${tok.access_token}`,
          accept: "application/vnd.github+json",
          "user-agent": "frogg-auth-broker",
        },
      });
      if (!res.ok) throw new AuthError("Could not read GitHub emails.");
      const list = await res.json();
      const hit = Array.isArray(list) && list.find((m) => m.primary && m.verified);
      if (!hit || !looksLikeEmail(hit.email))
        throw new AuthError("GitHub account has no verified primary email.");
      return hit.email;
    },
  },
  apple: {
    label: "Apple",
    post: true,
    configured: (e) =>
      e.APPLE_CLIENT_ID && e.APPLE_TEAM_ID && e.APPLE_KEY_ID && e.APPLE_PRIVATE_KEY,
    authorize: (e, redirect, state) =>
      url("https://appleid.apple.com/auth/authorize", {
        client_id: e.APPLE_CLIENT_ID,
        redirect_uri: redirect,
        response_type: "code",
        response_mode: "form_post",
        scope: "name email",
        state,
      }),
    async email(e, code, redirect) {
      const tok = await tokenExchange("https://appleid.apple.com/auth/token", {
        client_id: e.APPLE_CLIENT_ID,
        client_secret: await appleClientSecret(e),
        code,
        redirect_uri: redirect,
        grant_type: "authorization_code",
      });
      const c = jwtPayload(tok.id_token);
      if (!c.email || (c.email_verified !== true && c.email_verified !== "true"))
        throw new AuthError("Apple did not return a verified email.");
      return c.email;
    },
  },
};

const FORM_HOSTS =
  "https://accounts.google.com https://login.microsoftonline.com https://github.com https://appleid.apple.com";

class AuthError extends Error {}

export default {
  async fetch(request, env) {
    try {
      return await route(request, env);
    } catch (err) {
      return errorPage(
        err instanceof AuthError ? err.message : "Sign-in failed. Please try again.",
        err instanceof AuthError ? 400 : 500,
      );
    }
  },
};

async function route(request, env) {
  const u = new URL(request.url);
  const path = u.pathname.replace(/\/+$/, "") || "/";
  const m = request.method;
  if (path === "/" && m === "GET") return Response.redirect("https://frogg.app", 302);
  if (path === "/pubkey" && m === "GET") {
    return new Response(await publicKey(env), {
      headers: {
        "content-type": "text/plain; charset=utf-8",
        "cache-control": "public, max-age=300",
        "access-control-allow-origin": "*",
      },
    });
  }
  if (path === "/start" && m === "GET") {
    const { returnTo, nonce } = validateStart(u.searchParams);
    return pickerPage(env, returnTo, nonce);
  }
  let mm = path.match(/^\/start\/([a-z]+)$/);
  if (mm && m === "GET") {
    const provider = mm[1];
    const { returnTo, nonce } = validateStart(u.searchParams);
    const p = PROVIDERS[provider];
    if (!p || !p.configured(env)) throw new AuthError("Unknown sign-in provider.");
    const state = await signState(env, {
      return_to: returnTo,
      nonce,
      provider,
      exp: now() + STATE_TTL,
    });
    return Response.redirect(p.authorize(env, redirectUri(env, provider), state), 302);
  }
  mm = path.match(/^\/callback\/([a-z]+)$/);
  if (mm) {
    const provider = mm[1];
    if (provider === "dev") {
      if (env.AUTH_DEV_PROVIDER !== "1" || m !== "POST")
        throw new AuthError("Unknown sign-in provider.");
      const form = await request.formData();
      const st = await verifyState(env, form.get("state"), "dev");
      const email = String(form.get("email") || "").trim();
      if (!looksLikeEmail(email)) throw new AuthError("Enter a valid email address.");
      return finish(env, st, email, "dev");
    }
    const p = PROVIDERS[provider];
    if (!p || !p.configured(env)) throw new AuthError("Unknown sign-in provider.");
    let params;
    if (m === "GET") params = u.searchParams;
    else if (m === "POST" && p.post) params = await request.formData();
    else return new Response("Method not allowed", { status: 405 });
    if (params.get("error"))
      throw new AuthError("Sign-in was cancelled or refused by the provider.");
    const st = await verifyState(env, params.get("state"), provider);
    const code = params.get("code");
    if (!code) throw new AuthError("Missing authorisation code.");
    const email = await p.email(env, String(code), redirectUri(env, provider));
    return finish(env, st, email, provider);
  }
  return errorPage("Not found.", 404);
}

// ---------- validation ----------

function validateStart(sp) {
  const returnTo = sp.get("return_to") || "";
  const nonce = sp.get("nonce") || "";
  if (!validReturnTo(returnTo)) throw new AuthError("Invalid return address.");
  if (!/^[A-Za-z0-9_-]{16,128}$/.test(nonce)) throw new AuthError("Invalid sign-in request.");
  return { returnTo, nonce };
}

export function validReturnTo(s) {
  let u;
  try {
    u = new URL(s);
  } catch {
    return false;
  }
  if (u.username || u.password) return false;
  if (u.protocol === "https:") return true;
  if (u.protocol !== "http:") return false;
  return isPrivateHost(u.hostname);
}

function isPrivateHost(h) {
  if (h === "localhost" || h.endsWith(".localhost") || h === "[::1]") return true;
  const m = h.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/);
  if (!m) return false;
  const [a, b] = [Number(m[1]), Number(m[2])];
  return a === 127 || a === 10 || (a === 192 && b === 168) || (a === 172 && b >= 16 && b <= 31);
}

const looksLikeEmail = (s) =>
  typeof s === "string" && s.length <= 254 && /^[^\s@]+@[^\s@]+\.[^\s@]+$/.test(s);

// ---------- state ----------

async function hmacKey(env) {
  if (!env.AUTH_STATE_SECRET) throw new Error("AUTH_STATE_SECRET not configured");
  return crypto.subtle.importKey(
    "raw",
    enc.encode(env.AUTH_STATE_SECRET),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign", "verify"],
  );
}

async function signState(env, obj) {
  const body = b64url(enc.encode(JSON.stringify(obj)));
  const sig = await crypto.subtle.sign("HMAC", await hmacKey(env), enc.encode(body));
  return `${body}.${b64url(sig)}`;
}

async function verifyState(env, state, provider) {
  const bad = new AuthError("Sign-in request is invalid or has expired. Please start again.");
  if (typeof state !== "string") throw bad;
  const [body, sig, extra] = state.split(".");
  if (!body || !sig || extra !== undefined) throw bad;
  let ok = false;
  try {
    ok = await crypto.subtle.verify(
      "HMAC",
      await hmacKey(env),
      b64urlDecode(sig),
      enc.encode(body),
    );
  } catch {
    ok = false;
  }
  if (!ok) throw bad;
  let st;
  try {
    st = JSON.parse(dec.decode(b64urlDecode(body)));
  } catch {
    throw bad;
  }
  if (st.provider !== provider || typeof st.exp !== "number" || st.exp < now()) throw bad;
  if (!validReturnTo(st.return_to) || typeof st.nonce !== "string") throw bad;
  return st;
}

// ---------- assertion ----------

async function signingKey(env) {
  const der = pemOrB64(env.AUTH_SIGNING_KEY);
  return crypto.subtle.importKey("pkcs8", der, { name: "Ed25519" }, true, ["sign"]);
}

async function publicKey(env) {
  const jwk = await crypto.subtle.exportKey("jwk", await signingKey(env));
  return jwk.x;
}

async function finish(env, st, email, provider) {
  const iat = now();
  const payload = {
    iss: env.AUTH_BASE_URL,
    email: email.toLowerCase(),
    provider,
    aud: new URL(st.return_to).origin,
    nonce: st.nonce,
    iat,
    exp: iat + ASSERTION_TTL,
  };
  // Like JWS: the signature covers the ASCII of the first (b64url) part.
  const head = b64url(enc.encode(JSON.stringify(payload)));
  const sig = await crypto.subtle.sign(
    { name: "Ed25519" },
    await signingKey(env),
    enc.encode(head),
  );
  const assertion = `${head}.${b64url(sig)}`;
  const dest = new URL(st.return_to);
  dest.searchParams.set("assertion", assertion);
  return new Response(null, {
    status: 303,
    headers: {
      location: dest.toString(),
      "cache-control": "no-store",
      "referrer-policy": "no-referrer",
    },
  });
}

// ---------- providers ----------

async function tokenExchange(endpoint, params) {
  const res = await fetch(endpoint, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      accept: "application/json",
      "user-agent": "frogg-auth-broker",
    },
    body: new URLSearchParams(params).toString(),
  });
  let data = {};
  try {
    data = await res.json();
  } catch {}
  if (!res.ok || data.error) throw new AuthError("The provider rejected the sign-in.");
  return data;
}

function jwtPayload(jwt) {
  if (typeof jwt !== "string") throw new AuthError("Provider returned no identity token.");
  try {
    return JSON.parse(dec.decode(b64urlDecode(jwt.split(".")[1])));
  } catch {
    throw new AuthError("Provider returned a malformed identity token.");
  }
}

async function appleClientSecret(env) {
  const key = await crypto.subtle.importKey(
    "pkcs8",
    pemOrB64(env.APPLE_PRIVATE_KEY),
    { name: "ECDSA", namedCurve: "P-256" },
    false,
    ["sign"],
  );
  const iat = now();
  const head = b64url(enc.encode(JSON.stringify({ alg: "ES256", kid: env.APPLE_KEY_ID })));
  const body = b64url(
    enc.encode(
      JSON.stringify({
        iss: env.APPLE_TEAM_ID,
        iat,
        exp: iat + 300,
        aud: "https://appleid.apple.com",
        sub: env.APPLE_CLIENT_ID,
      }),
    ),
  );
  const sig = await crypto.subtle.sign(
    { name: "ECDSA", hash: "SHA-256" },
    key,
    enc.encode(`${head}.${body}`),
  );
  return `${head}.${body}.${b64url(sig)}`;
}

// ---------- html ----------

function pickerPage(env, returnTo, nonce) {
  const origin = new URL(returnTo).origin;
  const q = `return_to=${encodeURIComponent(returnTo)}&nonce=${encodeURIComponent(nonce)}`;
  const items = Object.entries(PROVIDERS)
    .filter(([, p]) => p.configured(env))
    .map(
      ([id, p]) => `<a class="btn" href="/start/${id}?${esc(q)}">Continue with ${esc(p.label)}</a>`,
    );
  let dev = "";
  if (env.AUTH_DEV_PROVIDER === "1") {
    return signState(env, {
      return_to: returnTo,
      nonce,
      provider: "dev",
      exp: now() + STATE_TTL,
    }).then((state) => {
      dev = `<form method="post" action="/callback/dev"><input type="hidden" name="state" value="${esc(state)}"><input type="email" name="email" placeholder="you@example.com" required><button class="btn" type="submit">Continue (dev)</button></form>`;
      return render(origin, items, dev);
    });
  }
  return render(origin, items, dev);
}

function render(origin, items, dev) {
  const list =
    items.length || dev
      ? items.join("") + dev
      : `<p class="muted">No sign-in providers are configured.</p>`;
  return html(
    200,
    `<h1>Sign in to ${esc(origin)}</h1><p class="muted">Choose how to confirm your email address.</p>${list}`,
  );
}

function errorPage(msg, status) {
  return html(status, `<h1>Sign-in problem</h1><p>${esc(msg)}</p>`);
}

function html(status, inner) {
  const doc = `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>Frogg FL</title><style>
body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;background:#0f1411;color:#e8efe9;font:15px/1.5 system-ui,-apple-system,Segoe UI,sans-serif}
main{width:min(360px,90vw);padding:28px;background:#18201b;border:1px solid #26332b;border-radius:14px}
.brand{font-weight:700;color:#5fd68a;letter-spacing:.02em;margin-bottom:14px}
h1{font-size:18px;margin:0 0 6px;word-break:break-all}.muted{color:#9aab9f;margin:0 0 18px}
.btn{display:block;width:100%;box-sizing:border-box;text-align:center;padding:10px 12px;margin:8px 0;border-radius:9px;background:#24302a;color:#e8efe9;text-decoration:none;border:1px solid #33443a;font:inherit;cursor:pointer}
.btn:hover{background:#2d3c34}input{width:100%;box-sizing:border-box;padding:10px 12px;margin-top:14px;border-radius:9px;border:1px solid #33443a;background:#0f1411;color:inherit;font:inherit}
</style></head><body><main><div class="brand">Frogg FL</div>${inner}</main></body></html>`;
  return new Response(doc, {
    status,
    headers: {
      "content-type": "text/html; charset=utf-8",
      "cache-control": "no-store",
      "content-security-policy": `default-src 'none'; style-src 'unsafe-inline'; form-action 'self' ${FORM_HOSTS}; frame-ancestors 'none'; base-uri 'none'`,
      "x-frame-options": "DENY",
      "x-content-type-options": "nosniff",
      "referrer-policy": "no-referrer",
    },
  });
}

const esc = (s) =>
  String(s).replace(
    /[&<>"']/g,
    (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c],
  );

// ---------- utils ----------

const now = () => Math.floor(Date.now() / 1000);
const redirectUri = (env, p) => `${env.AUTH_BASE_URL}/callback/${p}`;

function url(base, params) {
  return `${base}?${new URLSearchParams(params).toString()}`;
}

export function b64url(buf) {
  const b = buf instanceof Uint8Array ? buf : new Uint8Array(buf);
  let s = "";
  for (let i = 0; i < b.length; i++) s += String.fromCharCode(b[i]);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function b64urlDecode(s) {
  const t = String(s).replace(/-/g, "+").replace(/_/g, "/");
  const bin = atob(t + "===".slice((t.length + 3) % 4));
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

function pemOrB64(s) {
  if (!s) throw new Error("signing key not configured");
  const body = String(s)
    .replace(/-----[^-]+-----/g, "")
    .replace(/\\n/g, "")
    .replace(/\s+/g, "");
  return b64urlDecode(body.replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, ""));
}

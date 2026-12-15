// node deploy/auth-worker/test.mjs
import assert from "node:assert/strict";
import { webcrypto as wc } from "node:crypto";
import worker, { b64url, b64urlDecode } from "./worker.mjs";

const { privateKey } = await wc.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"]);
const pkcs8 = Buffer.from(await wc.subtle.exportKey("pkcs8", privateKey)).toString("base64");
const env = {
  AUTH_BASE_URL: "https://auth.frogg.app",
  AUTH_STATE_SECRET: "test-state-secret-0123456789",
  AUTH_SIGNING_KEY: pkcs8,
  AUTH_DEV_PROVIDER: "1",
  GITHUB_CLIENT_ID: "gh-id",
  GITHUB_CLIENT_SECRET: "gh-secret",
};
const B = "https://auth.frogg.app";
const RT = "https://page.example.com/auth/callback";
const NONCE = "abcdefghijklmnop_1234";
const get = (p, e = env) => worker.fetch(new Request(B + p, { redirect: "manual" }), e);
const post = (p, form, e = env) =>
  worker.fetch(new Request(B + p, { method: "POST", body: new URLSearchParams(form) }), e);
const enc = new TextEncoder();
const signState = async (obj) => {
  const body = b64url(enc.encode(JSON.stringify(obj)));
  const k = await wc.subtle.importKey(
    "raw",
    enc.encode(env.AUTH_STATE_SECRET),
    { name: "HMAC", hash: "SHA-256" },
    false,
    ["sign"],
  );
  return `${body}.${b64url(await wc.subtle.sign("HMAC", k, enc.encode(body)))}`;
};
const pub = await (await get("/pubkey")).text();
assert.equal(b64urlDecode(pub).length, 32);
const pubKey = await wc.subtle.importKey("raw", b64urlDecode(pub), { name: "Ed25519" }, false, [
  "verify",
]);
async function checkAssertion(res, email, provider) {
  assert.equal(res.status, 303);
  const loc = new URL(res.headers.get("location"));
  assert.equal(loc.origin + loc.pathname, RT);
  const [p, s] = loc.searchParams.get("assertion").split(".");
  assert.ok(
    await wc.subtle.verify(
      { name: "Ed25519" },
      pubKey,
      b64urlDecode(s),
      new TextEncoder().encode(p),
    ),
  );
  const pl = JSON.parse(Buffer.from(b64urlDecode(p)).toString());
  assert.equal(pl.aud, "https://page.example.com");
  assert.equal(pl.nonce, NONCE);
  assert.equal(pl.iss, B);
  assert.equal(pl.email, email);
  assert.equal(pl.provider, provider);
  assert.equal(pl.exp - pl.iat, 300);
  assert.ok(Math.abs(pl.iat - Date.now() / 1000) < 5);
}
const q = `?return_to=${encodeURIComponent(RT)}&nonce=${NONCE}`;

// start page lists dev + github only, escaped, with CSP
let res = await get("/start" + q);
assert.equal(res.status, 200);
let html = await res.text();
assert.match(html, /Sign in to https:\/\/page\.example\.com/);
assert.match(html, /\/callback\/dev/);
assert.match(html, /Continue with GitHub/);
assert.doesNotMatch(html, /Google|Apple|Microsoft/);
assert.match(res.headers.get("content-security-policy"), /frame-ancestors 'none'/);
const formState = html.match(/name="state" value="([^"]+)"/)[1];

// dev flow end to end using the state from the page
await checkAssertion(
  await post("/callback/dev", { state: formState, email: "Dev@Example.com" }),
  "dev@example.com",
  "dev",
);

// dev hidden when flag off
html = await (await get("/start" + q, { ...env, AUTH_DEV_PROVIDER: undefined })).text();
assert.doesNotMatch(html, /callback\/dev/);
assert.equal(
  (
    await post(
      "/callback/dev",
      { state: formState, email: "a@b.co" },
      { ...env, AUTH_DEV_PROVIDER: "0" },
    )
  ).status,
  400,
);

// tampered / expired / wrong-provider state
const [b, s] = formState.split(".");
const tampered =
  b64url(
    enc.encode(
      JSON.stringify({
        ...JSON.parse(Buffer.from(b64urlDecode(b)).toString()),
        return_to: "https://evil.example/x",
      }),
    ),
  ) +
  "." +
  s;
assert.equal((await post("/callback/dev", { state: tampered, email: "a@b.co" })).status, 400);
const expired = await signState({
  return_to: RT,
  nonce: NONCE,
  provider: "dev",
  exp: Math.floor(Date.now() / 1000) - 1,
});
assert.equal((await post("/callback/dev", { state: expired, email: "a@b.co" })).status, 400);
const ghState = await signState({
  return_to: RT,
  nonce: NONCE,
  provider: "github",
  exp: Math.floor(Date.now() / 1000) + 60,
});
assert.equal((await post("/callback/dev", { state: ghState, email: "a@b.co" })).status, 400);

// bad return_to / nonce
for (const rt of [
  "http://page.example.com/cb",
  "javascript:alert(1)",
  "/relative",
  "ftp://x.y/",
  "https://u:p@x.y/",
]) {
  assert.equal(
    (await get(`/start?return_to=${encodeURIComponent(rt)}&nonce=${NONCE}`)).status,
    400,
    rt,
  );
}
for (const rt of [
  "http://localhost:8080/cb",
  "http://127.0.0.1/cb",
  "http://192.168.1.5:3000/cb",
  "http://10.0.0.2/cb",
]) {
  assert.equal(
    (await get(`/start?return_to=${encodeURIComponent(rt)}&nonce=${NONCE}`)).status,
    200,
    rt,
  );
}
assert.equal((await get(`/start?return_to=${encodeURIComponent(RT)}&nonce=short`)).status, 400);
assert.equal(
  (await get(`/start?return_to=${encodeURIComponent(RT)}&nonce=${"a".repeat(20)}<x>`)).status,
  400,
);

// escaping of origin (hostname cannot carry markup; ensure no raw injection anyway)
html = await (
  await get(`/start?return_to=${encodeURIComponent('https://x.example/"><script>')}&nonce=${NONCE}`)
).text();
assert.doesNotMatch(html, /<script>/);

// unconfigured provider rejected
assert.equal((await get("/start/google" + q)).status, 400);

// github: authorize redirect
res = await get("/start/github" + q);
assert.equal(res.status, 302);
const az = new URL(res.headers.get("location"));
assert.equal(az.origin + az.pathname, "https://github.com/login/oauth/authorize");
assert.equal(az.searchParams.get("redirect_uri"), "https://auth.frogg.app/callback/github");
const state = az.searchParams.get("state");

// github: callback with mocked fetch
const realFetch = globalThis.fetch;
const calls = [];
globalThis.fetch = async (u, init = {}) => {
  calls.push(String(u));
  if (String(u) === "https://github.com/login/oauth/access_token") {
    const body = new URLSearchParams(init.body);
    assert.equal(body.get("code"), "the-code");
    assert.equal(body.get("client_secret"), "gh-secret");
    return Response.json({ access_token: "tok", token_type: "bearer" });
  }
  if (String(u) === "https://api.github.com/user/emails") {
    assert.equal(init.headers.authorization, "Bearer tok");
    return Response.json([
      { email: "other@x.com", primary: false, verified: true },
      { email: "Me@GitHub.Example", primary: true, verified: true },
    ]);
  }
  throw new Error("unexpected fetch " + u);
};
try {
  await checkAssertion(
    await get(`/callback/github?code=the-code&state=${encodeURIComponent(state)}`),
    "me@github.example",
    "github",
  );
  assert.deepEqual(calls, [
    "https://github.com/login/oauth/access_token",
    "https://api.github.com/user/emails",
  ]);
  // unverified primary -> rejected
  globalThis.fetch = async (u) =>
    String(u).includes("access_token")
      ? Response.json({ access_token: "tok" })
      : Response.json([{ email: "me@x.com", primary: true, verified: false }]);
  res = await get(`/callback/github?code=c&state=${encodeURIComponent(state)}`);
  assert.equal(res.status, 400);
  assert.doesNotMatch(await res.text(), /gh-secret|tok/);
} finally {
  globalThis.fetch = realFetch;
}

// root redirect
res = await get("/");
assert.equal(res.status, 302);
assert.equal(res.headers.get("location"), "https://frogg.app/");

console.log("auth-worker: all tests passed");

// interop: the feedback-loop page server's verifier accepts a broker assertion
{
  const { verifyAssertion } = await import("../../.claude/skills/feedback-loop/scripts/auth.mjs");
  const st = await signState({
    return_to: RT,
    nonce: NONCE,
    provider: "dev",
    exp: Math.floor(Date.now() / 1000) + 600,
  });
  const r = await post("/callback/dev", { state: st, email: "x@y.com" });
  const a = new URL(r.headers.get("location")).searchParams.get("assertion");
  assert.deepEqual(verifyAssertion(a, pub, { aud: "https://page.example.com", nonce: NONCE }), {
    email: "x@y.com",
    provider: "dev",
  });
  assert.equal(
    verifyAssertion(a, pub, { aud: "https://evil.example.com", nonce: NONCE }).error,
    "wrong audience",
  );
}
console.log("auth-worker: interop ok");

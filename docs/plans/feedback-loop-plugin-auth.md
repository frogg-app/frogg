# Feedback-loop plugin and sign-in gating

> **Status: deferred.** The OAuth broker below is parked (to-do "feedback-loop plugin: real sign-in
> (OAuth) before release"). Pages currently use dev username/password logins managed in the plugin:
> scrypt hashes with a per-install salt in the plugin's settings data, copied to `<root>/auth/users.json`.
> `deploy/auth-worker` is untested against real providers and not deployed.

Goal: the feedback-loop skill becomes a Frogg plugin (`frogg.feedback-loop`, in `frogg-app/frogg-plugins`),
and published review pages can require sign-in. Users never create OAuth clients.

## Decision: a central auth broker, `auth.frogg.app`

Frogg registers one OAuth app per provider (Google, Apple, GitHub, Microsoft) and runs a stateless
Cloudflare Worker (`deploy/auth-worker`, same shape as `deploy/pair-worker`). Chosen over email magic
links because:

- No mail sending: no relay to run, no deliverability, spam or abuse handling, no per-send cost.
- Stateless: no KV or database. One signing key plus provider secrets as Worker secrets.
- One click for reviewers who already have a Google/Apple/GitHub/Microsoft session.
- Pages verify assertions offline with a pinned public key; the broker never learns page contents.

## Protocol

1. Page server: `GET /auth/login` shows the branded login screen. "Continue" sets an HttpOnly
   `fl_nonce` cookie and redirects to
   `https://auth.frogg.app/start?return_to=<origin>/auth/callback&nonce=<nonce>`.
2. Broker shows a provider picker naming the destination origin, runs the provider's OAuth code flow
   (state = HMAC-signed `{return_to, nonce, provider, exp}`), and only accepts a provider-verified email.
3. Broker redirects to `return_to?assertion=<a>`, where `a = b64url(payload) "." b64url(ed25519(payload))`
   and payload is `{iss, email, provider, aud: origin(return_to), nonce, iat, exp: iat+300}`.
4. Page server checks signature, `exp`, `aud` equals its own public origin, `nonce` equals the cookie,
   and the email is on the allowlist. It then sets `fl_session` (HttpOnly, SameSite=Lax, Secure on
   https; HMAC with a per-page secret; 14 days).
5. Public key: `GET https://auth.frogg.app/pubkey` (raw Ed25519, b64url). The plugin pins it in its
   defaults and lets the owner override it in Settings.

The `aud` binding stops an assertion minted for one site being replayed to another; the published
origin comes from the tunnel URL, not the request's Host header.

## Gating rules on a published page

- Gating on: everything except `/auth/*` needs a session. Loopback requests without
  `cf-connecting-ip` (local tools, the worker, forks) bypass it.
- Writes (feedback, uploads, replies, Lead chat, Confirm/Cancel, Mark done, Approve) record the
  signed-in email as the actor; Confirm stores `decidedBy`.
- Gating off: the old passphrase behaviour.

## Allowed users

- Settings: `allowedEmails` (comma-separated).
- "Sign in to add me": the plugin panel mints a one-time enrol token (10 min) and links to
  `<page>/auth/login?enrol=<token>`. The first successful sign-in with that token adds the email.

## Plugin

`frogg.feedback-loop` (daemon, apiVersion 2): settings (gating, allowlist, broker URL/key), a panel
listing pages with status/URL and the enrol link, a "publish page" form (vfl.env path, port, tunnel,
app name, worker), and commands to start/stop pages. It vendors the skill's server, page and tools and
runs the server, the feedback worker and a Cloudflare quick tunnel per page as child processes.

## One-off registrations (Frogg-owned)

See `deploy/auth-worker/README.md`: Google, Apple, GitHub and Microsoft OAuth apps with redirect
`https://auth.frogg.app/callback/<provider>`, an Ed25519 signing key, and a state HMAC secret.

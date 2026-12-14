# Frogg FL auth broker

Stateless Cloudflare Worker at `https://auth.frogg.app`. A published feedback-loop page sends the
reviewer to `/start?return_to=<origin>/auth/callback&nonce=<nonce>`; the broker runs an OAuth flow
and redirects back with a signed `assertion`. Protocol: `docs/plans/feedback-loop-plugin-auth.md`.

## One-off provider registration

| Provider  | Register                                                                                                                        | Redirect / return URL                       |
| --------- | ------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------- |
| Google    | Cloud Console > OAuth client, type "Web application"                                                                            | `https://auth.frogg.app/callback/google`    |
| Apple     | Services ID (Sign in with Apple enabled) + a Sign in with Apple key (.p8); verify domain `auth.frogg.app`                       | `https://auth.frogg.app/callback/apple`     |
| GitHub    | OAuth App                                                                                                                       | `https://auth.frogg.app/callback/github`    |
| Microsoft | Entra app registration, "Accounts in any organizational directory and personal Microsoft accounts", Web platform, client secret | `https://auth.frogg.app/callback/microsoft` |

A provider shows in the picker only when all its secrets are set.

## Keys and secrets

```sh
openssl genpkey -algorithm ed25519 -out auth-signing.pem
openssl rand -base64 48            # AUTH_STATE_SECRET

C="--config deploy/auth-worker/wrangler.toml"
npx wrangler secret put AUTH_SIGNING_KEY $C < auth-signing.pem
npx wrangler secret put AUTH_STATE_SECRET $C
npx wrangler secret put GOOGLE_CLIENT_ID $C        # and GOOGLE_CLIENT_SECRET
npx wrangler secret put MICROSOFT_CLIENT_ID $C     # and MICROSOFT_CLIENT_SECRET
npx wrangler secret put GITHUB_CLIENT_ID $C        # and GITHUB_CLIENT_SECRET
npx wrangler secret put APPLE_CLIENT_ID $C         # Services ID; also APPLE_TEAM_ID, APPLE_KEY_ID
npx wrangler secret put APPLE_PRIVATE_KEY $C < AuthKey_XXXX.p8
npx wrangler deploy $C
curl https://auth.frogg.app/pubkey                 # pin this in the plugin defaults
```

Rotating `AUTH_SIGNING_KEY` changes `/pubkey`; every page server must re-pin.

## Assertion format

`assertion = b64url(payload_json) "." b64url(ed25519_sig)`; the signature covers the ASCII
bytes of the first (b64url) part, as in JWS.

```json
{
  "iss": "https://auth.frogg.app",
  "email": "lowercased@example.com",
  "provider": "google",
  "aud": "https://page.example.com",
  "nonce": "<from /start>",
  "iat": 1700000000,
  "exp": 1700000300
}
```

Verify: Ed25519 with the raw 32-byte key from `GET /pubkey` (b64url), then `exp > now`,
`aud` equals your own public origin, `nonce` equals your `fl_nonce` cookie, email on allowlist.

## Test

`node deploy/auth-worker/test.mjs` (Node 22).

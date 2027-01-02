# The sandbox gateway

A small service on the computer that runs your Frogg sandboxes. It gives every public sandbox one link for
good, `https://sandbox.example.com/connect/<id>`, and passes each visitor on to the right sandbox. You need
a domain at Cloudflare (the free plan is enough), Docker, and one command.

## Set it up

With Node 20 or newer, from a checkout of this repository:

```sh
node deploy/sandbox-gateway/setup.mjs --host sandbox.example.com
```

`setup.mjs` and `gateway.mjs` need nothing else, so copying those two files works too.

It prints where to make a Cloudflare API token, asks for it, shows what it will do and waits for your yes.
Then it makes the tunnel and the DNS record and starts the service. The token needs:

| Permission                         | For                                                 |
| ---------------------------------- | --------------------------------------------------- |
| Account · Cloudflare Tunnel · Edit | the tunnel                                          |
| Zone · DNS · Edit                  | the gateway's name, and one for each public sandbox |
| Zone · Zone · Read                 | finding the domain                                  |

Limit it to the one domain. The gateway keeps the token, because it makes and deletes a DNS record for each
sandbox. It is in `guests/gateway/` in Frogg's data folder, where only you can read it.

- **Look first:** `--dry-run`. **Another token:** `--new-token`. **Update the service:** run it again.
- **Undo everything:** `--remove`.
- It never changes a DNS record that it did not make; it stops and says so.

## How it works

```
browser ── Cloudflare ── one tunnel ── gateway ─┬─ sandbox A
                                                └─ sandbox B
```

1. Two containers run on this computer: the gateway and `cloudflared`, both without rights and listening on
   the computer itself only.
2. Frogg tells the gateway each sandbox's port, with a key only the two have, and repeats it every 30 seconds.
   One it stops hearing about is forgotten after 90.
3. Cloudflare takes some two minutes to use a new name everywhere, so the gateway has two spare ones ready.
4. `/connect/<id>` sends the browser to `https://<id>-sandbox.example.com/`. Each sandbox needs a host name of
   its own: whoever is in one can change its page, which on a shared name could read the sign-ins of the
   others.
5. Stopped, or never there: the same "isn't running" page.

The sandbox's own name and password still guard it; the link alone opens nothing.

## Test

`node --test deploy/sandbox-gateway/test.mjs`

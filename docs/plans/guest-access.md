# Sandboxes: Frogg away from home, and guest access

Asked for in #frogg-app (2026-12-31). A guest signs in to the web client with a username and
password, sees one session or project, and can chat with its agent. Status: plan, nothing built.

## What exists

- `apps/daemon-rs/src/web_login.rs`: sign-in page, 30-day cookie, one shared password. A sign-in
  registers a device with the **owner** role (`device_store.rs`, op `login`), so it cannot be
  given to guests as it is.
- Roles (`authz.rs`) decide which requests a device may make, not which sessions they may name.
- The web client and the daemon listen on separate ports. Behind an https proxy the page connects
  back to the proxy's address, so a tunnel has to route both.
- Agents run as the daemon's user, with its files, network and provider sign-ins.

## Rules

1. The daemon enforces the limit. Hiding things in the client is presentation only.
2. Deny by default: a guest gets a short list of requests and events, each checked against the
   granted session or project. Anything new is refused until it is added.
3. A guest never prompts an agent that runs outside a sandbox. If the sandbox cannot start, the
   session does not start; there is no fallback to the host.
4. The sandbox gets only the sign-ins the owner picked for it. Anyone who can prompt its agent can
   read them, so the create dialog says so in red, with a warning that letting others use a
   subscription probably breaks the provider's terms. What the owner does then is their decision.
5. Off in every custom brand unless its manifest turns it on: `guestAccess.enabled` in `brand.json`,
   default `false`, set to `true` only in `brands/frogg/brand.json`. When off, the daemon refuses
   guest accounts, guest sign-in and the tunnel, and the client shows none of it. Neither
   `config.json` nor an environment variable can turn it on. A test builds the example brand and
   checks this.

## Main use (decided 2026-12-31, replaces anything below that disagrees)

The owner using their own Frogg and their own accounts from elsewhere. Giving someone else the login
is possible and left to the owner.

- Creating a sandbox picks the project, the providers, an account for each, and the models and
  highest effort allowed.
- **Sign-ins are copied in.** A chosen subscription account's credentials are copied from the host
  into the sandbox, where the provider's own unmodified CLI uses them. No provider sign-in there.
  They never go through the gateway, which stays API keys only.
- **One login.** Username and password on the web page is everything: it also registers the browser,
  so there is no pairing step, approval or second prompt.
- Sign-ins are copied once, at create. A provider that replaces its refresh token on use may then log
  the other copy out. This is known and accepted: do not add handling for it.
- No terminal sessions, workspace scripts or services in a sandbox: the daemon refuses them and the
  client hides them, which makes running a provider's CLI directly less likely. The agent keeps its
  own command tool, so it does not rule it out; that is accepted too.
- Model and effort limits on a copied sign-in are applied by the sandbox daemon, not the gateway, so
  someone running the CLI directly there can get round them (`enforced: false`).
- Removing a sandbox deletes the copies. A provider's sign-in may stay valid elsewhere until it
  expires, so the app says to sign out everywhere if the wrong person had access.

## Design: a guest gets a daemon of their own

Scoping one daemon would mean checking every request, reply and broadcast in it. Instead each guest
project runs in its own container with its own Frogg daemon, web client and a clone of the project.
The guest signs in to that daemon; nothing they reach has a path to the host's. This replaces
per-session scope checks. The owner adds the guest daemon as another host to chat alongside.

### Host side (`apps/daemon-rs/src/guests/`)

- Owner-only RPCs, each refused when the brand switch is off:
  `guests.list.request`, `guests.create.request`, `guests.remove.request`,
  `guests.set_password.request`, `guests.start.request`, `guests.stop.request`.
- `create` takes `{ username, password, projectPath,
  grants: [{ provider, account, models, maxEffort }], spendLimitUsd?, tunnel: bool }`. A guest is reported as `{ id, username, projectName, grants,
  spendLimitUsd, spentUsd, state: "starting"|"running"|"stopped"|"error",
error?, url?, createdAt }`. Passwords and keys are never returned or logged.
- Clone with `git clone --no-hardlinks` of committed work only; strip remotes and credentials.
- Docker: non-root, `--cap-drop ALL`, `no-new-privileges`, memory, CPU and pid limits, no Docker
  socket, no host paths except the clone and the guest's own state. Internal network: the only ways
  out are the model gateway and an allow-listed egress proxy. Host, LAN and metadata are blocked.
- No Docker, or any isolation step fails: the guest does not start.

Built (`feat/guest-host`), where it differs from or adds to the above:

- **No network at all** (`--network none`) instead of an internal one: on an internal network the host
  still answers on the bridge's address. The gateway, the egress proxy and the page are unix sockets,
  joined to loopback ports inside by `socat`. The root filesystem is read-only, and the container is
  read back from Docker and compared before it starts.
- The egress proxy opens port 443 of listed package registries, plus a provider's own hosts for a
  sandbox that holds its sign-in. Every address of a name must be public, and the connection goes to
  an address that was checked.
- The clone is of the checked-out branch only, made without `--local`, so amended or stashed commits
  stay out.
- A page without a tunnel is `http://<id>.localhost:<port>`, on the host itself only.
- `account` is `key:<provider>` (`agents.providers.<id>.env` in `config.json`), a sign-in account's id,
  or `guest`. `provider.account.list.request` with `includeKeyAccounts: true` lists the keys;
  `authKind` is `apiKey`, `local` or `subscription`. `params.noCost: true` marks a free local server and
  `params.api` (`anthropic`, `responses`, `chat`, `gemini`) settles a provider with several keys.
- With a spending limit: the price must be known, web search and linked files are off, and each
  request holds the most it can cost before it is sent.
- The daemon needs Linux, Docker, a user that is not root, 4 GB of free disk and the image
  `frogg-sandbox:<version>` from `deploy/docker/sandbox/build.sh` (`FROGG_SANDBOX_IMAGE` names another).
- OpenCode is refused for now: version 1.19.6 stops answering once it has a plugin, and Frogg gives
  every OpenCode server one.

Fixed addresses (`feat/sandbox-fixed-address`): the owner connects a domain of their own once per
computer, and a sandbox with a public link then gets `<address>.<domain>` for good.

- `guests.domain.{get,connect,cancel,disconnect}.request`, owner-only and behind the same switch, answer
  `{ state: "none"|"waiting"|"failed"|"connected", domain, link?, reason?, left }`. `connect` runs
  `cloudflared tunnel login`; `link` is the page to approve it on, and is as secret as the certificate.
- `guests.create` takes `address`, one label. A name in use answers
  `{ guest: null, taken: { address, suggestion } }`; an existing DNS record is never overwritten.
- Everything is in `<FROGG_HOME>/guests/cloudflare/`, owner-only, with a `HOME` of its own for
  `cloudflared`: `~/.cloudflared` is never read. Frogg records each tunnel it makes and deletes only
  those, and only DNS records that point at them. `guests.remove` and `disconnect` say in `left`
  what could not be deleted.
- Without a domain, or after disconnecting, a sandbox has a quick link, new at every start.
- Or the sandbox gateway (`deploy/sandbox-gateway/`): a small service in Docker on the same computer, which
  passes every sandbox's traffic on from one Cloudflare tunnel. Its `setup.mjs` makes the tunnel, the DNS
  record and the containers from a Cloudflare API token, and writes `<FROGG_HOME>/guests/connect.json`
  (`{ url, host, key }`, owner-only). The daemon then tells it each sandbox's port at the start and every 30
  seconds, opens no tunnel itself, and the sandbox is at `https://<host>/connect/<id>` for good. That link
  opens `https://<id>-<host>/`: each sandbox has an origin of its own, because whoever is in one can change
  its page. The gateway holds the token and makes and deletes that name's DNS record. Cloudflare needs some
  two minutes to use a new name everywhere, so it has two spare ones ready, and a new sandbox takes its id
  from there. `guests.domain.*` answer `connect: host` when it is used; a connected domain goes first.
- A sandbox is `running` once its public address answers five times in a row, or fails after 180 seconds. One that ran
  when the daemon stopped starts again with it, on the newest older image if this version has none.
  A failed start is tried again after 5, 15, 60 and then 300 seconds, unless retrying cannot help.
- Not proven without a real domain: that the certificate may read the domain's name and delete DNS
  records. If it may not, setup or removal says so.

Known limits:

- No disk quota without root. Free space is checked every second and the files every 15 seconds or
  more; a sandbox can still fill the disk between two checks, until it is stopped and removed.
- Whoever prompts the agent can change everything the sandbox writes: its chats, its device list and
  the page itself. A new password does not hold against someone who did; a new sandbox does.
- Registries and a provider's hosts can carry data out. The kernel is the host's.

### Model gateway

- One per guest, outside the container. It holds the real key; the container gets a random token
  that only works on that gateway.
- It enforces the models, the highest effort and the spending limit on each request, because a
  guest can run the provider's CLI directly. Unknown paths, models and fields that raise effort are
  refused.
- Works for every provider Frogg runs, not only Claude, through one adapter per API shape: Anthropic
  Messages, OpenAI Responses and Chat Completions (Codex, OpenCode, Pi and any compatible or local
  server) and Gemini. An adapter knows where model, effort and usage sit; without one a provider
  cannot be offered to guests. A grant is a list of `{ provider, account, models, maxEffort }`.
- `account` is an API key, a local model server, or the guest's own sign-in inside the container
  (nothing stored on the host). A copied host sign-in is the third kind (see Main use). Terms read on
  2026-12-31: Anthropic and OpenAI forbid making an account available to anyone else, GitHub limits
  a login to one person, and Google forbids using Gemini CLI's sign-in through other software.

- First providers: Claude, Codex, Antigravity (in place of Gemini CLI, which Google is retiring),
  OpenCode and Pi. A guest's own sign-in bypasses the gateway: the spending limit does not apply,
  the guest daemon alone applies the model and effort limits (`enforced: false`), and egress opens
  only to that provider's hosts.

### Guest daemon (same binary, `FROGG_GUEST_CONFIG=<file>`)

- Sign-in takes a username and password. The device is named after the username and gets the
  `developer` role, never `owner`; the username is reported in `server_info.guest = { username, grants }`.
- Model and effort lists show only what is allowed. Page and daemon share one port, for the tunnel.
- Nobody is an owner in there. The daemon password, local token, claiming, pairing, relay, Hub,
  connector, plugins and Companion are off. So are terminals, workspace scripts, `!command`, loops and
  the setup and teardown commands in `frogg.json`; the agent keeps its own command tool.

The config file (JSON; an unknown key, or anything that cannot be held to, stops the start):

```json
{
  "username": "anna",
  "passwordHash": "scrypt$16384$8$1$<salt>$<hash>",
  "projectPath": "/workspace/app",
  "grants": [
    {
      "provider": "claude",
      "models": ["claude-sonnet-5"],
      "maxEffort": "medium",
      "gatewayUrl": "http://gateway:8080",
      "gatewayToken": "..."
    },
    {
      "provider": "codex",
      "models": ["gpt-6"],
      "maxEffort": "high",
      "login": "copied"
    },
    {
      "provider": "antigravity",
      "models": ["gemini-4-pro"],
      "maxEffort": "low",
      "login": "guest"
    }
  ]
}
```

- Set `<PREFIX>_GUEST_CONFIG` (`FROGG_GUEST_CONFIG` works in every build) and restart the daemon after
  a change. A new username or password signs every device out.
- `models`: names exactly as that provider's model picker has them, the default first. OpenCode and Pi
  names are `vendor/model`. `maxEffort`: `off`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max` or
  `ultracode`.
- Each grant has either `gatewayUrl` with `gatewayToken`, or `login`.
- `gatewayUrl` is the gateway's root. The CLIs add `/v1/messages`, `/v1/responses`,
  `/v1/chat/completions` or `/v1beta/models/...`. Optional `api` (`anthropic-messages`,
  `openai-responses`, `openai-chat`, `gemini`) overrides what the vendor name implies for OpenCode and
  Pi. Claude, Codex, Antigravity, OpenCode and Pi can use a gateway. Antigravity accepts plain http only
  on the same machine, and with `maxEffort` below `medium` its models must name their level
  (`gemini-4-pro-low`). Copilot, Cursor and Oh My Pi cannot.
- `login: "copied"`: credential files the host put in place once, at create, in the daemon user's home:
  `.claude/.credentials.json`, `.codex/auth.json`,
  `.gemini/antigravity-cli/antigravity-oauth-token-unified`, `.local/share/opencode/auth.json`,
  `.pi/agent/auth.json`. The CLI renews them, so they must be writable. One that is missing, or over
  with nothing to renew it, is reported on the provider and on the next message.
- `login: "guest"`: only Claude, Codex and Antigravity, whose sign-in commands work without a terminal.
  `guest.provider_login.start`, `.get`, `.submit_code` and `.cancel` (`.request`, with `provider`, and
  `code` for `submit_code`) answer `{ provider, state: "idle"|"running"|"done"|"failed", output, error }`;
  `output` is what the command printed. `provider.account.sign_out.request` works for
  `default:<provider>` of such a grant only.
- `server_info.guest.grants` has `provider`, `models`, `maxEffort` and `login` when there is one.
- `POST /login` takes `{ username, password }` and answers 201 with the device's credential. Ten
  failures in five minutes block an address, or the username, for one minute; a browser that signed in
  before is counted on its own. Behind a tunnel set `daemon.trustedProxies` to its address, or every
  visitor shares one.
- Optional `extends`, `label` and `command` add a provider that is not built in, as in `config.json`.

### Client (`apps/client`)

- Owner: "Share" in the session menu opens the create dialog (guest name and password, then per provider
  its account, models and highest effort, spending limit); Devices lists guests with their link, spend and Remove.
- Guest (`server_info.guest` present): no rail, settings, host switcher or project list.

## Consequences

- A session already running on the host cannot be handed over with chat: it has to start again in
  the sandbox. Sharing it view-only stays possible without one.
- The clone's history and files are readable by the guest, so secrets committed to the project are
  too. Untracked files such as `.env` are not copied.

## Order

Brand switch, guest sign-in, host lifecycle and gateway, client, then the tunnel button. The switch
stays off for Frogg too until a security review has passed.

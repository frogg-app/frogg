# Guest access: one session, in a sandbox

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
4. No reusable secret goes into the sandbox: anyone who can prompt the agent can have it print
   whatever it can read.
5. Off in every custom brand unless its manifest turns it on: `guestAccess.enabled` in `brand.json`,
   default `false`, set to `true` only in `brands/frogg/brand.json`. When off, the daemon refuses
   guest accounts, guest sign-in and the tunnel, and the client shows none of it. Neither
   `config.json` nor an environment variable can turn it on. A test builds the example brand and
   checks this.

## Parts

1. **Guest accounts.** Username, scrypt password hash, grant (session or project), optional
   expiry, revoked flag. Sign-in mints a device with a new `guest` role, tied to that account and
   named after the username. Removing the guest revokes its devices and closes live connections.
   Keep the existing failed-attempt limiter, keyed by username as well as address: behind a
   tunnel many visitors may share one address.
2. **Scope checks.** Filter inbound requests, replies (lists, search, history) and every outbound
   stream, including the native broadcasts. Files, terminals, settings, plugins, companion, other
   sessions and HTTP file routes are refused. Test every message type against a guest.
3. **Sandbox.** A container per guest project on Linux: non-root, no added capabilities, no Docker
   socket, memory, CPU, process and disk limits. It holds a clone of the project, never the
   original checkout, a git worktree (those point back into the main repository) or the daemon
   home. The owner reviews and merges the result. Bubblewrap is on the test host, but AppArmor
   blocks its network isolation there, so it cannot be the only option. macOS and Windows later.
4. **Network.** Block the host, the LAN and cloud metadata addresses; allow the model provider and
   a chosen list such as package registries.
5. **Model access.** A proxy outside the sandbox adds the key. Per-guest spending limit.
6. **Guest view.** No rail, settings, host switcher or project list: the session, its composer and
   a sign-out. The owner sees guests under Devices.
7. **Tunnel.** Page and daemon behind one address, then start and stop `cloudflared` from Frogg.
   The tunnel ends when the last guest is removed.

## Consequences

- A session already running on the host cannot be handed over with chat: it has to start again in
  the sandbox. Sharing it view-only stays possible without one.
- The clone's history and files are readable by the guest, so secrets committed to the project are
  too. Untracked files such as `.env` are not copied.

## Order

The brand switch first, then scope checks and guest accounts, then the guest view (view-only sharing works here), then sandbox,
network and model proxy (chat works here), then the tunnel button. Chat stays off until the
sandbox parts and a security review are done.

## Open

- Whose model account guests use: a separate API key with a spending limit (recommended), or the
  host's signed-in subscription, which the provider's terms may not allow to be shared.

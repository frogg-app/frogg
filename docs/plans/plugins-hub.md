# Plugins hub

Writeup of the abandoned `feat/plugins-redesign` branch (last commit `8c33c0114`, 2026-12-13).
That branch was 446 commits behind `frogg-next` and has been deleted. Its SHAs are kept in the
branch backup. This page records what it set out to do, so the work can be rebuilt on current code.

## Problem

The Plugins panel is a flat list. Installing, updating, reviewing permissions and finding what a
plugin adds to the app all happen in different places, or nowhere. You can't see at a glance which
plugins are host plugins and which are client plugins, which have updates, or which have remote
control on.

## Goals

1. **One hub for everything about plugins**: what is installed, the catalog and pending updates.
2. **One page per plugin**: what the plugin is, what it can do, what it adds, and how to remove it.
3. **Clear trust signals**: permissions grouped by risk, remote control called out, and consent on
   install and on any update that asks for more.
4. **Owner policy in Settings**: one switch that turns remote control off for every plugin, an
   auto-update mode, and a default install target.

## Hub (Plugins tool)

- Header: a search field, **Add source** and **Refresh**.
- Tabs: **Installed**, **Browse** (the catalog) and **Updates**.
- Target filter: **All**, **Host** or **Client**. Hybrid plugins show once, under their host half,
  with a "Host + client" chip.
- A compact **card grid**. Each card has a letter icon in a stable tint per plugin id, the name,
  version and target, and status chips:
  Disabled, Error, Remote control on, Can use remote control, Host + client, Update {version},
  Dev link, Built in, {n} panels.
- Card actions: Install / Update / Open panels / Review.
- Empty states: plugins off for this build, nothing installed, no updates, no sources.
- Browse has a "For this client" section, with a hint that client plugins run sandboxed on this
  device.

## Install and update consent

- Installing opens a consent dialog: target, source, version and the permissions requested,
  grouped by risk. The button reads **Grant and install**.
- An update that asks for capabilities beyond those already granted goes back through consent,
  listing only the new ones, or "new permissions the catalog doesn't list". The button reads
  **Grant and update**.
- Auto-update never applies an update that needs new permissions.

## Plugin detail page

Opens from a card, keyed by `(target, id, tab)`. It has these tabs:

- **Overview**: version, source, status, install date, features and last error, plus an About
  section and the plugin's client half when it is hybrid.
- **Sessions**: the sessions labelled `frogg.createdBy = plugin:<id>` on that host, drawn by the
  session list's own rows. Shows when the plugin has `agent.manage` or already owns sessions, with a
  count of those that need approval or failed. The label is for display only, never a permission.
  A session opens inside the Plugins tool, beside a list of only that plugin's sessions (on phones,
  over the tab). The Plugins icon has a turning ring while any plugin's session works.
- **Settings**: the plugin's own settings.
- **Permissions**: groups for "Always granted", "Reads" and "Acts on your behalf". Remote control
  has its own switch, explained, and is greyed out when the build or the owner forbids it. Note:
  everything else is granted at install, so uninstalling is the only way to revoke it.
- **Panels & commands**: the panels, commands and session actions the plugin contributes (from
  `plugins.get_contributions`) that it has not put on tabs of its own (`contributes.tabs`), with "Enable the plugin to open its panels" when it is disabled.
- **Logs**: status, the last error and the plugin's own output as it happens. Hosts too old to
  stream it get a note that output goes to the daemon log.
- **Danger zone**: Uninstall (removes the plugin, its settings and its tokens) or Unlink for dev
  links (the source folder stays).

## Settings › Plugins

- **Policy**
  - **Allow remote control**: an owner master switch. When it is off, no plugin may act for people
    outside Frogg, whatever the plugin's own switch says.
  - **Auto-update plugins**: Off, Built-in sources, or All.
  - **Install new plugins on**: Host, Client or Ask. This is a device preference, and it sets the
    target Browse opens on.
  - "Update this host to change plugin policy" when the daemon is too old.
- **Sources**: the list of sources, with Add source.
- **Installed plugins**: a short list linking to each plugin's page.

## Protocol and daemon (what the branch added)

- A plugin policy read/write RPC (`remoteControlAllowed` and `autoUpdate` mode), stored in the
  plugin state store, gated by permissions and advertised in `server_info` features.
- The plugin service honours the owner switch: effective remote control = build allows AND owner
  allows AND plugin allows.
- The auto-update loop respects the mode and skips updates that need new permissions.
- These must now land in `apps/daemon-rs` as well as `packages/server`, plus `crates/frogg-protocol`.

## What frogg-next has

Built in `c5d2860a1`, then checked against a live Rust daemon.

- **Hub**: Installed, Browse and Updates tabs, target filter, search, cards with chips and their
  Update / Open panels / Review actions. Opening the hub reads the sources, since the host only
  knows about updates after that. Browse keeps its own target, seeded from Settings.
- **Plugin page**: every tab above, with Danger zone left out for plugins the build preinstalls.
  Client plugins have Overview, Sessions, Permissions, Panels & commands and Danger zone.
- **Consent**: permissions grouped by risk with remote control marked, for installs and for
  updates that ask for more, on the host and on this client.
- **Settings › Plugins**: policy, sources and links to each plugin's page.
- **Logs**: `plugins.get_logs` (`pluginLogs` in `server_info` features, owner only). The plugin
  host keeps the last 500 lines per plugin in memory; a read with `waitMs` waits for the next one.
  It carries `ctx.log` calls and the host's lines about the plugin, not raw `console` output.
- **Live check**: `apps/client/e2e/plugins-live.mts` runs the whole flow on desktop and phone sizes
  against a scratch daemon and a signed fixture repository. `apps/client/e2e/plugin-sessions.mts`
  covers the Sessions tab and hidden plugin sessions.

### Still open

- Linking a local plugin folder has no UI here; use `frogg plugins` on the host. Linked plugins do
  show, and can be unlinked.
- Settings a client plugin declares have no form on its page.
- The brand default `brand-repos` updates brand sources only, so the official repository needs
  **All**. The option is labelled "Brand sources" to say so.

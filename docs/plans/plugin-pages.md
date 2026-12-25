# Plugin pages: a plugin's own UI as a real page

Status: built. B's security review is done and its findings are fixed (see its threat model). Client: `apps/client` (Rust/Leptos). Host: `apps/daemon-rs`.

## The problem

A host plugin with something to manage has only declarative panels, and the app stacks them all in
one narrow column. The Protofrogg plugin (status, setup steps, people and their roles, live
activity) is the example that prompted this. Its owner's verdict on Plugins › Protofrogg ›
Panels & commands: works, but looks awful.

What is on screen there now:

- Four panels in one column, max 880px, the rest of the window empty. Everything is one long scroll.
- Each panel's title sits above content with the same title, next to a large "Refresh panel" button.
- A form of selects puts each label, description and full-width select on separate lines, so ten
  people fill several screens. Its Save is at the far end.
- Commands are listed by title and raw id, but nothing there runs them.

Plugin views (`contributes.views`) already let a plugin draw its own UI in a sandbox, but a host
plugin can't use them for this. Read from the code at 4e4ae4c33:

| #   | Gap                                                                                                                                                                                              | Where                                                                        |
| --- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ---------------------------------------------------------------------------- |
| 1   | A host plugin's page never shows its views. `PanelsTab` renders only `PluginPanels`; `PluginView` is used only by `ClientPanels`, on the "This client" page.                                     | `views/panels/plugins_detail.rs`                                             |
| 2   | The client half of a dev-linked hybrid plugin can't run. `HybridClient` stops at "Dev-linked plugin: its client half is not installed from a source", since there is no `repoUrl` to fetch from. | `views/panels/plugins_client.rs`                                             |
| 3   | A view is a 320px-high box, opened by a button, above the panels. Its document is `overflow: hidden`.                                                                                            | `panels-more.css` `.pn-plugin-view-frame`, `plugins/sandbox.rs` `document()` |
| 4   | A view isn't told the theme, so it can't match the app or follow a switch.                                                                                                                       | `plugins/bootstrap.js` `buildCtx`                                            |
| 5   | A view has no way to copy text (opaque origin, no clipboard permission) or to open the plugin's Settings tab.                                                                                    | `plugins/bridge.rs`                                                          |

All five were confirmed by running them. A sixth turned up while building: a client plugin's page
was redrawn whenever the plugin saved a setting, which would have restarted its view.

## What to build

### A. Views are pages

- A plugin with views gets one tab per view on its page, first in the tab bar, titled with the
  view's title. The first view is the default tab when the plugin is opened.
- The view's tab uses the full width and the height that is left under the tab bar. It scrolls
  inside itself. The 880px limit stays for the other tabs.
- Same on phone widths: full width, no nested boxes, no second title bar or close button.
- When a view can't run on this device (client half not accepted, failed, older plugin), the tab
  says so in one line with the button that fixes it, and the declarative panels remain reachable.
- When a plugin has a running view, its panels move behind "Panels & commands" as now. Nothing is
  shown twice.
- `ClientPanels` uses the same page instead of the button and inline box.

As built:

- A view's tab id is `view:<id>`, so a view can't replace a built-in tab. Opening a plugin from its
  card asks for no tab, which means its first view, else Overview. Links that name a tab still
  open that tab.
- On a view the 880px limit, the panel's padding and the remote-control banner go (the banner stays
  on every other tab), and on phones the plugin's header too, since the crumb names it.
- `ctx.view.close()` goes back to the plugin list.
- A client half at another version than the host's doesn't run its views; the tab offers the update.

### B. The client half of a dev-linked plugin

- The host offers the linked plugin's client entry to the app: manifest, source and a hash, only for
  plugins that are dev-linked, and only the file named by `entry.client` inside the link's folder
  (no path from the caller, no symlink out of it, a size limit).
- The app runs it only after the user accepts it on this device, with the capability list shown, as
  for an install. The page says it is unsigned and comes from this host.
- Acceptance is kept per host, plugin id and capability set. New code after a relink runs without
  asking again only while the capabilities are the same or fewer; more capabilities ask again.
- Same sandbox, same CSP, same `bridge::check` as signed plugins. Unlinking removes it.
- Two hosts can link the same id with different code, and a signed copy may be installed as well.
  Never run one host's code against another host. Decide and test this case.
- Gate it behind a feature flag in the host's features, so an older host or client keeps today's
  behaviour.

This is the security-sensitive part: a host can then send code to the app. Get it reviewed
separately, and write the threat model in the PR.

As built:

- The request is `plugins.dev.get_client.request { id }`, answered with
  `{ client: { manifest, source, sha256 } }`, and the feature is `pluginDevClient`. Only the Rust
  daemon has them (`NATIVE_INBOUND`, not the shared protocol). It needs the same as
  `plugins.rpc.call`: `workspace.write` and at least a developer device. A Hub can't ask for it.
- There was no size limit for a single file, only for a whole download, so the client entry gets its
  own: 4 MiB, checked on the host and in the app.
- `not_found` means not linked, on which the app forgets the acceptance. A host that is still
  starting, or that has a link whose manifest it can't read, answers `not_active` instead, so a
  restart doesn't make the app ask again.
- The app (`plugins/dev.rs`) keeps the code in memory only. It stores, per saved host, daemon id and
  plugin id, the accepted capabilities and the settings the plugin saved there. An unlink or
  forgetting the host removes both, so linking again asks again. Editing the linked folder reloads
  it without asking, while it wants no more than was accepted.
- **Two hosts, one id:** only the active host's code runs, and each host is accepted separately.
  Switching hosts stops one before the other is asked for. A linked half's `ctx.rpc.call`, and calls
  to it, are refused unless its own host is the active one.
- **A signed copy as well:** while the active host links the id, the signed copy of that hybrid
  plugin is stopped, also when the linked one isn't accepted. It starts again on another host or
  after an unlink. The two don't share settings. A signed `client`-scope plugin with the same id is
  never replaced: the linked half doesn't run, and its page says why.
- The manifest and the source are read from the folder together, so new code never comes with the
  manifest of an earlier version. A link the Node host runs is read again when that host reloads it.
- Accepting and stopping reach every open window at once, through the `storage` event. A setting
  saved in one window reaches the others without restarting the plugin there.
- The host's rule on linking holds for the app's own build too (`dev::allowed`): a stable version, or
  a brand with `plugins.developerMode` set to `forbidden`, never asks a host for linked code. The
  brand is read at build time from `FROGG_BRAND_DIR` (`apps/client/ui/build.rs`).
- "Unsigned, from <host>" stays next to the plugin's name while its code runs here, also on phones.
  Overview has a button to stop running it on this device.

#### Threat model

What is new: a host the user has paired can send code that runs in the app. Until now the app ran
only code that a trusted source had signed.

| Threat                                                        | What stops or limits it                                                                                                                                                                                                                                                               |
| ------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| A host sends code nobody asked for                            | Nothing runs before the user accepts that plugin from that host on that device, with its capabilities shown. An offer alone shows no dialog.                                                                                                                                          |
| Accepted code changes to something hostile                    | It can. It runs without asking while it wants no more than was accepted, and the dialog says so. It stays within the sandbox, its CSP and the accepted capabilities. More asks again.                                                                                                 |
| The code reaches the app, its storage or the other hosts      | Same sandbox as signed plugins: opaque origin, own CSP, every call through `bridge::check`. `rpc.call` goes to the sending host only, and to the same plugin id.                                                                                                                      |
| One host's code runs against another host                     | Halves are keyed by saved host and daemon id, stopped on a switch, and each call checks that its host is the active one. A saved host refuses a daemon with another id.                                                                                                               |
| A host replaces a plugin the user installed from a source     | A signed `client`-scope plugin always wins. A signed hybrid copy is only set aside while that host is active, and its settings aren't shared.                                                                                                                                         |
| A sandbox under one copy uses the grants of the other         | A sandbox remembers which copy it was started for, and its calls are refused once another copy takes the id.                                                                                                                                                                          |
| A client reads other files from the host                      | The caller sends only an id. The path is the loaded manifest's; the resolved file must be a regular one inside the linked folder. Links out, `..`, absolute paths and big files are refused.                                                                                          |
| A viewer or a Hub reads the code of a plugin being worked on  | Needs a developer device; never granted to a Hub.                                                                                                                                                                                                                                     |
| The code calls the app's native bridge (desktop, Android)     | The bridge and the key its calls need exist in the main frame only. Android and Windows add native scripts to every frame, so the app builds with a patched wry (`apps/client/vendor/wry`) whose main-frame scripts do nothing in a subframe, also in a blank frame the plugin makes. |
| Code without `network` sends data out by moving its own frame | On the web `frame-src 'self' data:` on the app's page: in a header from both daemons, and in `index.html` itself, for any other server. A `data:` page it moves to keeps the plugin's own CSP. In the Linux app `frame-src` allows only the frame's own document.                     |
| A frame that moves gets the shell to open the browser there   | WebKitGTK and macOS ask the shell about frames as if the window moved. It refuses and opens nothing (`navigation` in `windows.rs`); before, it passed the address to `open_external_url`. The app's links don't go that way.                                                          |
| Code without `network` names a host to connect to (Linux app) | WebKit looks up and connects to a `<link rel=preconnect>` whatever the CSP says. The app turns that feature off in its WebView. Where it can't (WebKitGTK before 2.42), client plugins don't run.                                                                                     |
| The menu on a plugin's link opens or downloads it (Linux app) | The native menu ignores the sandbox. The app takes the items that open or download an address out of it, in every window; copying a link stays.                                                                                                                                       |
| The frame's scheme counts as the app (desktop)                | It is registered in wry, not Tauri, so its pages are foreign to `is_local_url` and every command is refused, even to one with the bridge and the key.                                                                                                                                 |
| Code without `network` moves to the document that has it      | It can, but the document is fixed and the plugin's code is gone from it. It takes code only from its parent, the app, which sends it once, so the plugin's other frames can't hand it any.                                                                                            |
| A stopped plugin keeps running in another window              | Every window follows the stored acceptance.                                                                                                                                                                                                                                           |
| A host sends linked code to an app that shouldn't run it      | Stable builds, and brands that forbid developer mode, never ask for it and refuse to accept it.                                                                                                                                                                                       |
| The page passes itself off as Frogg's                         | As for signed views, it fills its tab only. The app's own header above it names the plugin and says it is unsigned.                                                                                                                                                                   |

What remains:

- A plugin accepted with `network` can reach any address this device can, as a signed one can.
- Accepting trusts the host, not one version of the code: whoever can write to the linked folder, or
  controls the host, decides what runs next within the accepted capabilities. The sandbox and the
  capability list are the only limits.
- WebRTC isn't covered by any CSP the browsers enforce: in Chromium and WebKit, code without `network`
  can still reach a STUN server of its choice, and so send out a little data. This holds for signed
  plugins too. The Linux app's WebKitGTK has no WebRTC; WebView2 on Windows does.
- On the web in WebKit (Safari, and every browser on iOS), `<link rel=preconnect>` gets past the CSP:
  code without `network` can send a little data out in host names. A page can't turn it off. Chromium
  applies the policy to it. The Linux app is covered above; whoever turns macOS on has to deal with it.
- The browser's own menu on a link in a plugin's frame works as on any page, on the web.
- Client plugins don't start in the Windows, macOS and Android apps. On Android the shell also
  refuses their frame's `data:` address. Whoever turns one on must keep the rows above true there.
- On Android the plugin's frame does have wry's `window.ipc`, and on Linux WebKitGTK's raw message
  handler behind it: both give it to every frame, and Tauri takes a message on it for the window's
  own page. Tauri drops messages without the key, so on that path the key is the only guard; no
  frame is given it. The checks are `apps/client/e2e/android-frames.mjs` and `plugin-desktop.mts`.
- On the web a frame may move to the app's own address (`'self'`), so data in that URL reaches the server the
  page came from.
- The hash only catches damage in transit. The host computes it, so it proves nothing about origin.
- The file is resolved and then opened. Someone who can change the linked folder in between could
  swap it for a link, but they can already put any file they can read into the folder.

#### In the desktop apps

The web's `data:` frame takes on the CSP of the page it is in, and the desktop app's `script-src`
stops its bootstrap. As built (`plugin-frame/`, `src-tauri/src/plugin_frame.rs`):

- The shell serves the frame's document from a scheme of its own, `frogg-plugin:`, with its own CSP
  as a header plus `sandbox allow-scripts`. The document is fixed. Its path says only whether the
  plugin has `network` and which look it starts in; anything else is an empty 404. The plugin's code
  still comes over the `MessagePort`, so `sandbox.rs`, `bootstrap.js` and `bridge::check` are the
  same as on the web, where the frame is still the `data:` one.
- The app page's CSP changes in one place: `frame-src` goes from `'self' data:` to
  `frogg-plugin://localhost` alone.
- **Why not a hash** of the bootstrap in the app's `script-src`: the frame would run its bootstrap
  and then fail on the plugin's code, which it imports from a `blob:`. Allowing that means allowing
  it for the app's own page.
- **Why not Tauri's own way to register a scheme:** `is_local_url` counts every such scheme as the
  app, so a page of it may call every command. The scheme is registered in the vendored wry instead
  (`set_frame_protocol`). Tried both ways: a `frogg-plugin:` page that has the bridge and the key is
  refused this way, and allowed the other.
- **One switch:** `runs_on` in `plugin-frame/src/lib.rs`. Off, there is no scheme, the page's CSP is
  as before, and a plugin says at once that it doesn't run here. It is on for Linux only. Windows and
  macOS need `e2e/plugin-desktop.mts` to pass in the real app first; the Windows address
  (`http://frogg-plugin.localhost`) is there but has never run.

### C. What a view is given

Additive, each present only when supported, so a plugin can check for it:

```ts
ctx.theme?: {
  scheme: "dark" | "light";
  tokens: Record<string, string>;          // resolved values, keys without the leading --
  onChange(fn: (theme) => void): { dispose(): void };
};
ctx.ui.copyText?(text: string): Promise<boolean>;   // ui.contribute; only from a view, max 20 000 characters
ctx.view.openSettings?(): void;                     // the plugin's own Settings tab
```

- `tokens` holds the documented colour, shape, type and motion tokens in `styles/THEMING.md`,
  resolved (no `var()` or `color-mix()` referring to something the sandbox lacks).
- The same tokens are also set as CSS variables on the view's `:root`, with `color-scheme` and
  `data-scheme`, before the plugin's code runs, and updated on a theme switch. A view that uses
  `var(--panel)` then matches without any code.
- Copying needs a recent click or key press inside the view; the app does the write. If that can't
  be told reliably from outside the frame, show a toast each time something is copied.
- Update `packages/protocol/src/plugins/api-v1.ts` or its v2 equivalent, the generated files and
  `packages/plugin-api/README.md`. `bootstrap.js` says it is a verbatim copy shared with another
  client: keep both in step or correct the comment.

As built, names and shapes as above:

- `tokens` also has the spacing scale (`sp-1` … `sp-6`, `row-h`). The list is `VIEW_TOKENS` in
  `apps/client/ui/src/theme/tokens.rs`. Tokens a theme leaves unset (most `dur-*`) are absent, so
  give those a fallback. Values are what the browser computes: no `var()`; a `color-mix()` can
  remain, but only of literal colours. `corners` and `ornaments` are attributes, not values, and
  aren't sent.
- The view's `body` starts with the app's text colour, font and size on a transparent background, and
  the document scrolls (`#root` still has the frame's height). The app's web fonts don't load in the
  sandbox, so `--font-body` falls to the next family in its list; loading them would need a wider
  CSP.
- `copyText` resolves `false` without a recent click or key press in the view, and rejects empty
  text or more than 20 000 characters. From outside the frame the app can only see that the frame
  has focus and that the page was used in the last few seconds. A click in the app followed by the
  view taking focus looks the same, so the app always shows a toast on a copy.
- `openSettings` is absent for client-scope plugins, which have no Settings tab.
- The app says what it offers in `init` (`info.supports`, `info.theme`). The Expo client sends
  neither, so all three stay absent there. A test compares the two bootstrap copies.

### D. Declarative panels look right too

For the plugins that don't draw their own page. No manifest changes needed:

- Lay panels out as cards in a responsive grid: two columns when there is room, one when not.
  Forms and long markdown may span the full width.
- "Refresh panel" becomes a small icon button with that label for screen readers.
- Drop a markdown panel's first heading when it repeats the panel's title.
- A form made only of short fields (select, boolean, number) puts label and description on the
  left and the control on the right, on one row, stacking on narrow widths. Save stays in view and
  is enabled only when something has changed.
- Commands get a Run button.

As built:

- A form with more than three fields, and markdown with a table, a code block or over 600 characters,
  spans both columns. So does a card that would be alone in its row.
- Save waits for a change only when the plugin sent `values` with the form. A form without them asks
  for input ("Create invite"), and its defaults may be right as they are.
- Commands follow the panels. Session actions are listed there without Run, since they need a
  session. Run shows the plugin's answer in a toast, as in the command palette.
- A plugin that changes its badge no longer redraws the tab, which would drop unsaved edits.

## Not in scope

- Running plugin code outside the sandbox, or relaxing its CSP.
- New declarative panel kinds. If C lands, plugins that need more draw it themselves.
- The Expo UI in `apps/ui`, beyond keeping the shared bootstrap in step.

## Order

A and C first, as they help signed hybrid plugins at once. Then D. B in its own PR.

## Done when

- A fixture hybrid plugin with a view opens straight into its page, filling the panel at desktop
  and phone widths, in every built-in theme, and follows a theme switch without reloading.
- The same plugin dev-linked asks once on the device, runs, picks up changed code after a relink,
  asks again when it wants more, and is gone after an unlink.
- The host refuses to hand out client code for a plugin that isn't dev-linked, and any file other
  than the entry.
- An older host with the new client, and an older client with the new host, behave as today.
- Browser tests cover the above, and the PR has before and after screenshots of a plugin with four
  panels (markdown, markdown, form of ten selects, list) and of one with a view.

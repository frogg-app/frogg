# Frogg Next changelog

Short notes for each Frogg Next release, newest first.

## Unreleased

- Files plays video (MP4, MOV, WebM, MKV) and sound (MP3, M4A, WAV, FLAC, OGG), and shows PDFs, fonts
  and more pictures: HEIC, TIFF, AVIF, BMP and ICO. Video and sound can be up to 200 MB.
- Themes with a dark and a light version are one card, drawn half and half. Choose Dark or Light above
  the list.
- Layout sits with the themes in Settings and no longer changes with your colours: keep Theme's own, or
  pick one layout for every theme. The layout you use now carries over.
- In the Dock layout the list is a floating sidebar with round corners, and goes soon after the mouse
  leaves it. In Settings, Files, Source control and other tools it stays, with the page beside it.
- Settings and other fixed-width pages are centred in the layouts with a centred conversation, tools
  along the top or no list beside them.
- Every theme was checked for readability and reach. Code comments, hints on highlighted rows and
  unselected tabs are easier to read, and no scaled text is smaller than 10 px.
- The rail no longer opens again over the list right after you pick a tool.
- Names cut short in the session list and Inbox show in full on hover, small buttons are easier to hit,
  and switches and fields in Settings have names for screen readers.
- The Sidebar layout leaves more room for sessions in shorter windows.
- Midnight opens in Islands, Forest in Top bar, Dawn in Dock and Phosphor in Workbench.
- Drag the lines between panes to resize the session list, the changes and terminals pane and the
  conversation. Each layout remembers its sizes; double-click a line to reset it.
- The rail can stay icons only, with no opening on hover (the button at its foot, or Settings →
  Appearance → Rail). Keeping the slim rail open no longer covers the list.
- In the Workbench layout, the changes pane scrolls instead of running under the status bar.
- Theme studio (Settings → Appearance → Create a theme): describe a theme and an agent on your host
  makes it, or set colours, shapes and layout by hand. You see it on a separate page with sample
  data, in desktop, tablet and phone size, and your app changes only when you choose Use this theme.
- Seven new layouts: Top bar, Session tabs, Workbench, Control room, Islands, Dock and Right hand.
  Every theme can use every layout, and Settings shows a drawing of each.
- You can make your own layouts in the studio, and plugins can add layouts as well as themes.
- The sidebar layout, which Claude uses, lists Sessions, Archive and Inbox instead of hiding them.
  The Command palette layout has a menu of all tools.
- The changes and terminals pane shows only beside a conversation, no longer beside Settings.
- An archived session opened from Archive has a Restore button. It brings the session back, checkout
  included, and opens it ready to carry on.
- Archive lists the sessions you used last first, and can sort by when they were archived, oldest
  first, name, project or size. Shelved ones are in the same list.
- History in the session list shows its sessions again in the Clean list look, which left them blank,
  and can be sorted too.
- Frogg Workers can pair a PC with a short code: type the host's address and the code in Frogg Worker.
  That also approves the PC. Needs Frogg Worker 0.8.8.
- Workers have an Update button when a newer Frogg Worker is out, from 0.8.8 on. They still update by
  themselves too.
- The list of workers shows which version each one runs.
- The Linux app can install Frogg Worker on this PC, start it and pair it, like the Windows app.
- Frogg Workers draws the jobs each worker was sent over the last 24 hours. Plugins can use such lines
  in their lists.
- Four new themes: Midnight, Forest, Dawn and Phosphor.
- Appearance has a colour picker for each colour override, and overrides now stay with the theme
  they were set on. Copy JSON exports the active theme; paste edited JSON to add a theme of your own.
- Hint text is easier to read in Material, High Tech and Blue Tech, and Material's selection tint is
  cyan like its accent, not blue.
- The web client is off by default on new installs. The host's page has a Web client card to turn it
  on, choose who can open it and give it a password. Hosts that already start it keep doing so.
- With that password set, browsers get a sign-in page and need no pairing.
- Frogg opened over https connects to its host over TLS by itself, instead of failing with
  "Transport error" until you turned TLS on.
- A plugin's page lets you pick its version, older ones included, and keep it there. From a terminal:
  `frogg plugins update <id> --version <version>`, with `--pin` or `--unpin`.
- Frogg Workers, a new plugin, lends a Windows PC to your agents for browser, compile and CI jobs.
  Jobs run in Windows Sandbox and hold back while you use the PC. The Windows app can install it, and
  update it with one button under Install.
- Frogg Workers shows bars for each worker's CPU, graphics card, memory and disk. Plugins can use such
  bars in their lists. Workers have to be updated to 0.6.0 to send them.
- Items in a plugin's list can show details, links and their own buttons beside the list. Those that
  need you, such as build tools with terms to accept, are marked.
- Labels in a plugin's list can have a colour, so installed, failed and needs-terms look different.
- Plugins can ask a question with buttons. It stays up until someone answers, and an answer in one
  app clears it in the others. The Plugins and Inbox icons count it, and the Inbox can answer it.
  Their passing notifications now show too, and lists in plugin panels can have labelled buttons
  and update by themselves.
- Plugins can add environment variables to agents that start from then on. Frogg Workers uses it to
  open the browsers of agents' scripts on a lent computer.
- An archived chat opened from Search has an Unarchive button, which recreates its worktree when that
  was removed. It can also be read when its folder is gone.
- A slash command sent right after a clean cut runs. The summary goes along with your next message
  instead, or is dropped by `/clear`.
- Switching sessions no longer hangs. Opening a chat with thousands of messages held up every
  other session on the host for seconds, their live output included.
- Pinned sessions have their own Pinned group at the very top of the list, across all your hosts.
- An open chat keeps following new messages: a tap, or content shrinking, no longer stops it.
- A chat says when it isn't connected, is still loading, or is up to date again, and tries again
  when the latest messages fail to load.
- Scrolled up in a chat, a button takes you to the latest and says when there are new messages.
- The message about a host short of CPU or memory shows after 10 seconds of it, and goes away once
  the host recovers.
- The Inbox points out forgotten sessions: stuck ones, and idle worktrees to merge or clean up.
- Rust build output in a Frogg worktree goes after 2 idle days, or half a day when the disk is low
  on space, even while its workspace is open. `daemon.buildOutputRetentionDays: 0` turns it off.
- Storage shows how long an open worktree has been idle instead of "in use".
- A turn that ends past the context limit (400k tokens) is followed by a clean cut, instead of the
  provider's early autocompact. Choose per provider in Settings → Host → Sessions.
- Claude's default model shows which one it is: Default (Opus 5.6).
- `frogg ci watch` waits for a GitHub build without spending tokens, and a session that waits for one
  says so, with the build's progress.
- An automatic clean cut shows above the composer while it runs, and messages sent meanwhile wait
  for the new conversation.
- Starting many agents at once no longer holds up a Linux host that uses a lot of memory.
- Agents that were working when the daemon updates or restarts on Linux carry on afterwards. systemd
  killed the daemon before it could note which ones to resume.
- On Linux the service restarts at once when the daemon is killed, instead of up to 30 seconds later.
- Claude runs straight from the daemon, without a Node process in between.
  `FROGG_RS_NATIVE_CLAUDE=0` goes back.
- Claude is told again to link files with their full path, so tapping one opens it.
- Terminal on a phone: drag to scroll, and a word the keyboard corrects is replaced instead of typed
  twice.
- Toasts sit at the top right and slide down.
- A compaction shows as one row, and leaves none when it is stopped or fails.

## 1.8.0-next.30 — 2026-12-24

- The host's page shows CPU and memory per agent (Linux hosts), with advice on what to do.
- A message tells you when a host is short of CPU or memory.
- Limits for agents: build jobs, lower CPU priority and worktree setups at once. On by default;
  remove `daemon.resources` from `config.json` before downgrading to 1.7.
- Motion starts off without a GPU and in scripted browsers, and pauses while the app is hidden.
- Desktop diagnostics show whether the GPU draws the app; host diagnostics gain a Memory section.
- Less CPU and memory use with many agents, in both the daemon and the app.

## 1.7.3-next.6 — 2026-12-16

- Fixes and stability.

## 1.7.3-next.5 — 2026-12-16

- Mention other agents with `@agent`; references render as chips that open the agent.
- Messages between agents show who sent them and line up by origin.
- One workspace per folder: a new session in a workspace's folder joins it.
- Right-click projects and sessions to copy their IDs.
- Providers install and sign in from one sheet.
- Material is the default theme for new users.

## 1.7.3-next.4 — 2026-12-15

- Messages from other agents appear as chat bubbles.
- Hosts can auto-archive idle agents after a set number of days (off by default).

## 1.7.3-next.3 — 2026-12-15

- Fixes and stability.

## 1.7.3-next.2 — 2026-12-15

- Mobile notifications preview the agent's last reply.

## 1.7.3-next.1 — 2026-12-15

- Display-menu toggles now apply to the Clean session list.
- Daemon updates find the install under a custom brand's folder.

## 1.7.2-next.2 — 2026-12-15

- Claude no longer shows a sent message twice after resuming.

## 1.7.2-next.1 — 2026-12-15

- Open the session working on a to-do straight from the board.
- Composer chips and usage meters fold to icons when space runs short.

## 1.7.1-next.1 — 2026-12-15

- New tasks board: drag cards between columns, details open in a side drawer.
- Subagents are back, nested under their session with a progress ring.

## 1.6.14-next.56 — 2026-12-13

- Providers install with their own installer when npm is missing.

## 1.6.14-next.55 — 2026-12-13

- Dictation works on macOS.
- Archive rows select with Shift or Ctrl-click; clicking a row opens it.

## 1.6.14-next.54 — 2026-12-12

- New sessions show progress while they are created.
- Archived sessions leave the sidebar, and opening a row no longer reconnects the host.
- Deploy over SSH now lives inside Add a host.

## 1.6.14-next.53 — 2026-12-12

- Claude connector: let Claude reach your daemon over the relay, with approval and revoke in Settings.
  - Also from the CLI: `frogg auth connector`.

## 1.6.14-next.52 — 2026-12-12

- Project cards open a project view, with back and forward navigation.

## 1.6.14-next.51 — 2026-12-12

- New sessions start in Auto permission mode.

## 1.6.14-next.50 — 2026-12-12

- Clean is the default theme, and the session list follows the theme.

## 1.6.14-next.49 — 2026-12-11

- Fixes and stability.

## 1.6.14-next.48 — 2026-12-11

- Fixes and stability.

## 1.6.14-next.47 — 2026-12-11

- Fixes and stability.

## 1.6.14-next.46 — 2026-12-11

- Fixes and stability.

## 1.6.14-next.45 — 2026-12-11

- Archiving an agent the daemon has forgotten removes its stale row.

## 1.6.14-next.44 — 2026-12-10

- Fixes and stability.

## 1.6.14-next.43 — 2026-12-10

- Projects are first-class: add one without a session, from a new Projects tab.
- Deploy Frogg to a host over SSH and authorize it with a pairing code.
- One-click themed Windows installer.

## 1.6.14-next.42 — 2026-12-10

- A usage meter shows context, session spend and plan limits at a glance.
- Copy and Retry under replies; Extended thinking and more models in the picker.
- New layouts and themes, including Material, Graphite and Blue Tech.

## 1.6.14-next.41 — 2026-12-10

- Fixes and stability.

## 1.6.14-next.40 — 2026-12-10

- Local agent notifications, with per-session mute; taps open the session.
- Plugins can run on this client and add commands and actions.
- Session, weekly and context meters in the composer.

## 1.6.14-next.39 — 2026-12-06

- Fixes and stability.

## 1.6.14-next.38 — 2026-12-06

- Fixes and stability.

## 1.6.14-next.37 — 2026-12-06

- New Archive and Storage tools: browse archived sessions and reclaim disk space.
- Switching chats is instant, and opening a session keeps the list order.
- Redesigned new-session dialog; Enter sends.
- Messages relayed from Discord show their author.

## 1.6.14-next.36 — 2026-12-05

- Fixes and stability.

## 1.6.14-next.35 — 2026-12-05

- Fixes and stability.

## 1.6.14-next.34 — 2026-12-05

- Message senders show in solo chats too, with a setting to hide them.

## 1.6.14-next.33 — 2026-12-04

- Chats show who sent each message.

## 1.6.14-next.32 — 2026-12-04

- Opening a chat on another host no longer crashes the app.

## 1.6.14-next.31 — 2026-11-29

- Fixes and stability.

## 1.6.14-next.30 — 2026-11-29

- Fixes and stability.

## 1.6.14-next.29 — 2026-11-29

- Frogg Next ships the new Rust client, and the Rust daemon is the default everywhere.
  - Brings the project-first sidebar, CI job cards, Gemini and image paste from earlier builds.

## 1.6.14-next.28 — 2026-11-28

- Project-first session sidebar, with distinct project colours.

## 1.6.14-next.27 — 2026-11-28

- Fixes and stability.

## 1.6.14-next.26 — 2026-11-28

- The chat keeps following new content while it streams.

## 1.6.14-next.25 — 2026-11-25

- Floating CI job cards with a progress ring.
- Android in-app updates install reliably.

## 1.6.14-next.24 — 2026-11-25

- Frogg Next appears as its own release stream.

## 1.6.14-next.23 — 2026-11-25

- Add Gemini from Settings; provider sign-in no longer hangs.
- On phones, swipe from the left edge to go back; attachments open a preview.

## 1.6.14-next.22 — 2026-11-25

- Paste, drop or attach images on Home, new sessions and Android.

## 1.6.14-next.21 — 2026-11-25

- Switch hosts from the title bar; owners can enable provider accounts in the app.
- Pairing advertises the right LAN address.

## 1.6.14-next.20 — 2026-11-18

- macOS window buttons sit centred in the title bar.

## 1.6.14-next.19 — 2026-11-18

- The desktop title strip is now a working title bar.

## 1.6.14-next.18 — 2026-11-18

- Fixes and stability.

## 1.6.14-next.17 — 2026-11-18

- Fixes and stability.

## 1.6.14-next.16 — 2026-11-18

- Menus stay inside the window, and styles load in the desktop app.

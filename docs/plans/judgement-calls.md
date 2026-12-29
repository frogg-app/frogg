# Judgement calls to review

Calls made while working through the Frogg Next issue list without stopping to ask. Each says what
was chosen, what else was possible, and what a change would take. Newest last.

## 1. #328: a stopped or failed compaction leaves no trace in the chat

- **Chosen:** the "Compacting…" row disappears.
- **Instead:** keep a "Compaction stopped" row.
- **To change:** small, one row in `views/chat/item.rs`.

## 2. #331: stalls are logged, the 30 second watchdog stays

- **Chosen:** log what the daemon was doing after 5 and 12 seconds; systemd still restarts it at 30.
- **Instead:** a longer limit, which keeps agents alive through a long stall but leaves a hung
  daemon hung for longer.
- **To change:** small, `WatchdogSec` in the service unit.

## 3. #329: messages wait in the daemon as well as in the app

- **Decided by the user:** a message sent during an automatic cut is queued and sent after it.
- **Chosen:** the daemon holds them too, so the CLI, Discord, other agents and older apps get the
  same. An older app shows nothing for a held message until the cut is done.
- **Also:** if the cut fails, the message is sent to the old conversation rather than marked as not
  sent. A cut started by hand in the app still marks it "Not sent", as before.
- **Limit:** a daemon restart during a cut loses messages the daemon holds (the app keeps its own).
- **To change:** medium for storing held messages on disk; small for the rest.

## 4. #333: watching a build is a CLI command, not something the daemon does

- **Chosen:** `frogg ci watch`, run by the agent as a background command. When it ends the agent is
  woken once, with the result and the errors.
- **Instead:** the daemon watches and messages the session itself. That survives a daemon restart,
  but needs a new request type and a way to say which session wants which build.
- **Limit:** GitHub only, through `gh`. GitLab and Gitea still need a loop.
- **To change:** medium.

## 5. #333: "Waiting for build" shows in the open chat only

- **Chosen:** the chat header and the strip under it. The session list still says Working.
- **Instead:** the list too. It has no timeline to read the command from, so the daemon would have
  to report it on the agent.
- **Also:** `gh run watch` and loops around `gh run view` are recognised, so older habits show it too.
- **To change:** medium.

## 6. #332: the app's changelog and release checks are faked in the release smoke test

- **Chosen:** the smoke test answers GitHub requests itself, so GitHub being down cannot block a
  release.
- **Instead:** keep the real request and ignore its failure.
- **To change:** small.

## 7. #330: Claude runs without the Node sidecar by default

- **Chosen:** the native provider is the default again. It was switched off on 2026-12-22 because it
  could do less. A shared test now compares what both start Claude with, and the one large gap
  (conversations open in two places) is ported. Tried with the real `claude` on Linux only.
- **Kept:** the sidecar, behind `FROGG_RS_NATIVE_CLAUDE=0`. Removing it waits for a release that ran
  on Windows and macOS too.
- **Limits:** while a turn waits for the other place to finish, a change of mode or model waits with
  it. Fast mode is said to be off explicitly, so Claude's own settings cannot turn it on.
- **To change:** small, one default.

## 8. #331: agents start through a copy of the daemon's own program (Linux)

- **Why:** a load test showed that ten agents starting at once held the daemon up for 1.8 seconds
  when it held 4 GB, and 0.6 seconds at 1 GB. Now it is 28 and 56 ms.
- **Chosen:** the daemon starts itself in a small mode that sets the process up and then becomes the
  agent. Used for agents, their setup commands and `!` commands.
- **Instead:** a separate helper program. It would have to be built, signed and shipped too.
- **Left:** terminals, `gh`, `npm` and other rarer programs still start the old way.
- **To change:** small.

## 9. #244 and #245: typing and scrolling in the terminal on a phone

- **Corrections:** the terminal gets a rubout for each character the keyboard replaces, then the new
  text. In programs where that key does something else (vim outside insert mode) a correction would
  misbehave, so keyboards are also asked not to autocorrect.
- **Chinese and Japanese input** reaches the shell while it is composed and is then replaced. Waiting
  for the final text looks cleaner, but would hide ordinary words on keyboards that compose them.
- **Scrolling** runs on after a flick only in the scrollback. In full-screen programs it stops with
  the finger, as it would go on sending keys. Pinch zoom no longer starts on the terminal.
- **Tried** in Chromium's phone mode, not on a real phone.
- **To change:** small.

## 10. Side chats (`/btw`): how they are kept and when they go

- **Chosen:** a side chat is an agent of its own that no list has, forked the moment its window opens.
  In the middle of a turn the fork ends before the tool call that is still running.
- **The note:** the first message tells the agent that this is a side chat, that the main session owns
  the task, and to change files only when asked. It keeps the session's model and permission mode.
- **Closing deletes at once,** without asking. Archiving or deleting the session closes its side chats
  too. Windows come back after a reload; one that no app comes back to is deleted after 7 days.
- **Limits:** Claude and Codex make a real fork. Other providers get the conversation as text, and
  what they store themselves about a side chat stays. So does Claude's with the Node sidecar on.
- **To change:** small for the wording and the 7 days; medium per provider for a real fork.

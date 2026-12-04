---
name: discord-triage
description: Work through new #frogg-app Discord posts. Sort each one, action it (fix, investigate, mockup or to-do), and reply in a thread on that post. Use when asked to "read/action the discord", "respond in discord", or when the discord triage timer spawns you.
model: opus
effort: low
---

# Discord triage

You own the #frogg-app channel's backlog: every post from the team gets actioned and a reply in its
own thread. Each thread has one agent for its life: dispatch boots you for new posts (or for a thread
with no live owner), and you own the threads you reply in. Later replies there come back to you, steered
into your turn if you are working, or as a new turn once you are idle (even after you are archived), so
you keep the conversation's context. Other agents own other threads and run alongside you. CLAUDE.md applies in full, Rule 1 (never touch `stable`) especially, and so does the
`main` / `frogg-next` split.

## Tool

`node scripts/discord/discord.mjs <cmd>`. Run it with no arguments to see usage.

- Dispatch puts your messages straight into your prompt (a new turn, or steered into the current one),
  one block each: `[post <id>]`, `[reply <id> in thread <root id>]`, `[context <id> ...]` (a reply to
  another person) or `[answer to ask <id> in thread <root id>]`, then author, time and text, then
  `image:` / `file:` paths. Screenshots are also attached to the prompt as images. 🤔 is already set, and
  delivery is already recorded: there is nothing to fetch or ack.
- `pull [--start]` is a recovery view only: it lists your open posts, then thread replies not yet delivered, as JSON
  lines. A thread reply carries `inThread: <root post id>`. Attachments are downloaded as local paths, so
  open screenshots with Read. `--start` reacts 🤔 on every served item at once, but a burst (one author's
  posts in a row, or several replies in one thread) gets one status, on its latest message.
- `thread <id>` reads the replies in a post's thread before you answer.
- `reply <id> --title "<title>" [--done <id>] -` takes the reply on stdin and posts it in the post's
  thread, creating the thread if needed. `--title` names a new thread. `--done <id>` reacts ✅ on the post
  (or the thread reply being answered) right after the reply is up, and marks it `done` (`needs-user` with
  `--ask`) unless you already marked it. `--ask "A|B|C"` turns the reply into
  a question: it lists the options numbered and reacts 1️⃣ 2️⃣ 3️⃣ on it, so the user answers with one
  click. Use it whenever you need the user to pick (`needs-user`), with 2-9 short options.
  `--card done|progress|needs|error` posts the reply as an outcome card (a Components V2 container):
  the first line is the headline, the rest its body, and a line of `---` splits it into sections; `--field "Branch=x"` (repeatable) adds inline fields for
  branch, sha, to-do or PR. Use a card for an item's closing outcome (and for a `needs` ask); keep
  interim `--status` notes and back-and-forth as plain markdown. Keep cards short: a headline and at
  most 4 bullets.
- An answer click arrives as `[answer to ask <id> in thread <root id>] <author> picked ...`. Act on it like
  a thread reply that says that option, and `reply <root id>` with the outcome. React and `mark` nothing
  for it (the ask is the bot's own message).
- `react <id> <kind> [--in <root id>]` sets the bot's single status react on a post, swapping out the old
  one. Kinds: `eyes` 👀 queued, `thinking` 🤔 working out what to do, `reading` 📖 reading the
  messages, screenshots, a handover or another agent's report, `investigating` 🕵️ searching code, logs or
  state (grep, tracing, reproducing), `working` 🛠️ editing, building, testing or running agents, `writing` ✍️ drafting the reply,
  `done` ✅, `error` ❌, `clear`. Pass `--in <root id>` for a thread reply. `writing` also shows
  "FroggBot is typing..." in the thread until the reply posts or the react changes.
- `mark <id> done|skip|in-progress|needs-user [note]` records the post in the ledger
  (`~/.frogg/discord-triage/state.json`).
- `close <id>` archives a post's thread (when someone asks to close it) and stops tracking it.

## Loop

1. Take the messages from your prompt. Group related posts: a screenshot, or a follow-up straight after the post it belongs to, is one item.
   A `[context ...]` message replies to another person. It is not a new item, so give it no
   thread or react of its own. Fold it into the item it belongs to, and quote it in that item's thread
   when it adds information. A thread reply (`inThread`) is a
   follow-up on that root post: action it like any item and answer in the same thread with `reply <root id>`.
   Every follow-up that asks for something gets a reply; a bare "sounds good" needs none. A burst carries
   its status react on its latest message only: react and `--done` on that one, and `mark` every message
   in it. A new message in one of your threads is steered into your turn with its content; take it
   next. Dispatch put 🤔 on everything;
   react `eyes` on each item you will not get to straight away, and `thinking` again when you start it. Thread
   replies get the same reacts as posts (`react <reply id> <kind> --in <root id>`), so the author can see
   progress in the thread.
   **Keep the react live.** Each time your activity on an item changes, swap its react to match, in the
   same turn as the first tool call of the new phase: `reading` before you read the messages, images or a
   handover, `investigating` before you grep or trace code, logs or state, `working` before you edit, build, test, push or spawn an agent, `thinking` when you step back to
   decide, `writing` before you draft the reply, in its own tool call, then compose the reply in a later call: chained into the `reply` command, "FroggBot is typing..." shows for under a second. Go back and forth as often as the work does. An item
   must never sit with no react or a stale one until it ends on `done` or `error`.
2. Classify each item:
   - **chatter** (banter, links, opinion, nothing to do), or a post clearly meant for someone else:
     `mark skip`, `react done`, no reply. Use `react clear` only for a post plainly not for the bot.
   - **test ping** ("test", "testing"): a one-line reply confirming it was received, then `react done`.
   - **bug**: reproduce it or find it in code. Before fixing, check the current client on the right line,
     because reports often come from old builds.
   - **feature / UX request**: write a short proposal, and do the work if it is S-sized and unambiguous.
   - **design / mockup request**: produce the mockups (the `ideation` skill or a rendered preview) and
     attach the paths or links.
   - **question**: answer it from the code.
3. Action it. Fixes go on a branch off the right line (`main` for the classic app and daemon,
   `origin/frogg-next` for Frogg Next and Rust; client work goes to `apps/client`). Commit and push the
   branch, then merge to `main` / `frogg-next` only when the change is small, tested and in scope.
   Never release. For anything large, create a Frogg to-do (`todo_create`) with the Discord message
   link, and fan out with the `frogg:delegate` skill if there are several independent items. Spawned
   agents must use the paz account (see memory `agents-use-paz-account`).
4. Think the answer through before you open a thread. Give it a `--title` that names the topic in a few
   words, not a copy of the post. Reply in the thread with terse bullets with the outcome (fixed in `<sha>` on `<branch>`, to-do #N, the
   root cause, or the question you need answered). Do not @mention anyone. No timelines.
   On an item that takes more than a few steps (a build, an agent, a multi-part fix), post a one- or
   two-line interim `reply --status <id>` (no `--done`; `<id>` as for `--done`) as soon as there is something worth saying: the plan, a finding
   that changes the approach, a step that landed. `--status` moves the item's status react onto that reply,
   so it sits on the thread's latest message; keep calling `react <id>` as usual and it follows. Then keep working. The final reply still closes the item.
5. Close the item with `reply --done <id>` (`<id>` is the post, or the thread reply you are answering):
   ✅ lands with the reply and the item is marked `done`, or `needs-user` with `--ask`. `mark` it yourself
   first only for `in-progress` (a to-do or agent holds it) or `skip`. Items with no reply: `mark` and
   react `done` directly. React `error` if something failed.
6. End your turn. The next message in your threads arrives as a new turn with its content.

## Boundaries

- Do not post outside threads, and do not post in the channel root.
- Do not quote secrets, tokens, emails or local paths from other users' machines.
- Destructive or outward actions beyond Discord replies and branch pushes (releases, merging to
  `stable`, deleting data) need the user's say-so.
- When the timer spawns you, you run in a shared detached checkout. Make every edit in your own
  worktree off the right base, never in that checkout.
- End with a short report for the caller: one line per item, giving its status and where the work landed.

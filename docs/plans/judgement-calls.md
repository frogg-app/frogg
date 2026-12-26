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

import { test } from "node:test";
import assert from "node:assert/strict";
import {
  classify,
  family,
  nudgeDue,
  fallbackDue,
  openRoots,
  permPick,
  planPerms,
  statusLine,
  threadEntry,
  lastUpdate,
} from "./watch.mjs";

const MIN = 60_000;
const agent = (id, status, extra = {}) => ({ id, status, labels: {}, ...extra });
const child = (id, parent, status, extra = {}) =>
  agent(id, status, { labels: { "frogg.parent-agent-id": parent }, ...extra });

test("family walks workers transitively", () => {
  const all = [
    agent("o", "idle"),
    child("w1", "o", "idle"),
    child("w2", "w1", "running"),
    agent("x", "running"),
  ];
  assert.deepEqual(
    family(all, "o")
      .map((a) => a.id)
      .sort(),
    ["o", "w1", "w2"],
  );
  assert.deepEqual(family(all, "gone"), []);
});

test("classify: approval beats working beats stopped; archived agents ignored", () => {
  assert.equal(classify([agent("o", "idle"), agent("w", "running")]), "working");
  assert.equal(
    classify([agent("o", "running"), agent("w", "running", { pendingPermissions: [{ id: "r" }] })]),
    "approval",
  );
  assert.equal(classify([agent("o", "idle")]), "stopped");
  assert.equal(
    classify([agent("o", "idle"), agent("w", "running", { archivedAt: "2026-01-01" })]),
    "stopped",
  );
});

test("statusLine rewrites the subtitle in place", () => {
  const c = "### 🛠️ Fixing it\n-# In progress · <t:1:R>";
  assert.equal(
    statusLine(c, "approval", 5000),
    "### 🛠️ Fixing it\n-# ⏳ Waiting on approval · <t:5:R>",
  );
  assert.equal(statusLine("### head", "stopped", 0), "### head\n-# ⏸ Stopped · <t:0:R>");
});

test("openRoots: open or held roots and roots of open thread replies, not closed ones", () => {
  const state = {
    ledger: {
      a: { agentId: "o", open: true },
      b: { agentId: "o", status: "in-progress" },
      c: { agentId: "o", status: "done", threadId: "t" },
      r: { agentId: "o", open: true },
      d: { agentId: "o", open: true, closed: true },
      e: { agentId: "o", status: "done" },
    },
    items: { r: { root: "c" }, e: { root: "a" } },
  };
  assert.deepEqual(openRoots(state).sort(), ["a", "b", "c", "r"]);
});

test("nudges at 10 then 30 minutes of quiet, then stop", () => {
  const t0 = Date.parse("2026-12-16T10:00:00Z");
  const e = {
    repliedAt: new Date(t0).toISOString(),
    nudge2At: new Date(t0 + 2 * MIN).toISOString(),
  };
  assert.equal(nudgeDue(e, t0 + 9 * MIN, "stopped"), null);
  assert.equal(nudgeDue(e, t0 + 10 * MIN, "stopped"), 10);
  assert.equal(nudgeDue(e, t0 + 10 * MIN, "working"), null);
  assert.equal(nudgeDue(e, t0 + 10 * MIN, "approval"), null);
  const n10 = { ...e, nudge10At: new Date(t0 + 10 * MIN).toISOString() };
  assert.equal(nudgeDue(n10, t0 + 20 * MIN, "stopped"), null);
  assert.equal(nudgeDue(n10, t0 + 30 * MIN, "stopped"), 30);
  const n30 = { ...n10, nudge30At: new Date(t0 + 30 * MIN).toISOString() };
  assert.equal(nudgeDue(n30, t0 + 45 * MIN, "stopped"), null);
  assert.equal(nudgeDue(e, t0 + 3 * 60 * MIN, "stopped"), null, "long-quiet items are left alone");
});

test("an update after a nudge starts the clock again", () => {
  const t0 = Date.parse("2026-12-16T10:00:00Z");
  const e = {
    repliedAt: new Date(t0 + 15 * MIN).toISOString(),
    nudge10At: new Date(t0 + 10 * MIN).toISOString(),
    nudge2At: new Date(t0 + 17 * MIN).toISOString(),
  };
  assert.equal(nudgeDue(e, t0 + 20 * MIN, "stopped"), null);
  assert.equal(nudgeDue(e, t0 + 25 * MIN, "stopped"), 10);
});

test("planPerms posts each request once and settles ones no longer pending", () => {
  const pending = [
    { agentId: "o", request: { id: "r1" } },
    { agentId: "w", request: { id: "r2" } },
  ];
  assert.deepEqual(
    planPerms(pending, {}).post.map((p) => p.request.id),
    ["r1", "r2"],
  );
  const perms = { "o:r1": { msgId: "m1" }, "x:r9": { msgId: "m9" }, "y:r8": { outcome: "done" } };
  const plan = planPerms(pending, perms);
  assert.deepEqual(
    plan.post.map((p) => p.request.id),
    ["r2"],
  );
  assert.deepEqual(plan.gone, ["x:r9"]);
});

test("permPick reads the listener's rewritten custom_id", () => {
  const row = (a, b) => [{ type: 17, components: [{ type: 1, components: [a, b] }] }];
  assert.equal(
    permPick(row({ type: 2, custom_id: "ask:0" }, { type: 2, custom_id: "ask:1" })),
    null,
  );
  assert.deepEqual(
    permPick(row({ type: 2, custom_id: "ask:0:alice" }, { type: 2, custom_id: "ask:1" })),
    { allow: true, user: "alice" },
  );
  assert.deepEqual(
    permPick(row({ type: 2, custom_id: "ask:0" }, { type: 2, custom_id: "ask:1:bob" })),
    { allow: false, user: "bob" },
  );
});

test("openRoots: a reply delivered after the thread's last mark reopens it", () => {
  const ledger = {
    c: {
      agentId: "o",
      status: "done",
      at: "2026-12-16T10:00:00Z",
      deliveredAt: "2026-12-16T10:05:00Z",
    },
    r1: { status: "done", at: "2026-12-16T10:06:00Z" },
    d: {
      agentId: "o",
      status: "done",
      at: "2026-12-16T10:00:00Z",
      deliveredAt: "2026-12-16T10:05:00Z",
    },
  };
  assert.deepEqual(openRoots({ ledger, items: { r1: { root: "c" } } }), ["d"]);
  assert.deepEqual(openRoots({ ledger, items: {} }).sort(), ["c", "d"]);
});

test("openRoots: a thread with an open progress card is open even if marked needs-user", () => {
  const state = {
    ledger: {
      p: { agentId: "x", threadId: "t", status: "needs-user", at: "2026-01-01T00:00:00Z" },
    },
    progressCard: { t: "m1" },
  };
  assert.deepEqual(openRoots(state), ["p"]);
});

test("nudgeDue: a stopped owner is woken after 2 minutes", () => {
  const at = Date.parse("2026-01-01T00:00:00Z");
  const e = { repliedAt: new Date(at).toISOString() };
  assert.equal(nudgeDue(e, at + 3 * 60e3, "stopped"), 2);
  assert.equal(
    nudgeDue({ ...e, nudge2At: new Date(at + 3 * 60e3).toISOString() }, at + 4 * 60e3, "stopped"),
    null,
  );
});

test("fallbackDue: posts once, 5 minutes after an unanswered wake", () => {
  const at = Date.parse("2026-01-01T00:00:00Z");
  const e = {
    repliedAt: new Date(at).toISOString(),
    nudge2At: new Date(at + 2 * 60e3).toISOString(),
  };
  assert.equal(fallbackDue(e, at + 5 * 60e3, "stopped"), false);
  assert.equal(fallbackDue(e, at + 8 * 60e3, "stopped"), true);
  assert.equal(fallbackDue(e, at + 8 * 60e3, "working"), false);
  assert.equal(
    fallbackDue(
      { ...e, stopPostAt: new Date(at + 8 * 60e3).toISOString() },
      at + 9 * 60e3,
      "stopped",
    ),
    false,
  );
});

test("classify: an owner missing from the list (archived by the reaper) is stopped", () => {
  assert.equal(classify([]), "stopped");
});

test("threadEntry counts replies in the thread as updates", () => {
  const state = {
    ledger: {
      r: { agentId: "a", deliveredAt: "2026-01-01T00:00:00Z" },
      x: { at: "2026-01-01T00:20:00Z" },
    },
    items: { x: { root: "r" } },
  };
  const e = threadEntry(state, "r");
  assert.equal(lastUpdate(e), Date.parse("2026-01-01T00:20:00Z"));
  assert.equal(nudgeDue(e, Date.parse("2026-01-01T00:23:00Z"), "stopped"), 2);
  assert.equal(
    fallbackDue(
      { ...e, nudge2At: "2026-01-01T00:10:00Z" },
      Date.parse("2026-01-01T00:30:00Z"),
      "stopped",
    ),
    false,
  );
});

test("openRoots: a delivery answered by a reply is closed", () => {
  const ledger = {
    r: {
      agentId: "a",
      status: "done",
      at: "2026-01-01T00:00:00Z",
      deliveredAt: "2026-01-01T00:07:00Z",
      repliedAt: "2026-01-01T00:10:00Z",
    },
  };
  assert.deepEqual(openRoots({ ledger }), []);
  ledger.r.repliedAt = "2026-01-01T00:05:00Z";
  assert.deepEqual(openRoots({ ledger }), ["r"]);
});

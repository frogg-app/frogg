import { test } from "node:test";
import assert from "node:assert/strict";
import { joinedReplies, joinNote } from "./batch.mjs";

const item = (agentId = "a") => ({ root: "100", agentId });
const reply = (id) => ["100", { id }];

test("a reply joins the unanswered one before it", () => {
  const state = { items: { 101: item() }, ledger: {} };
  assert.deepEqual(joinedReplies(state, [reply("102")], "a"), ["101"]);
});

test("replies delivered together are one message", () => {
  assert.deepEqual(joinedReplies({}, [reply("101"), reply("102")], "a"), ["101"]);
});

test("an answered reply, and anything before it, stays separate", () => {
  const state = {
    items: { 101: item(), 102: item(), 103: item() },
    ledger: { 102: { status: "done" } },
  };
  assert.deepEqual(joinedReplies(state, [reply("104")], "a"), ["103"]);
  state.ledger[103] = { status: "needs-user" };
  assert.deepEqual(joinedReplies(state, [reply("104")], "a"), []);
});

test("a reply with a progress card, an ask, another thread or another owner is not joined", () => {
  const one = (extra, v = item()) =>
    joinedReplies({ items: { 101: v }, ...extra }, [reply("102")], "a");
  assert.deepEqual(one({ statusOn: { 101: {} } }), []);
  assert.deepEqual(one({ asks: { 101: {} } }), []);
  assert.deepEqual(one({}, { root: "99", agentId: "a" }), []);
  assert.deepEqual(one({}, item("b")), []);
});

test("the root post is never joined, and no replies join nothing", () => {
  assert.deepEqual(joinedReplies({ items: { 100: item() } }, [reply("102")], "a"), []);
  assert.deepEqual(joinedReplies({}, [], "a"), []);
});

test("the note names every joined reply", () => {
  assert.match(joinNote(["101", "102"]), /\[reply 101\], \[reply 102\]/);
});

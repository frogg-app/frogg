import { test } from "node:test";
import assert from "node:assert/strict";
import {
  answerItem,
  askQuestion,
  cardFor,
  mergeParts,
  onBehalfOf,
  prompts,
  relayItem,
  whoOf,
} from "./relay.mjs";

const alice = whoOf({ id: "111", username: "alice", global_name: "Alice" });
const bob = whoOf({ id: "222", username: "bob" });
const part = (who, line, images = []) => ({ who, lines: [line], images });
const opts = { head: "HEAD", foot: "FOOT", relay: true };

test("whoOf prefers the Discord display name", () => {
  assert.deepEqual(alice, { id: "111", name: "Alice" });
  assert.deepEqual(bob, { id: "222", name: "bob" });
});

test("onBehalfOf is the protocol shape, clipped to its limits", () => {
  assert.deepEqual(onBehalfOf(alice), {
    source: "discord",
    externalId: "111",
    displayName: "Alice",
  });
  assert.equal(onBehalfOf({ id: "1", name: "x".repeat(200) }).displayName.length, 80);
});

test("adjacent messages from one person merge, order kept", () => {
  const runs = mergeParts([
    part(alice, "a1"),
    part(alice, "a2", ["img"]),
    part(bob, "b1"),
    part(alice, "a3"),
  ]);
  assert.deepEqual(
    runs.map((r) => [r.who.id, r.lines, r.images]),
    [
      ["111", ["a1", "a2"], ["img"]],
      ["222", ["b1"], []],
      ["111", ["a3"], []],
    ],
  );
});

test("one author: one prompt stamped with them", () => {
  const out = prompts([part(alice, "a1"), part(alice, "a2")], opts);
  assert.equal(out.length, 1);
  assert.equal(out[0].text, "HEAD\n\na1\na2\n\nFOOT");
  assert.deepEqual(out[0].onBehalfOf, onBehalfOf(alice));
});

test("a mixed burst goes out per author run, head first and foot last", () => {
  const out = prompts([part(alice, "a1", ["i1"]), part(bob, "b1"), part(alice, "a2")], opts);
  assert.deepEqual(
    out.map((p) => [p.text, p.onBehalfOf.externalId, p.images]),
    [
      ["HEAD\n\na1", "111", ["i1"]],
      ["b1", "222", []],
      ["a2\n\nFOOT", "111", []],
    ],
  );
});

test("a daemon without messageOnBehalfOf gets today's single unstamped prompt", () => {
  const out = prompts([part(alice, "a1", ["i1"]), part(bob, "b1")], {
    ...opts,
    relay: false,
  });
  assert.deepEqual(out, [{ text: "HEAD\n\na1\nb1\n\nFOOT", images: ["i1"] }]);
});

const msg = (id, username, extra = {}) => ({
  id,
  author: { id: `u${id}`, username },
  timestamp: "2026-12-16T10:00:00.000Z",
  ...extra,
});

test("relay items carry one entry per message, in prompt order, without the author id", () => {
  const post = relayItem("post", msg("1", "alice", { guild_id: "9" }), {
    text: "hi",
    threadId: "t1",
    threadTitle: "Title",
    images: ["/a.png"],
  });
  assert.deepEqual(post, {
    kind: "post",
    id: "1",
    threadId: "t1",
    threadTitle: "Title",
    channelName: "frogg-app",
    guildId: "9",
    author: "alice",
    time: "2026-12-16T10:00:00.000Z",
    text: "hi",
    images: ["/a.png"],
  });
  const reply = relayItem("reply", msg("2", "alice"), { text: "more", threadId: "t1" });
  const ans = answerItem(
    { askId: "3", author: "alice", label: "Yes" },
    { threadId: "t1", question: "Ship it?" },
  );
  assert.deepEqual(ans, {
    kind: "answer",
    id: "3",
    threadId: "t1",
    channelName: "frogg-app",
    author: "alice",
    picked: "Yes",
    question: "Ship it?",
  });
  const [out] = prompts(
    [
      { ...part(alice, "p"), items: [post] },
      { ...part(alice, "r"), items: [reply] },
      { ...part(alice, "a"), items: [ans] },
    ],
    opts,
  );
  assert.equal(out.text, "HEAD\n\np\nr\na\n\nFOOT");
  assert.deepEqual(out.onBehalfOf.items, [post, reply, ans]);
  assert.ok(!JSON.stringify(out.onBehalfOf).includes("authorId"));
});

test("relay items split per author run and are absent without relay", () => {
  const a = relayItem("post", msg("1", "alice"), { text: "a" });
  const b = relayItem("reply", msg("2", "bob"), { text: "b" });
  const parts = [
    { ...part(alice, "a"), items: [a] },
    { ...part(bob, "b"), items: [b] },
  ];
  const out = prompts(parts, opts);
  assert.deepEqual(
    out.map((p) => p.onBehalfOf.items),
    [[a], [b]],
  );
  assert.equal(prompts(parts, { ...opts, relay: false })[0].onBehalfOf, undefined);
});

test("relay items respect the schema limits", () => {
  const big = relayItem("post", msg("1", "x".repeat(200)), {
    text: "y".repeat(9000),
    threadTitle: "z".repeat(300),
  });
  assert.equal(big.author.length, 80);
  assert.equal(big.text.length, 8000);
  assert.equal(big.threadTitle.length, 200);
  assert.equal(onBehalfOf(alice, Array(60).fill(big)).items.length, 50);
});

test("an ask's question is its first non-empty line, headings stripped", () => {
  assert.equal(askQuestion("\n## Ship 1.7.4 now?\nDetails"), "Ship 1.7.4 now?");
  assert.equal(askQuestion("q".repeat(600)).length, 500);
});

test("questions and closing replies default to a card", () => {
  assert.equal(cardFor({ ask: true }), "needs");
  assert.equal(cardFor({ ask: true, done: true }), "needs");
  assert.equal(cardFor({ done: true }), "done");
  assert.equal(cardFor({ ask: true, actions: true }), "done");
});

test("an explicit card or --plain wins, and interim replies stay plain", () => {
  assert.equal(cardFor({ card: "error", done: true }), "error");
  assert.equal(cardFor({ plain: true, ask: true, done: true }), null);
  assert.equal(cardFor({}), null);
});

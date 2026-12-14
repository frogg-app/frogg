import { test } from "node:test";
import assert from "node:assert/strict";
import { mergeParts, onBehalfOf, prompts, whoOf } from "./relay.mjs";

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

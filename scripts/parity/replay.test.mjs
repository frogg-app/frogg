import assert from "node:assert/strict";
import test from "node:test";
import { WebSocketServer } from "ws";
import { firstDiff, loadTape, normalize, replayTape } from "./replay.mjs";
import { modeEnv } from "./run-parity.mjs";

const A = "11111111-1111-4111-8111-111111111111";
const B = "22222222-2222-4222-8222-222222222222";

test("normalize hides ids, timestamps and temp paths", () => {
  const a = normalize({
    agentId: "x1",
    createdAt: "2026-01-01T00:00:00Z",
    cwd: "/tmp/a",
    id: A,
    n: 1,
  });
  const b = normalize({
    agentId: "x2",
    createdAt: "2027-01-01T00:00:00Z",
    cwd: "/tmp/b",
    id: B,
    n: 1,
  });
  assert.equal(firstDiff(a, b), null);
  assert.match(
    firstDiff(normalize({ status: "idle" }), normalize({ status: "running" })),
    /\$\.status/,
  );
});

test("replay maps minted ids and flags differing answers", async () => {
  const wss = new WebSocketServer({ port: 0 });
  wss.on("connection", (ws) => {
    ws.on("message", (raw) => {
      const m = JSON.parse(raw.toString()).message;
      if (m.type === "create") {
        ws.send(
          JSON.stringify({
            type: "session",
            message: { type: "created", requestId: m.requestId, agent: B },
          }),
        );
      } else if (m.type === "get") {
        // Only answers correctly when the replayer substituted the live id.
        const status = m.agent === B ? "idle" : "unknown";
        ws.send(
          JSON.stringify({
            type: "session",
            message: { type: "got", requestId: m.requestId, status },
          }),
        );
      }
    });
  });
  const url = `ws://127.0.0.1:${wss.address().port}`;
  const s = (message) => ({ type: "session", message });
  const tape = loadTape(
    [
      { seq: 0, dir: "c2s", frame: s({ type: "create", requestId: "r1" }) },
      {
        seq: 1,
        dir: "s2c",
        frame: s({ type: "created", requestId: "r1", agent: A }),
      },
      {
        seq: 2,
        dir: "c2s",
        frame: s({ type: "get", requestId: "r2", agent: A }),
      },
      {
        seq: 3,
        dir: "s2c",
        frame: s({ type: "got", requestId: "r2", status: "idle" }),
      },
    ]
      .map((l) => JSON.stringify(l))
      .join("\n"),
  );
  assert.deepEqual(await replayTape(tape, { url, timeoutMs: 1000 }), []);

  tape[3].frame.message.status = "running";
  const problems = await replayTape(tape, { url, timeoutMs: 1000 });
  assert.equal(problems.length, 1);
  assert.match(problems[0], /status/);
  wss.close();
});

test("each rust mode turns on validation and only its own native flag", () => {
  assert.equal(modeEnv("node", {}).FROGG_TEST_RS_FRONT, "");
  const env = modeEnv("rust:terminals", {
    front: "/bin/front",
    protocolLog: "/x",
    record: "/r",
  });
  assert.equal(env.FROGG_RS_VALIDATE_PROTOCOL, "1");
  assert.equal(env.FROGG_RS_NATIVE_TERMINALS, "1");
  assert.equal(env.FROGG_RS_RECORD_DIR, undefined);
  assert.throws(() => modeEnv("rust:nope", { front: "/bin/front" }));
});

test("rust modes are judged against the node run, node against the known list", async () => {
  const { regressions } = await import("./run-parity.mjs");
  const node = new Map([
    ["a", "passed"],
    ["b", "failed"],
  ]);
  const rust = new Map([
    ["a", "failed"],
    ["b", "failed"],
  ]);
  assert.deepEqual(regressions(rust, { kind: "run", map: node }), ["a"]);
  assert.deepEqual(regressions(node, { kind: "known", names: new Set(["b"]) }), []);
  assert.deepEqual(regressions(node, { kind: "known", names: new Set() }), ["b"]);
});

test("mergeBaseline keeps entries for suites the run skipped and replaces the rest", async () => {
  const { mergeBaseline } = await import("./run-parity.mjs");
  const node = new Map([
    ["a.ts > x", "failed"],
    ["a.ts > y", "passed"],
  ]);
  assert.deepEqual(mergeBaseline(["a.ts > y", "b.ts > z"], node), ["a.ts > x", "b.ts > z"]);
});

test("outcomes counts a file whose hooks failed as a failure", async () => {
  const { outcomes } = await import("./run-parity.mjs");
  const map = outcomes({
    testResults: [
      {
        name: "/nowhere/f.ts",
        status: "failed",
        assertionResults: [{ title: "t", ancestorTitles: [], status: "skipped" }],
      },
    ],
  });
  assert.ok([...map.values()].includes("failed"));
});

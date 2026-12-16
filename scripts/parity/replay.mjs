#!/usr/bin/env node
// Parity replayer (docs/plans/rust-daemon-full-port.md, Phase 0).
//
// Reads a session tape written by the Rust front's tap (FROGG_RS_RECORD_DIR, see
// apps/daemon-rs/src/proxy.rs), replays its client frames against a daemon URL, and diffs every
// answer against the recorded one. Responses are paired by requestId. Ids, timestamps and other
// per-run values are normalised away, and ids the live daemon mints (an agent id, a terminal id)
// are mapped onto the recorded ones so later requests that reference them still line up.
// Server events without a requestId are compared as a multiset of message types only.
//
// Usage: node scripts/parity/replay.mjs --url ws://127.0.0.1:PORT/ws [--token T]
//        [--timeout 5000] <tape.jsonl>...
// Exit status is non-zero when any tape has a differing or missing response.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { WebSocket } from "ws";

const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const ISO = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}/;
const VOLATILE_KEY =
  /(^|[a-z])(id|Id|ID|At|at|timestamp|Timestamp|time|Time|epoch|Epoch|seq|Seq|pid|port|token|Token|nonce)$/;

export function loadTape(text) {
  return text
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line))
    .sort((a, b) => a.seq - b.seq);
}

function message(frame) {
  return frame && typeof frame === "object" ? (frame.message ?? frame) : null;
}

export function requestIdOf(frame) {
  const m = message(frame);
  return m && typeof m === "object" ? (m.requestId ?? m.payload?.requestId ?? null) : null;
}

function typeOf(frame) {
  const m = message(frame);
  return (m && m.type) ?? (typeof frame === "string" ? "<text>" : "<unknown>");
}

/** Replaces values that differ run to run with stable placeholders. */
export function normalize(value, key = "") {
  if (Array.isArray(value)) return value.map((v) => normalize(v, key));
  if (value && typeof value === "object") {
    const out = {};
    for (const k of Object.keys(value).sort()) out[k] = normalize(value[k], k);
    return out;
  }
  if (typeof value === "string") {
    if (UUID.test(value)) return "<uuid>";
    if (ISO.test(value)) return "<time>";
    if (VOLATILE_KEY.test(key)) return "<id>";
    if (/^\/tmp\/|^\/var\/folders\//.test(value)) return "<tmp-path>";
    return value;
  }
  if (typeof value === "number" && VOLATILE_KEY.test(key)) return "<n>";
  return value;
}

/** Records recorded->live for each UUID-like string at the same path in two answers. */
export function learnIds(recorded, live, map) {
  if (typeof recorded === "string" && typeof live === "string") {
    if (recorded !== live && UUID.test(recorded) && UUID.test(live)) map.set(recorded, live);
    return;
  }
  if (Array.isArray(recorded) && Array.isArray(live)) {
    recorded.forEach((r, i) => learnIds(r, live[i], map));
  } else if (recorded && live && typeof recorded === "object" && typeof live === "object") {
    for (const k of Object.keys(recorded)) learnIds(recorded[k], live[k], map);
  }
}

export function substitute(value, map) {
  if (typeof value === "string") return map.get(value) ?? value;
  if (Array.isArray(value)) return value.map((v) => substitute(v, map));
  if (value && typeof value === "object") {
    return Object.fromEntries(Object.entries(value).map(([k, v]) => [k, substitute(v, map)]));
  }
  return value;
}

/** First differing path between two normalised values, or null when equal. */
export function firstDiff(a, b, at = "$") {
  if (a === b) return null;
  if (typeof a !== typeof b || a === null || b === null || typeof a !== "object") {
    return `${at}: expected ${JSON.stringify(a)?.slice(
      0,
      120,
    )} got ${JSON.stringify(b)?.slice(0, 120)}`;
  }
  if (Array.isArray(a) !== Array.isArray(b)) return `${at}: array vs object`;
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  for (const k of keys) {
    const d = firstDiff(a[k], b[k], `${at}.${k}`);
    if (d) return d;
  }
  return null;
}

export async function replayTape(tape, { url, token, timeoutMs = 5000 }) {
  const protocols = token ? [`frogg.bearer.${token}`] : undefined;
  const ws = new WebSocket(url, protocols);
  await new Promise((resolve, reject) => {
    ws.once("open", resolve);
    ws.once("error", reject);
  });
  const live = new Map();
  const liveEvents = new Map();
  const waiters = new Map();
  ws.on("message", (data, isBinary) => {
    if (isBinary) return;
    const text = data.toString();
    let frame;
    try {
      frame = JSON.parse(text);
    } catch {
      frame = text;
    }
    const id = requestIdOf(frame);
    if (id) {
      live.set(id, frame);
      waiters.get(id)?.();
    } else {
      const t = typeOf(frame);
      liveEvents.set(t, (liveEvents.get(t) ?? 0) + 1);
    }
  });

  const recordedAnswers = new Map();
  const recordedEvents = new Map();
  for (const line of tape) {
    if (line.dir !== "s2c") continue;
    const id = requestIdOf(line.frame);
    if (id) recordedAnswers.set(id, line.frame);
    else {
      const t = typeOf(line.frame);
      recordedEvents.set(t, (recordedEvents.get(t) ?? 0) + 1);
    }
  }

  const ids = new Map();
  const problems = [];
  for (const line of tape) {
    if (line.dir !== "c2s") continue;
    const frame = substitute(line.frame, ids);
    ws.send(typeof frame === "string" ? frame : JSON.stringify(frame));
    const id = requestIdOf(line.frame);
    if (!id || !recordedAnswers.has(id)) continue;
    if (!live.has(id)) {
      let timer;
      await Promise.race([
        new Promise((resolve) => waiters.set(id, resolve)),
        new Promise((resolve) => (timer = setTimeout(resolve, timeoutMs))),
      ]);
      clearTimeout(timer);
      waiters.delete(id);
    }
    const expected = recordedAnswers.get(id);
    const got = live.get(id);
    if (!got) {
      problems.push(`${typeOf(line.frame)} [${id}]: no response`);
      continue;
    }
    learnIds(expected, got, ids);
    const diff = firstDiff(normalize(expected), normalize(got));
    if (diff) problems.push(`${typeOf(line.frame)} [${id}]: ${diff}`);
  }
  // Let trailing events arrive before comparing their types.
  await new Promise((r) => setTimeout(r, 200));
  ws.close();
  for (const [t, n] of recordedEvents) {
    if (!liveEvents.has(t)) problems.push(`event ${t}: recorded ${n}, got none`);
  }
  for (const t of liveEvents.keys()) {
    if (!recordedEvents.has(t)) problems.push(`event ${t}: not in the recording`);
  }
  return problems;
}

async function main() {
  const args = process.argv.slice(2);
  const opts = { url: null, token: undefined, timeoutMs: 5000 };
  const tapes = [];
  for (let i = 0; i < args.length; i++) {
    if (args[i] === "--url") opts.url = args[++i];
    else if (args[i] === "--token") opts.token = args[++i];
    else if (args[i] === "--timeout") opts.timeoutMs = Number(args[++i]);
    else tapes.push(args[i]);
  }
  if (!opts.url || tapes.length === 0) {
    console.error("usage: replay.mjs --url ws://host:port/ws [--token T] <tape.jsonl>...");
    process.exit(2);
  }
  let failed = 0;
  for (const file of tapes) {
    const problems = await replayTape(loadTape(readFileSync(file, "utf8")), opts);
    console.log(`${problems.length ? "DIFF" : "SAME"} ${file}`);
    for (const p of problems) console.log(`  ${p}`);
    if (problems.length) failed++;
  }
  process.exit(failed ? 1 : 0);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) await main();

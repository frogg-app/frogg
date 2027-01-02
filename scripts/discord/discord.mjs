#!/usr/bin/env node
/* oxlint-disable complexity, no-nested-ternary, no-shadow, unicorn/no-array-reverse, unicorn/no-invalid-fetch-options, unicorn/prefer-array-find, oxc/no-map-spread -- operator triage script, not shipped */
// Discord triage CLI for #frogg-app. Read posts, reply in per-message threads, track what's handled.
// Used by the discord-triage agent (.claude/agents/discord-triage.md) and the triage timer.
//
//   discord.mjs pull [--all] [--limit N] [--start]  recovery view: open posts (by hand, posts after the cursor),
//                                          then undelivered replies in tracked threads, as JSON lines (attachments downloaded; thread replies carry
//                                          inThread); --start reacts 🤔 on every served item at once
//   discord.mjs triage <phase|say|done|ask|skip|hold|ci|read> [--item id]  agent-facing: acts on the caller's
//                                          current item (scripts/discord/triage wraps this)
//   discord.mjs thread <msgId>             messages in the thread hanging off <msgId>
//   discord.mjs reply <msgId> [--title T] [--done <id>] [--ask "A|B|C"] <text|->  reply in <msgId>'s thread (created
//                                          as T if missing); "-" reads stdin; --done reacts ✅ on <id> (the post or a
//                                          reply in its thread) once posted; --ask "A|B|!C" adds a button per option
//                                          (first blurple, "!" red, rest grey), the listener closes the row on a
//                                          click, and pull serves the click as a type:"answer" line;
//                                          --status <id> makes it an interim reply that takes over <id>'s status react;
//                                          --ask defaults to a needs card and --done to a done card, --plain
//                                          keeps it plain text;
//                                          --card done|progress|needs|error posts it as a coloured embed (a
//                                          thread's open progress card is edited into the next card; first line
//                                          is the headline), --field Name=value (repeatable) adds inline fields,
//                                          --image <path> (repeatable, cards only) shows it in the card;
//                                          triage cards draw markdown tables and ```chart <kind>``` blocks as images
//   discord.mjs react <msgId> <eyes|thinking|reading|investigating|working|writing|done|error|clear> [--in <rootId>]  set the bot's single status
//                                          react on <msgId>; --in for a reply in <rootId>'s thread. writing also shows
//                                          "FroggBot is typing..." in the thread until the reply posts or the react moves on
//   discord.mjs mark <msgId> <status> [note]  record status: done | skip | in-progress | needs-user
//   discord.mjs close <msgId>              archive, lock and empty <msgId>'s thread
//   discord.mjs ack [msgId]                close the caller's open posts (by hand: also move the cursor to msgId)
//   discord.mjs status                     cursor + ledger
//   discord.mjs link [agentId]             https://frogg.app/open/h/<serverId>/agent/<id> for a session (default: the
//                                          caller's own); Discord only hyperlinks http(s), and the page opens frogg://
//   discord.mjs watch                      2-minute check (timer): permission cards with Approve/Deny,
//                                          progress card status, nudges for quiet stopped owners
//   discord.mjs dispatch [--dry-run]       route new messages: a thread reply or answer click goes to the
//                                          agent that owns the thread (steered if busy, woken if idle or
//                                          archived); new posts, and threads with no live owner, get a new agent.
//                                          The messages go into the agent's prompt; state commits only on delivery
//
// Env: DISCORD_BOT_TOKEN (else the frogg.discord plugin settings), FROGG_DISCORD_STATE_DIR.
import {
  openSync,
  readFileSync,
  writeFileSync,
  mkdirSync,
  existsSync,
  realpathSync,
  rmSync,
  renameSync,
  statSync,
} from "node:fs";
import { spawn as spawnChild, spawnSync } from "node:child_process";
import { tablesToImages } from "./table-image.mjs";
import { chartsToImages, stackImages } from "./chart-image.mjs";
import { mergedInto, mergedLabel, versionField } from "./merged.mjs";
import { findRun, github, tracker } from "./ci-card.mjs";
import { addRefs, isCleanup, planCleanup, runCleanup, takeOpen } from "./autoclean.mjs";
import { joinedReplies, joinNote } from "./batch.mjs";
import { answerItem, askQuestion, cardFor, prompts, relayItem, whoOf } from "./relay.mjs";
import {
  classify,
  family,
  nudgeDue,
  fallbackDue,
  threadEntry,
  openRoots,
  permKey,
  permPick,
  planPerms,
  statusLine,
} from "./watch.mjs";
import { homedir, tmpdir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const API = "https://discord.com/api/v10";
// The daemon this runs against is never named here (frogg, frogg-beta, frogg-next, or whatever a merge
// leaves): FROGG_CLI_DIST pins it (the dispatch unit's drop-in sets it); otherwise it is the daemon
// install this process descends from (agents run as its children). Its own CLI then resolves the
// home dir, host and credentials, so this keeps working whatever the daemon is called.
function cliDist() {
  if (process.env.FROGG_CLI_DIST) return process.env.FROGG_CLI_DIST;
  for (let pid = process.ppid; pid > 1; ) {
    try {
      const root = dirname(dirname(realpathSync(`/proc/${pid}/exe`)));
      if (existsSync(join(root, "manifest.json")) && existsSync(join(root, "daemon/apps/cli/dist")))
        return join(root, "daemon/apps/cli/dist");
      pid = Number(readFileSync(`/proc/${pid}/stat`, "utf8").split(") ")[1].split(" ")[1]);
    } catch {
      break;
    }
  }
  throw new Error(
    "no Frogg daemon above this process: set FROGG_CLI_DIST (and FROGG_HOME if needed)",
  );
}
let home;
async function froggHome() {
  home ??= process.env.FROGG_HOME
    ? Promise.resolve(process.env.FROGG_HOME)
    : import(join(cliDist(), "utils/frogg-home.js")).then((m) => m.resolveFroggHomePath());
  return home;
}
let daemonHome;
function needHome() {
  if (!daemonHome) throw new Error("no Frogg daemon home: set FROGG_HOME or FROGG_CLI_DIST");
  return daemonHome;
}
// State lives under the daemon's own home (a white-label daemon keeps it out of ~/.frogg). An existing
// ~/.frogg/discord-triage wins so installs from before this keep their state; set in main once the home is known.
const LEGACY_STATE_DIR = join(homedir(), ".frogg/discord-triage");
let STATE_DIR, STATE_FILE, TYPING_FILE, LOCK, RUN_LOCK;
function setStateDir(daemonHome) {
  STATE_DIR =
    process.env.FROGG_DISCORD_STATE_DIR ||
    (existsSync(LEGACY_STATE_DIR) || !daemonHome
      ? LEGACY_STATE_DIR
      : join(daemonHome, "discord-triage"));
  STATE_FILE = join(STATE_DIR, "state.json");
  TYPING_FILE = join(STATE_DIR, `typing-${ME ?? "cli"}.json`);
  LOCK = join(STATE_DIR, "state.lock");
  RUN_LOCK = join(STATE_DIR, "run.lock");
}
// Each Discord thread is owned by one agent, which keeps its context across messages. The daemon sets
// FROGG_AGENT_ID, so pull, ack and typing scope themselves to the calling agent. Run by hand (no id), they
// cover everything, as before.
const ME = process.env.FROGG_AGENT_ID || null;
const REPO = join(dirname(fileURLToPath(import.meta.url)), "../..");

let cfgFile;
function settings() {
  const f = cfgFile;
  const s = f && existsSync(f) ? JSON.parse(readFileSync(f, "utf8")) : {};
  const token = process.env.DISCORD_BOT_TOKEN ?? s.botToken;
  if (!token) throw new Error("no bot token: set DISCORD_BOT_TOKEN or configure frogg.discord");
  const ids = (v) =>
    String(v ?? "")
      .split(",")
      .map((x) => x.trim())
      .filter(Boolean);
  return {
    token,
    channelId: process.env.DISCORD_CHANNEL_ID ?? s.channelId,
    allowed: ids(s.allowedUserIds),
  };
}

function loadState() {
  mkdirSync(STATE_DIR, { recursive: true });
  return existsSync(STATE_FILE)
    ? JSON.parse(readFileSync(STATE_FILE, "utf8"))
    : { cursor: null, ledger: {}, agent: null };
}
function saveState(s) {
  const tmp = `${STATE_FILE}.${process.pid}`;
  writeFileSync(tmp, JSON.stringify(s, null, 2));
  renameSync(tmp, STATE_FILE);
}

// Read-modify-write under a lock: several thread agents and dispatch share state.json.
function mutate(fn) {
  mkdirSync(STATE_DIR, { recursive: true });
  for (;;) {
    try {
      mkdirSync(LOCK);
      break;
    } catch (e) {
      if (e.code !== "EEXIST") throw e;
      try {
        if (Date.now() - statSync(LOCK).mtimeMs > 5000)
          rmSync(LOCK, { recursive: true, force: true });
      } catch {}
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 20);
    }
  }
  try {
    const s = loadState();
    const r = fn(s);
    saveState(s);
    return r;
  } finally {
    rmSync(LOCK, { recursive: true, force: true });
  }
}

async function api(path, { method = "GET", body, files } = {}) {
  const { token } = settings();
  for (let attempt = 0; ; attempt++) {
    // files: [{ name, path }] go up as multipart, with the JSON body as payload_json.
    let payload = body ? JSON.stringify(body) : undefined;
    const headers = { Authorization: `Bot ${token}` };
    if (files?.length) {
      payload = new FormData();
      payload.append("payload_json", JSON.stringify(body ?? {}));
      files.forEach((f, i) =>
        payload.append(`files[${i}]`, new Blob([readFileSync(f.path)]), f.name),
      );
    } else headers["Content-Type"] = "application/json";
    const res = await fetch(API + path, { method, headers, body: payload });
    if (res.status === 429 && attempt < 5) {
      const { retry_after = 1 } = await res.json().catch(() => ({}));
      await new Promise((r) => setTimeout(r, retry_after * 1000 + 100));
      continue;
    }
    if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${await res.text()}`);
    return res.status === 204 ? null : res.json();
  }
}

const text = (m) =>
  m.content || (m.message_snapshots ?? []).map((s) => s.message?.content ?? "").join("\n");

async function download(m) {
  const atts = [
    ...(m.attachments ?? []),
    ...(m.message_snapshots ?? []).flatMap((s) => s.message?.attachments ?? []),
  ];
  const out = [];
  for (const a of atts) {
    const dir = join(STATE_DIR, "attachments", m.id);
    mkdirSync(dir, { recursive: true });
    const file = join(dir, `${a.id}-${a.filename.replace(/[^\w.-]/g, "_")}`);
    if (!existsSync(file)) {
      // A failed fetch (expired CDN link) must not be cached as the file: write to a temp name, then rename.
      const res = await fetch(a.url).catch(() => null);
      if (!res?.ok) {
        console.error(`attachment ${a.filename}: HTTP ${res?.status ?? "error"}; skipped`);
        continue;
      }
      writeFileSync(`${file}.part`, Buffer.from(await res.arrayBuffer()));
      renameSync(`${file}.part`, file);
    }
    out.push(file);
  }
  return out;
}

async function fetchAfter(channelId, after, limit = 500) {
  const all = [];
  let cursor = after;
  while (all.length < limit) {
    const q = cursor ? `after=${cursor}` : "limit=50";
    const page = await api(`/channels/${channelId}/messages?${q}${cursor ? "&limit=100" : ""}`);
    if (!page.length) break;
    page.sort((a, b) => (BigInt(a.id) < BigInt(b.id) ? -1 : 1));
    all.push(...page);
    if (!cursor) break; // first run: only the latest page
    cursor = page.at(-1).id;
    if (page.length < 100) break;
  }
  return all;
}

// A reply to another person (not the bot) is conversation context, not a new item.
const replyToUser = (m) => !!m.referenced_message && !m.referenced_message.author?.bot;

async function summarise(m, state) {
  return {
    id: m.id,
    ts: m.timestamp,
    author: m.author.username,
    authorId: m.author.id,
    text: text(m),
    replyTo: m.message_reference?.message_id ?? null,
    replyToAuthor: m.referenced_message?.author?.username ?? null,
    contextOnly: replyToUser(m),
    threadId: m.thread?.id ?? state.ledger[m.id]?.threadId ?? null,
    attachments: await download(m),
    ledger: state.ledger[m.id]?.status ?? null,
  };
}

// Root posts with a thread the bot replied in. Each keeps a threadCursor: the last reply already seen.
const tracked = (state) =>
  Object.entries(state.ledger).filter(([, v]) => v.threadId && v.repliedAt && !v.closed);

// New human replies in tracked threads, as [rootId, message] pairs, oldest first.
async function threadReplies(state, allowed = [], owner = null) {
  // Threads are fetched in parallel: dispatch runs this on every message, so serial reads add seconds.
  const per = await Promise.all(
    tracked(state)
      .filter(([, v]) => !owner || v.agentId === owner)
      .map(async ([rootId, v]) => {
        const msgs = await fetchAfter(v.threadId, v.threadCursor ?? v.threadId).catch(() => []);
        return msgs
          .filter((m) => !m.author.bot && (!allowed.length || allowed.includes(m.author.id)))
          .map((m) => [rootId, m]);
      }),
  );
  return per.flat().sort(([, a], [, b]) => (BigInt(a.id) < BigInt(b.id) ? -1 : 1));
}

async function pull(args) {
  const { channelId } = settings();
  const state = loadState();
  const limit = Number(args[args.indexOf("--limit") + 1]) || 500;
  // An agent gets the posts dispatch handed it (open until it acks); by hand, everything after the cursor.
  const msgs = ME
    ? (
        await Promise.all(
          Object.entries(state.ledger)
            .filter(([, v]) => v.agentId === ME && v.open)
            .map(([id]) => api(`/channels/${channelId}/messages/${id}`).catch(() => null)),
        )
      )
        .filter(Boolean)
        .sort((a, b) => (BigInt(a.id) < BigInt(b.id) ? -1 : 1))
    : await fetchAfter(channelId, args.includes("--all") ? null : state.cursor, limit);
  const start = [];
  for (const m of msgs) {
    if (m.author.bot) continue;
    const item = await summarise(m, state);
    console.log(JSON.stringify(item));
    // A re-pull mid-run serves items already handled but not yet acked; leave their reacts alone.
    if (!item.contextOnly && !state.ledger[m.id]?.status)
      start.push({ key: m.author.id, args: [m.id] });
  }
  for (const [rootId, m] of await threadReplies(state, [], ME)) {
    console.log(JSON.stringify({ ...(await summarise(m, state)), inThread: rootId }));
    if (!state.ledger[m.id]?.status)
      start.push({ key: `thread:${rootId}`, args: [m.id, "--in", rootId] });
  }
  for (const a of await answers(state, settings().allowed, ME)) {
    console.log(
      JSON.stringify({
        type: "answer",
        id: a.askId,
        inThread: a.rootId,
        author: a.author,
        choice: a.choice,
        answer: a.label,
      }),
    );
  }
  // --start: flip 👀 to 🤔 before the agent has read anything, so authors see work begin straight away.
  // A burst (one author's posts in a row, or replies in one thread) shows one status, on its latest message.
  if (args.includes("--start")) {
    const last = latest(start);
    await Promise.all(
      start.map(({ key, args: [id, ...rest] }) =>
        react([id, last.get(key) === id ? "thinking" : "clear", ...rest]).catch((e) =>
          console.error(`react ${id}: ${e.message}`),
        ),
      ),
    );
  }
}

// Latest message id per burst key, for items in id order.
const latest = (items) => new Map(items.map(({ key, args: [id] }) => [key, id]));

// The button the listener marked picked on an --ask reply: its custom_id becomes ask:<i>:<username>
// when it acks the click, so the message itself records the answer.
function pickedButton(components = []) {
  for (const c of components) {
    const hit = c.type === 2 && /^ask:(\d+):(.+)$/.exec(c.custom_id ?? "");
    if (hit) return { choice: Number(hit[1]) + 1, author: hit[2], label: c.label };
    const multi = c.type === 3 && /^askm:([\d,]+):(.+)$/.exec(c.custom_id ?? "");
    if (multi) {
      const picks = multi[1].split(",").map(Number);
      return { choice: picks.map((i) => i + 1).join(","), author: multi[2], picks };
    }
    const inner = pickedButton(c.components);
    if (inner) return inner;
  }
  return null;
}

// Clicks on open --ask replies: [{ askId, rootId, author, choice, label }] from allowed people, one per
// ask. Button asks are read off the message (the listener only marks clicks from allowed people);
// older asks fall back to their number reacts. Asks stay open for a week.
async function answers(state, allowed = [], owner = null) {
  const out = [];
  for (const [askId, a] of Object.entries(state.asks ?? {})) {
    if (a.answered || Date.now() - Date.parse(a.at) > 7 * 86400e3) continue;
    if (owner && state.ledger[a.rootId]?.agentId !== owner) continue;
    const m = await api(`/channels/${a.threadId}/messages/${askId}`).catch(() => null);
    if (a.buttons) {
      const p = pickedButton(m?.components);
      if (p)
        out.push({
          askId,
          rootId: a.rootId,
          ...p,
          label: p.picks
            ? p.picks.map((i) => a.options[i]?.label ?? `#${i + 1}`).join(", ")
            : (a.options[p.choice - 1]?.label ?? p.label),
        });
      continue;
    }
    for (const opt of a.options) {
      const r = m?.reactions?.find((r) => r.emoji.name === opt.emoji);
      if (!r || r.count <= (r.me ? 1 : 0)) continue;
      const users = await api(
        `/channels/${a.threadId}/messages/${askId}/reactions/${encodeURIComponent(opt.emoji)}`,
      );
      const u = users.find((u) => !u.bot && (!allowed.length || allowed.includes(u.id)));
      if (u) {
        out.push({
          askId,
          rootId: a.rootId,
          author: u.username,
          choice: opt.emoji,
          label: opt.label,
        });
        break;
      }
    }
  }
  return out;
}

async function thread(msgId) {
  const state = loadState();
  const tid = state.ledger[msgId]?.threadId ?? msgId; // a thread started on a message shares its id
  const msgs = await api(`/channels/${tid}/messages?limit=100`).catch(() => []);
  for (const m of msgs.reverse()) console.log(JSON.stringify(await summarise(m, state)));
}

function chunks(s, n = 1900) {
  const out = [];
  while (s.length > n) {
    let cut = s.lastIndexOf("\n", n);
    if (cut < n / 2) cut = n;
    out.push(s.slice(0, cut));
    s = s.slice(cut).replace(/^\n/, "");
  }
  if (s.trim()) out.push(s);
  return out;
}

// --ask options as button rows: the first is the recommended one (blurple), a "!" prefix marks a
// destructive one (red), the rest are grey. custom_id ask:<i> is what the listener acks on a click.
const MAX_ASK = 9;
function askStyle(a) {
  // Every option looks the same so none reads as pre-picked; only "!" danger options stand out.
  return a.danger ? 4 : 2;
}
function askRows(ask) {
  // --multi: one dropdown that takes any number of picks; the listener closes it as askm:<i,j>:<user>.
  if (ask.multi)
    return [
      {
        type: 1,
        components: [
          {
            type: 3,
            custom_id: "askm",
            placeholder: "Pick any",
            min_values: 1,
            max_values: ask.length,
            options: ask.map((a) => ({ label: a.label.slice(0, 100), value: String(a.i) })),
          },
        ],
      },
    ];
  const rows = [];
  for (let i = 0; i < ask.length; i += 5)
    rows.push({
      type: 1,
      components: ask.slice(i, i + 5).map((a) => ({
        type: 2,
        style: askStyle(a),
        label: a.label.slice(0, 80),
        custom_id: `ask:${a.i}`,
      })),
    });
  return rows;
}

// --card <kind>: the reply posts as an embed, coloured by outcome. First line is the headline.
const CARDS = {
  done: { color: 0x3ba55c, icon: "✅" },
  progress: { color: 0xf0b232, icon: "🛠️" },
  needs: { color: 0x5865f2, icon: "❓" },
  error: { color: 0xed4245, icon: "❌" },
  stopped: { color: 0xe67e22, icon: "⚠️" },
};

const REPO_URL = "https://github.com/frogg-app/frogg";

// Strip the indent every line shares. A bare trim() only unindents the first line, which turned an
// indented list's later items into sub-bullets of the first.
function dedent(s) {
  const lines = s.replace(/^\s*\n|\s+$/g, "").split("\n");
  const n = Math.min(...lines.filter((l) => l.trim()).map((l) => l.match(/^ */)[0].length));
  return lines.map((l) => l.slice(Number.isFinite(n) ? n : 0)).join("\n");
}

// A Components V2 container: status header, body sections split by "---" lines, a subtext footer
// for --field values, and link buttons for commits and PRs.
function card(kind, body, fields, ask, sessions = []) {
  const c = CARDS[kind];
  if (!c) throw new Error(`--card takes ${Object.keys(CARDS).join("|")}`);
  const [head, ...rest] = body.trim().split("\n");
  const label = {
    done: "Done",
    progress: "In progress",
    needs: "Needs you",
    error: "Failed",
    stopped: "Stopped unexpectedly",
  }[kind];
  const kv = fields.map((f) => {
    const i = f.indexOf("=");
    if (i < 1) throw new Error(`--field takes Name=value, got ${f}`);
    return [f.slice(0, i), f.slice(i + 1)];
  });
  // Done cards say up top whether the work has landed: the Branch field alone names where it was
  // written, not where it is.
  const state = kind === "done" ? mergedInto(kv, REPO) : null;
  const merged = mergedLabel(state);
  const sep = (divider = true) => ({ type: 14, divider, spacing: 1 });
  const parts = [
    {
      type: 10,
      content:
        `### ${c.icon} ${head.replace(/^[-*#\s]*/, "")}\n-# ${label} · <t:${Math.floor(Date.now() / 1000)}:R>${merged ? ` · **${merged}**` : ""}`.slice(
          0,
          1000,
        ),
    },
  ];
  for (const sec of rest
    .join("\n")
    .split(/^\s*---\s*$/m)
    .map(dedent)
    .filter(Boolean))
    parts.push(sep(), { type: 10, content: sec.slice(0, 3000) });
  if (ask && !ask.actions) parts.push(...askRows(ask));
  // Standard card buttons: Frogg sessions first (plain link buttons, no emoji), then URL links
  // and PRs; one row, five at most.
  const buttons = [...sessions];
  // Commits and PRs are literal links in the footer; other URLs (pairing, releases) are plain
  // link buttons. No emoji on buttons.
  const href = ([k, v]) => {
    if (/^[0-9a-f]{7,40}$/.test(v)) return `[\`${v.slice(0, 8)}\`](<${REPO_URL}/commit/${v}>)`;
    const pr = v.replace("#", "");
    if (/^\d+$/.test(pr) && /pr|pull/i.test(k)) return `[#${pr}](<${REPO_URL}/pull/${pr}>)`;
    return null;
  };
  const isUrl = ([, v]) => /^https?:\/\//.test(v);
  const version = versionField(state);
  const footer = [...kv.filter((f) => !isUrl(f)), ...(version ? [version] : [])];
  // A done card for a commit with no action buttons landed straight on a line branch: say so, so
  // the missing button doesn't read as forgotten.
  const landed = kind === "done" && !ask?.actions && footer.some(([k]) => /commit|branch/i.test(k));
  if (footer.length)
    parts.push(sep(false), {
      type: 10,
      content: `-# ${footer.map((f) => `**${f[0]}** ${href(f) ?? `\`${f[1]}\``}`).join("  ·  ")}${landed ? "  ·  No clean-up needed" : ""}`,
    });
  buttons.push(...kv.filter(isUrl).map(([k, v]) => ({ label: k, url: v })));
  if (buttons.length)
    parts.push({
      type: 1,
      components: buttons.slice(0, 5).map((l) => ({ type: 2, style: 5, ...l })),
    });
  // --actions: the action buttons (Merge, Open PR, Review, Clean up) sit in the bottom row, after
  // Open in Frogg, wrapping to a new row past five.
  if (ask?.actions) {
    // The emoji goes in the button's emoji slot: inline in the label, mobile clients truncate it.
    const btns = askRows(ask)
      .flatMap((r) => r.components)
      .map((b) => {
        const m = b.label.match(/^(.*?)\s*(🧹)$/u);
        return m ? { ...b, label: m[1], emoji: { name: m[2] } } : b;
      });
    for (const btn of btns) {
      const row = buttons.length || parts.at(-1)?.type === 1 ? parts.at(-1) : null;
      if (row?.type === 1 && row.components.length < 5) row.components.push(btn);
      else parts.push({ type: 1, components: [btn] });
    }
  }
  return { type: 17, accent_color: c.color, components: parts };
}

// A superseded progress card keeps its content; a line at its end says the thread moved on.
async function markInterrupted(tid, id) {
  const m = await api(`/channels/${tid}/messages/${id}`).catch(() => null);
  const box = m?.components?.[0];
  if (!box?.components) return;
  box.components.push({ type: 10, content: "-# ⏸ Interrupted · continued below" });
  box.accent_color = 0x80848e; // grey: the card is no longer live
  await api(`/channels/${tid}/messages/${id}`, {
    method: "PATCH",
    body: { flags: m.flags, components: m.components },
  }).catch(() => null);
}

async function reply(args) {
  let title, doneId, options, statusId, cardKind;
  const fields = [];
  for (let f; (f = args.indexOf("--field")) >= 0; ) fields.push(args.splice(f, 2)[1]);
  const sessions = [];
  const images = [];
  for (let f; (f = args.indexOf("--image")) >= 0; ) images.push(args.splice(f, 2)[1]);
  for (let f; (f = args.indexOf("--session")) >= 0; ) sessions.push(args.splice(f, 2)[1]);
  const ck = args.indexOf("--card");
  if (ck >= 0) [cardKind] = args.splice(ck, 2).slice(1);
  const st = args.indexOf("--status");
  if (st >= 0) [statusId] = args.splice(st, 2).slice(1);
  const mi = args.indexOf("--multi");
  if (mi >= 0) args.splice(mi, 1);
  // --actions: action buttons (Merge, Open PR, Review, Clean up) on a closing card. A click comes
  // back to the owner as an answer and it runs the action; the item is still marked done, not needs-user.
  const cu = args.indexOf("--actions");
  if (cu >= 0) args.splice(cu, 1);
  const o = args.indexOf("--ask");
  if (o >= 0) [options] = args.splice(o, 2).slice(1);
  const t = args.indexOf("--title");
  if (t >= 0) [title] = args.splice(t, 2).slice(1);
  const d = args.indexOf("--done");
  if (d >= 0) [doneId] = args.splice(d, 2).slice(1);
  const pl = args.indexOf("--plain");
  if (pl >= 0) args.splice(pl, 1);
  cardKind = cardFor({
    card: cardKind,
    plain: pl >= 0,
    ask: !!options,
    actions: cu >= 0,
    done: !!doneId,
  });
  const msgId = args[0];
  let body = args.slice(1).join(" ");
  if (body === "-") body = readFileSync(0, "utf8");
  if (!body?.trim()) throw new Error("empty reply");
  // --ask "A|B|!C": a button per option; the listener acks the click and marks the pick on the message.
  let ask;
  if (options) {
    const opts = options
      .split("|")
      .map((x) => x.trim())
      .filter(Boolean);
    if (opts.length < (cu >= 0 ? 1 : 2) || opts.length > MAX_ASK)
      throw new Error(`--ask takes 2-${MAX_ASK} options separated by |`);
    ask = opts.map((opt, i) => ({
      i,
      label: opt.replace(/^!\s*/, ""),
      danger: opt.startsWith("!"),
    }));
    ask.multi = mi >= 0;
    ask.actions = cu >= 0;
  }
  const { channelId } = settings();
  const state = loadState();
  let tid = state.ledger[msgId]?.threadId;
  if (!tid) {
    const m = await api(`/channels/${channelId}/messages/${msgId}`);
    if (m.thread?.id) tid = m.thread.id;
    else {
      const name = (title || text(m).split("\n")[0] || "frogg triage").slice(0, 90);
      tid = (
        await api(`/channels/${channelId}/messages/${msgId}/threads`, {
          method: "POST",
          body: { name, auto_archive_duration: 10080 },
        })
      ).id;
      // The agent's session takes the thread's name, so it reads as the task in Frogg and Claude.
      if (ME) await rename(ME, name);
    }
  }
  typingStop();
  let last;
  if (cardKind) {
    // V2 messages take no content, so ask buttons go inside the card. A thread's open progress card
    // is edited into the next card rather than followed by a new one, so the outcome replaces it.
    // Only while it is still the thread's latest message, and never over a card with images (an
    // edit drops them). Bot messages are never deleted: a card someone has replied below stays, marked
    // interrupted, and the new card is posted below; a card with images is simply left as it is.
    let open = loadState().progressCard?.[tid];
    if (open && loadState().progressImages?.[tid]) open = null;
    else if (open) {
      const latest = await api(`/channels/${tid}/messages?limit=1`).catch(() => null);
      if (latest?.[0] && latest[0].id !== open) {
        await markInterrupted(tid, open);
        open = null;
      }
    }
    // A second outcome card for the same commit (a session woken again after it already reported)
    // edits the thread's earlier done card in place instead of posting a duplicate. Only while that is
    // the latest message: an edit notifies nobody, so an answer to a later message would go unseen.
    const commit = fields.find((f) => /^commit=/i.test(f))?.replace(/^commit=/i, "");
    const prior = loadState().doneCard?.[tid];
    if (!open && cardKind === "done" && commit && prior?.commit === commit) {
      const latest = await api(`/channels/${tid}/messages?limit=1`).catch(() => null);
      if (latest?.[0]?.id === prior.id) open = prior.id;
    }
    // Progress steps are kept per thread: each progress card lists the steps before it, and the
    // outcome card that replaces it keeps them as a short log, so the updates are not lost.
    const steps = loadState().progressCard?.[tid] ? (loadState().progressLog?.[tid] ?? []) : [];
    const headline = body
      .trim()
      .split("\n")[0]
      .replace(/^[-*#\s]*/, "");
    const log = steps.length
      ? `\n---\n${steps.map((x) => `-# ✓ ${x}`).join("\n")}`.slice(0, 2000)
      : "";
    if (log) {
      const [h, ...r] = body.trim().split("\n");
      // The log goes right after the headline on progress cards, at the end on outcome cards.
      body = cardKind === "progress" ? `${h}${log}\n---\n${r.join("\n")}` : `${body.trim()}${log}`;
    }
    // --image <path>: screenshots and mockups go up as attachments and show in a gallery inside the
    // card, after the text and before the buttons.
    const files = images.slice(0, 10).map((path, i) => {
      if (!existsSync(path)) throw new Error(`--image: no file at ${path}`);
      return {
        path,
        name: `${i}-${path
          .split("/")
          .pop()
          .replace(/[^\w.-]/g, "_")}`,
      };
    });
    const box = card(cardKind, body, fields, ask, sessionButtons(sessions));
    if (files.length) {
      const at = box.components.findIndex((c) => c.type === 1 && !c.components[0]?.custom_id);
      const gallery = {
        type: 12,
        items: files.map((f) => ({ media: { url: `attachment://${f.name}` } })),
      };
      box.components.splice(at < 0 ? box.components.length : at, 0, gallery);
    }
    const body0 = {
      flags: 1 << 15, // IS_COMPONENTS_V2
      components: [box],
      allowed_mentions: { parse: [] },
      ...(files.length ? { attachments: files.map((f, id) => ({ id, filename: f.name })) } : {}),
    };
    last = open
      ? await api(`/channels/${tid}/messages/${open}`, {
          method: "PATCH",
          body: body0,
          files,
        }).catch(() => null)
      : null;
    last ??= await api(`/channels/${tid}/messages`, {
      method: "POST",
      body: body0,
      files,
    });
    mutate((s1) => {
      s1.progressCard = { ...s1.progressCard };
      s1.progressLog = { ...s1.progressLog };
      s1.progressImages = { ...s1.progressImages };
      if (cardKind === "progress") {
        s1.progressCard[tid] = last.id;
        s1.progressLog[tid] = [...steps, headline];
        if (files.length) s1.progressImages[tid] = true;
        else delete s1.progressImages[tid];
      } else {
        if (cardKind === "done" && commit)
          s1.doneCard = { ...s1.doneCard, [tid]: { id: last.id, commit } };
        delete s1.progressCard[tid];
        delete s1.progressLog[tid];
        delete s1.progressImages[tid];
      }
    });
  } else {
    // A plain message after a progress card means the outcome would land above it, so post fresh.
    mutate((s1) => void delete s1.progressCard?.[tid]);
    const parts = chunks(body);
    for (const [n, c] of parts.entries())
      last = await api(`/channels/${tid}/messages`, {
        method: "POST",
        body: {
          content: c,
          allowed_mentions: { parse: [] },
          ...(ask && n === parts.length - 1 ? { components: askRows(ask) } : {}),
        },
      });
  }
  // --status <item>: an interim reply takes over the item's status react, so it sits on the latest message.
  if (statusId) {
    const s0 = loadState();
    const cur = s0.kinds?.[statusId];
    // Dispatch's 🤔 on a thread reply is not recorded in kinds, so fall back to the thread itself.
    const from = s0.statusOn?.[statusId] ?? {
      channelId: cur?.channelId ?? (statusId === tid ? s0.items?.[statusId]?.channelId : tid),
      msgId: statusId,
    };
    await setReact(
      tid,
      last.id,
      cur?.kind && !["done", "error", "clear"].includes(cur.kind) ? cur.kind : "working",
    );
    // Clear wherever the status was (an earlier card may be gone) and the item's own 🤔 as well.
    for (const at of [from, { channelId: from.channelId, msgId: statusId }])
      if (at.channelId && at.msgId !== last.id)
        await setReact(at.channelId, at.msgId, "clear").catch(() => null);
    mutate((s1) => {
      s1.statusOn = {
        ...s1.statusOn,
        [statusId]: { channelId: tid, msgId: last.id },
      };
    });
  }
  // The thread's branches and commits, for a scripted Clean up. Threads with replies from before this
  // was recorded stay untracked: their clicks go to the agent.
  const kv = fields.map((f) => [f.slice(0, f.indexOf("=")), f.slice(f.indexOf("=") + 1)]);
  mutate((st) => {
    const e = st.ledger[msgId];
    if (e?.refs || !e?.repliedAt) st.ledger[msgId] = { ...e, refs: addRefs(e?.refs, kv) };
  });
  if (ask) {
    mutate((st) => {
      st.asks = {
        ...st.asks,
        [last.id]: {
          rootId: msgId,
          threadId: tid,
          options: ask.map(({ label }) => ({ label })),
          question: askQuestion(body),
          buttons: true,
          at: new Date().toISOString(),
        },
      };
    });
  }
  // The replying agent owns the thread unless dispatch already gave it to one.
  mutate((after) => {
    after.ledger[msgId] = {
      ...after.ledger[msgId],
      threadId: tid,
      repliedAt: new Date().toISOString(),
      agentId: after.ledger[msgId]?.agentId ?? ME ?? undefined,
    };
  });
  // The status react comes off only once the reply is up, never ahead of it. The item is marked too (done, or needs-user
  // when the reply asks), unless the agent already marked it.
  if (doneId) {
    // Every answered ask card in the thread settles on "✅ Answered", whichever item the status sat on.
    for (const [askId, a] of Object.entries(loadState().asks ?? {}))
      if (a.threadId === tid && askId !== last.id)
        await api(`/channels/${tid}/messages/${askId}`)
          .then((m) => cardStatus(tid, m, "clear"))
          .catch(() => {});
    if (!loadState().ledger[doneId]?.status)
      mark(doneId, ask && !ask.actions ? "needs-user" : "done");
    // A closing reply also settles the thread's earlier held items (an interim `hold` the agent later
    // answered under a newer message), so the watch doesn't nudge a finished thread.
    if (!ask || ask.actions) {
      const st = loadState();
      const held = (id) => {
        const e = st.ledger[id];
        return e && (e.status === "in-progress" || (!e.status && e.open));
      };
      for (const [id, it] of Object.entries(st.items ?? {}))
        if (id !== doneId && (it.root === msgId || id === msgId) && held(id))
          mark(id, "done", "closed by thread reply");
    }
    // The reply card is the outcome, so the item's status react is cleared rather than turned into ✅.
    await react(doneId === msgId ? [msgId, "clear"] : [doneId, "clear", "--in", msgId]);
    // The final reply closes the whole thread's burst: any other message in it still showing a working
    // status (an earlier item, or one whose interim reply holds its react) is cleared too.
    const open = Object.entries(loadState().kinds ?? {}).filter(
      ([id, k]) =>
        id !== doneId &&
        (k.channelId === tid || id === msgId) &&
        !["done", "error", "clear"].includes(k.kind),
    );
    for (const [id] of open)
      await react(id === msgId ? [id, "clear"] : [id, "clear", "--in", msgId]).catch((e) =>
        console.error(`clear ${id}: ${e.message}`),
      );
  }
  console.log(tid);
}

// "FroggBot is typing..." lasts ~10s per call, so a detached child re-sends it until reply or the next
// react stops it, capped at 3 minutes. One at a time: the agent drafts one reply at a time.
function typingStart(channelId) {
  typingStop();
  const child = spawnChild(
    process.execPath,
    [fileURLToPath(import.meta.url), "typing", channelId],
    {
      detached: true,
      stdio: "ignore",
    },
  );
  child.unref();
  writeFileSync(TYPING_FILE, JSON.stringify({ pid: child.pid, channelId }));
}

function typingStop() {
  if (!existsSync(TYPING_FILE)) return;
  try {
    process.kill(JSON.parse(readFileSync(TYPING_FILE, "utf8")).pid);
  } catch {}
  rmSync(TYPING_FILE, { force: true });
}

async function typing(channelId) {
  for (let i = 0; i < 22; i++) {
    await api(`/channels/${channelId}/typing`, { method: "POST" }).catch(() => {});
    await new Promise((r) => setTimeout(r, 8000));
  }
}

// One status react per message, stepped through as the agent works:
// 👀 seen → 🤔 thinking → 📖 reading → 🕵️ investigating → 🛠️ working → ✍️ writing → ✅ done / ❌ error.
const REACTS = {
  eyes: "👀",
  thinking: "🤔",
  reading: "📖",
  investigating: "🕵️",
  working: "🛠️",
  writing: "✍️",
  done: "✅",
  error: "❌",
};

async function react(args) {
  let rootId;
  const i = args.indexOf("--in");
  if (i >= 0) [rootId] = args.splice(i, 2).slice(1);
  const [msgId, kind] = args;
  if (kind !== "clear" && !REACTS[kind])
    throw new Error(`react must be one of ${[...Object.keys(REACTS), "clear"].join(", ")}`);
  // A thread reply lives in the thread's channel, not #frogg-app.
  const channelId = rootId
    ? (loadState().ledger[rootId]?.threadId ?? rootId)
    : settings().channelId;
  // After an interim reply the status lives on that reply (the thread's latest message). It comes back
  // to the item itself for the final ✅ / ❌, and the interim reply is left clean.
  const holder = loadState().statusOn?.[msgId];
  const final = kind === "done" || kind === "error" || kind === "clear";
  let m;
  if (holder && !final) m = await setReact(holder.channelId, holder.msgId, kind);
  else {
    m = await setReact(channelId, msgId, kind);
    if (holder) {
      await setReact(holder.channelId, holder.msgId, "clear");
      mutate((st) => {
        delete st.statusOn[msgId];
      });
    }
  }
  // Typing shows in the thread the reply will land in; a post with no thread yet shows it in the channel.
  if (kind === "writing")
    typingStart(
      rootId ? channelId : (loadState().ledger[msgId]?.threadId ?? m.thread?.id ?? channelId),
    );
  else typingStop();
  mutate((state) => {
    state.kinds = { ...state.kinds, [msgId]: { kind, channelId } };
    if (!rootId) state.ledger[msgId] = { ...state.ledger[msgId], react: kind };
  });
}

// Sets the bot's single status react on one message; returns the message as read.
// A bot card's status line ("-# Needs you · <time>") follows the react, so a card shows the agent has
// picked up its answer and what it is doing, not just the emoji under it.
const CARD_STATUS = {
  eyes: "👀 Seen",
  thinking: "🤔 Thinking",
  reading: "📖 Reading",
  investigating: "🕵️ Investigating",
  working: "🛠️ Working",
  writing: "✍️ Writing",
  done: "✅ Done",
  error: "❌ Failed",
};
const isCard = (m) => m.author?.bot && m.flags & (1 << 15) && m.components?.[0]?.type === 17;
const hasPick = (cs = []) =>
  cs.some((c) => /^askm?:[\d,]+:/.test(c.custom_id ?? "") || hasPick(c.components));
async function cardStatus(channelId, m, kind) {
  if (!isCard(m)) return;
  const box = m.components[0];
  const head = box.components?.[0];
  if (head?.type !== 10) return;
  const label = CARD_STATUS[kind] ?? (hasPick(box.components) ? "✅ Answered" : null);
  if (!label) return;
  const content = head.content.replace(
    /\n-# [^\n·]+(?: · [^\n<]+)?? · (<t:\d+:R>)/,
    `\n-# ${label} · $1`,
  );
  if (content === head.content) return;
  head.content = content;
  await api(`/channels/${channelId}/messages/${m.id}`, {
    method: "PATCH",
    body: { flags: m.flags, components: m.components },
  });
}

// A clicked answer gets a new progress card in its thread, which takes over the answer's status so
// later `say`/`done` edit it; the clicked card is left as it is.
async function answerCards(state, j) {
  for (const a of j.answers ?? []) {
    if (!state.asks?.[a.askId]?.threadId) continue;
    await reply([a.rootId, "--card", "progress", "--status", a.askId, `Working on: ${a.label}`]);
    const on = loadState().statusOn?.[a.askId];
    if (on) await setReact(on.channelId, on.msgId, "thinking");
  }
}

async function setReact(channelId, msgId, kind) {
  const base = `/channels/${channelId}/messages/${msgId}/reactions`;
  // Discord allows one reaction write per 250ms per channel (add and remove share it), so the add and the
  // removal can't overlap: parallel writes just earn a 429. The read is outside that limit, so it runs
  // alongside the add, and the swap costs two writes. Adding first means the status never shows empty.
  // Bot cards carry their status in the subtitle line instead of a react under them.
  const m = await api(`/channels/${channelId}/messages/${msgId}`);
  if (isCard(m)) {
    await cardStatus(channelId, m, kind).catch(() => {});
    kind = "clear";
  } else if (REACTS[kind])
    await api(`${base}/${encodeURIComponent(REACTS[kind])}/@me`, { method: "PUT" });
  for (const r of m.reactions ?? []) {
    if (!r.me || r.emoji.name === REACTS[kind]) continue;
    const e = r.emoji.id ? `${r.emoji.name}:${r.emoji.id}` : r.emoji.name;
    await api(`${base}/${encodeURIComponent(e)}/@me`, { method: "DELETE" });
  }
  return m;
}

// Joined replies show one status, on the latest: it takes over whatever the earlier ones had reached.
async function moveReact(channelId, from, to, fallback) {
  let kind = fallback;
  for (const id of from) {
    const m = await setReact(channelId, id, "clear").catch(() => null);
    const mine = m?.reactions?.find((r) => r.me)?.emoji.name;
    const was = Object.keys(REACTS).find((k) => REACTS[k] === mine);
    if (was && was !== "eyes" && was !== "done" && was !== "error") kind = was;
  }
  await setReact(channelId, to, kind);
  mutate((s) => {
    s.kinds = { ...s.kinds, [to]: { kind, channelId } };
    for (const id of from) if (s.kinds[id]) s.kinds[id] = { kind: "clear", channelId };
  });
}

function mark(msgId, status, note) {
  const ok = ["done", "skip", "in-progress", "needs-user"];
  if (!ok.includes(status)) throw new Error(`status must be one of ${ok.join(", ")}`);
  mutate((state) => {
    state.ledger[msgId] = {
      ...state.ledger[msgId],
      status,
      note,
      at: new Date().toISOString(),
    };
    delete state.ledger[msgId].open;
    for (const k of WATCH_KEYS) delete state.ledger[msgId][k];
  });
}

// Dispatch commits delivery itself, so ack only closes the caller's open posts (and, run by hand, moves
// the channel cursor). Kept for older agents and manual recovery.
function ack(msgId) {
  mutate((state) => {
    if (!ME && msgId && (!state.cursor || BigInt(msgId) > BigInt(state.cursor)))
      state.cursor = msgId;
    for (const v of Object.values(state.ledger)) if (!ME || v.agentId === ME) delete v.open;
  });
}

async function close(msgId) {
  const state = loadState();
  const tid = state.ledger[msgId]?.threadId ?? msgId;
  // Locked too, so a stray reply can't reopen it. Discord won't edit an archived thread, so an
  // already-archived one is reopened locked first (a locked thread takes no user replies).
  const t = await api(`/channels/${tid}`);
  if (t.thread_metadata?.archived)
    await api(`/channels/${tid}`, { method: "PATCH", body: { archived: false, locked: true } });
  // Drop everyone else from the thread so it leaves their sidebar (only possible while it's open).
  const me = (await api("/users/@me")).id;
  // Listing thread members needs the privileged members intent; try it, then add everyone the
  // thread touched: posters, mentions, button clickers and the root post's author (auto-joined).
  const users = new Set();
  const members = await api(`/channels/${tid}/thread-members?limit=100`).catch(() => null);
  for (const m of Array.isArray(members) ? members : []) users.add(m.user_id);
  const msgs = (await api(`/channels/${tid}/messages?limit=100`)) ?? [];
  const root = t.parent_id
    ? await api(`/channels/${t.parent_id}/messages/${tid}`).catch(() => null)
    : null;
  for (const m of root ? [...msgs, root] : msgs) {
    users.add(m.author?.id);
    for (const u of m.mentions ?? []) users.add(u.id);
    users.add(m.interaction_metadata?.user?.id ?? m.interaction?.user?.id);
  }
  users.delete(me);
  users.delete(undefined);
  for (const id of users)
    await api(`/channels/${tid}/thread-members/${id}`, { method: "DELETE" }).catch((e) =>
      console.error(`remove ${id}: ${e.message}`),
    );
  await api(`/channels/${tid}`, { method: "PATCH", body: { archived: true, locked: true } });
  mutate((s) => {
    s.ledger[msgId] = { ...s.ledger[msgId], closed: true };
  });
  await archiveOwner(state.ledger[msgId]?.agentId);
}

// A closed thread's agent is archived too (its workers with it: archiving cascades). A working agent
// is left to finish; reapIdle archives it once it's idle. The caller closing its own thread hands off
// to a detached watcher that archives it as soon as its turn ends.
async function archiveOwner(agentId) {
  if (!agentId) return;
  if (agentId === ME) {
    spawnChild(process.execPath, [fileURLToPath(import.meta.url), "archive-when-idle", ME], {
      detached: true,
      stdio: "ignore",
      // Pin the daemon: once this process exits the child is reparented and can't find it by ppid.
      env: { ...process.env, FROGG_CLI_DIST: cliDist() },
    }).unref();
    return;
  }
  try {
    const c = await daemon();
    const a = (await c.fetchAgent({ agentId }))?.agent;
    if (a && !a.archivedAt && !["running", "initializing"].includes(a.status))
      await c.archiveAgent(agentId);
  } catch (e) {
    console.error(`archive ${agentId}: ${e.message}`);
  }
}

// Poll until the agent's turn ends (up to 15 min), then archive it.
async function archiveWhenIdle(agentId) {
  const c = await daemon();
  for (let i = 0; i < 180; i++) {
    await new Promise((r) => setTimeout(r, 5000));
    const a = (await c.fetchAgent({ agentId }).catch(() => null))?.agent;
    if (!a || a.archivedAt) return;
    if (!["running", "initializing"].includes(a.status)) return c.archiveAgent(agentId);
  }
}

// Threads someone closed (archived) in Discord: stop tracking them and archive their agents.
// Reopened ones are tracked again.
async function sweepClosed(state) {
  const closed = (
    await Promise.all(
      tracked(state).map(([rootId, v]) =>
        api(`/channels/${v.threadId}`).then(
          (t) => (t.thread_metadata?.archived ? [rootId, v.agentId] : null),
          () => null,
        ),
      ),
    )
  ).filter(Boolean);
  // Closed threads someone reopened (a reply unarchives them): track them again, so the reply reaches
  // the owner. Only recent ones, to bound the reads.
  const recent = Date.now() - 30 * 864e5;
  const reopened = (
    await Promise.all(
      Object.entries(state.ledger)
        .filter(([, v]) => v.closed && v.threadId && Date.parse(v.repliedAt ?? 0) > recent)
        .map(([rootId, v]) =>
          api(`/channels/${v.threadId}`).then(
            (t) => (t.thread_metadata && !t.thread_metadata.archived ? rootId : null),
            () => null,
          ),
        ),
    )
  ).filter(Boolean);
  if (!closed.length && !reopened.length) return 0;
  mutate((s) => {
    for (const [rootId] of closed) s.ledger[rootId] = { ...s.ledger[rootId], closed: true };
    for (const rootId of reopened) s.ledger[rootId] = { ...s.ledger[rootId], closed: false };
  });
  await Promise.all(closed.map(([, agentId]) => archiveOwner(agentId)));
  return reopened.length;
}

// 👀 on new items the bot hasn't reacted to yet, so authors see within seconds that a run has them.
// Skips anything already reacted, so an agent's 🤔 is never downgraded.
async function seen(channelId, msgId) {
  const m = await api(`/channels/${channelId}/messages/${msgId}`);
  // Cards show it in their status line; only people's posts get the react.
  if (isCard(m)) return cardStatus(channelId, m, "eyes");
  if ((m.reactions ?? []).some((r) => r.me)) return;
  await api(
    `/channels/${channelId}/messages/${msgId}/reactions/${encodeURIComponent(REACTS.eyes)}/@me`,
    {
      method: "PUT",
    },
  );
}

// Routes new messages to agents. Each thread belongs to one agent, which keeps its context: a reply goes
// to that agent (steered into its turn if it is working, a new turn if it is idle or archived). Only a new
// post, or a thread with no live owner, boots a new agent. The messages themselves go into the agent's
// conversation, and state is committed only once that delivery succeeded, so a failure is retried next run.
async function dispatch(args) {
  const dry = args.includes("--dry-run");
  daemon().catch(() => {}); // ~1s import, overlapped with the Discord reads
  if (!dry) await migrateSent();
  // The listener's trigger is coalesced while a run is active, so keep going until a pass finds nothing.
  for (let pass = 0; pass < 5; pass++) if (!(await dispatchPass(dry, pass === 0)) || dry) break;
  if (dry) return;
  await runLocked(async () => {
    await watchdog();
    await watchChecks();
  }, 300_000);
  await reapIdle();
}

// Dispatch and the watch timer both act on the same agents and cards: one at a time. The lock is a
// directory holding the owner's pid, so a crashed run never blocks the next. Returns false when the
// lock was not taken within `waitMs`.
async function runLocked(fn, waitMs) {
  mkdirSync(STATE_DIR, { recursive: true });
  const until = Date.now() + waitMs;
  for (;;) {
    try {
      mkdirSync(RUN_LOCK);
      writeFileSync(join(RUN_LOCK, "pid"), String(process.pid));
      break;
    } catch (e) {
      if (e.code !== "EEXIST") throw e;
      let pid = 0;
      try {
        pid = Number(readFileSync(join(RUN_LOCK, "pid"), "utf8"));
      } catch {}
      let alive = false;
      try {
        alive = pid > 0 && process.kill(pid, 0);
      } catch {}
      const age = Date.now() - (statSync(RUN_LOCK, { throwIfNoEntry: false })?.mtimeMs ?? 0);
      if (!alive && age > 2000) rmSync(RUN_LOCK, { recursive: true, force: true });
      else if (Date.now() > until) return false;
      else await new Promise((r) => setTimeout(r, 250));
    }
  }
  try {
    await fn();
    return true;
  } finally {
    rmSync(RUN_LOCK, { recursive: true, force: true });
  }
}

async function watch() {
  const ran = await runLocked(async () => {
    await watchdog();
    await watchChecks();
  }, 0);
  if (!ran) console.error("watch: dispatch is running; skipped");
}

// The thread for a root post, created (named after the post) if the bot never replied there.
async function ensureThread(rootId) {
  const tid = loadState().ledger[rootId]?.threadId;
  if (tid) return tid;
  const { channelId } = settings();
  const m = await api(`/channels/${channelId}/messages/${rootId}`);
  const id =
    m.thread?.id ??
    (
      await api(`/channels/${channelId}/messages/${rootId}/threads`, {
        method: "POST",
        body: {
          name: (text(m).split("\n")[0] || "frogg triage").slice(0, 90),
          auto_archive_duration: 10080,
        },
      })
    ).id;
  mutate((s) => {
    s.ledger[rootId] = { ...s.ledger[rootId], threadId: id };
  });
  return id;
}

const NUDGE_CAP = 3;
const pendingOf = (fam, rootId) =>
  fam
    .filter((a) => !a.archivedAt)
    .flatMap((a) =>
      (a.pendingPermissions ?? []).map((request) => ({
        rootId,
        agentId: a.id,
        agentTitle: a.title,
        request,
      })),
    );
// Runs on the watch timer and after every dispatch, under the run lock:
// - pending permission requests on an open thread's owner or its workers get one Approve/Deny card
//   each; a click is answered through the daemon, and the card then shows the outcome;
// - the thread's progress card subtitle shows Working, Waiting on approval or Stopped;
// - a stopped owner whose item has been quiet for 10, then 30 minutes is nudged to post an update.
async function watchChecks() {
  try {
    const c = await daemon();
    const all = await agentList(c);
    const state = loadState();
    const now = Date.now();
    const pending = [];
    const states = new Map();
    for (const rootId of openRoots(state)) {
      const fam = family(all, state.ledger[rootId].agentId);
      // The reaper archives an idle owner, and the agent list leaves archived agents out: an empty
      // family is a stopped owner, still nudged (a message unarchives and resumes it).
      states.set(rootId, classify(fam));
      pending.push(...pendingOf(fam, rootId));
    }
    await permissionCards(c, pending);
    await cardStates(states);
    let woke = 0;
    for (const [rootId, st] of states) {
      const e = threadEntry(loadState(), rootId);
      const due = nudgeDue(e, now, st);
      if (!due || woke >= NUDGE_CAP) continue;
      woke++;
      mutate((s) => {
        s.ledger[rootId] = { ...s.ledger[rootId], [`nudge${due}At`]: new Date().toISOString() };
      });
      console.error(`watch: ${rootId} quiet ${due} min; nudging ${e.agentId}`);
      await steer(e.agentId, [
        {
          text: `[status] Your work on post ${rootId} has stopped: nothing is running and there has been no update for ${due} minutes. Reply in the thread now with what finished, what failed, or what you are waiting on (\`scripts/discord/triage done --item ${rootId} -\`, or \`say\` if work resumes). Don't end a turn while a background job still runs; wait for it in your turn.`,
          images: [],
        },
      ]).catch((x) => console.error(`watch nudge ${e.agentId}: ${x.message}`));
    }
    for (const [rootId, st] of states) {
      const e = threadEntry(loadState(), rootId);
      if (!fallbackDue(e, now, st)) continue;
      mutate((s) => {
        s.ledger[rootId] = { ...s.ledger[rootId], stopPostAt: new Date().toISOString() };
      });
      const tid = e.threadId ?? rootId;
      console.error(`watch: ${rootId} still stopped after a wake; posting in ${tid}`);
      await api(`/channels/${tid}/messages`, {
        method: "POST",
        body: {
          flags: 1 << 15, // IS_COMPONENTS_V2
          components: [
            card(
              "stopped",
              "The agent stopped without replying\nIt ended its turn with nothing running and no outcome posted.\n---\nReply here to restart it.",
              [],
              null,
              (() => {
                try {
                  return [{ label: "Open in Frogg", url: sessionLink(e.agentId) }];
                } catch {
                  return [];
                }
              })(),
            ),
          ],
          allowed_mentions: { parse: [] },
        },
      }).catch((x) => console.error(`watch post ${tid}: ${x.message}`));
    }
  } catch (x) {
    console.error(`watch: ${x.message}`);
  }
}

// Keeps each open thread's progress card subtitle on its state, editing only when the text differs
// (a new progress step resets it). The <t:R> stamp keeps the elapsed time current.
async function cardStates(states) {
  for (const [rootId, st] of states) {
    const e = loadState().ledger[rootId];
    const tid = e.threadId;
    const cardId = tid && loadState().progressCard?.[tid];
    if (!cardId) continue;
    const since = e.cardState === st && e.cardSince ? Date.parse(e.cardSince) : Date.now();
    const m = await api(`/channels/${tid}/messages/${cardId}`).catch(() => null);
    const head = isCard(m) ? m.components[0].components?.[0] : null;
    const next = head?.type === 10 ? statusLine(head.content, st, since) : null;
    // A stopped card turns orange (warning); it goes back to amber once work resumes.
    const accent = st === "stopped" ? CARDS.stopped.color : CARDS.progress.color;
    const box = isCard(m) ? m.components[0] : null;
    if (next && (next !== head.content || box.accent_color !== accent)) {
      head.content = next;
      box.accent_color = accent;
      const ok = await api(`/channels/${tid}/messages/${cardId}`, {
        method: "PATCH",
        body: { flags: m.flags, components: m.components },
      }).catch((x) => console.error(`watch card ${cardId}: ${x.message}`));
      if (!ok) continue;
    }
    mutate((s) => {
      s.ledger[rootId] = {
        ...s.ledger[rootId],
        cardState: st,
        cardSince: new Date(since).toISOString(),
      };
    });
  }
}

function disableButtons(cs = []) {
  return cs.map((x) => ({
    ...x,
    ...(x.type === 2 && x.custom_id ? { disabled: true } : {}),
    ...(x.components ? { components: disableButtons(x.components) } : {}),
  }));
}

// The permission card's subtitle becomes the outcome; its buttons are disabled. Never deleted.
async function settlePermCard(p, outcome) {
  const m = await api(`/channels/${p.threadId}/messages/${p.msgId}`).catch(() => null);
  const box = isCard(m) ? m.components[0] : null;
  if (box?.components?.[0]?.type === 10) {
    const head = box.components[0];
    head.content = head.content.replace(
      /\n-# [^\n]*/,
      `\n-# ${outcome} · <t:${Math.floor(Date.now() / 1000)}:R>`,
    );
    box.components = disableButtons(box.components);
    await api(`/channels/${p.threadId}/messages/${p.msgId}`, {
      method: "PATCH",
      body: { flags: m.flags, components: m.components },
    }).catch((x) => console.error(`watch perm card ${p.msgId}: ${x.message}`));
  }
  mutate((s) => {
    s.perms[permKey(p.agentId, p.requestId)] = {
      ...p,
      outcome,
      settledAt: new Date().toISOString(),
    };
  });
}

function permBody(p) {
  const r = p.request;
  const input = r.input ? JSON.stringify(r.input, null, 1).slice(0, 900) : "";
  return [
    `Permission needed: ${r.title ?? r.name}`.slice(0, 200),
    `-# ${p.agentTitle ?? p.agentId} asks to run **${r.name}**${r.kind && r.kind !== "tool" ? ` (${r.kind})` : ""}.`,
    ...(r.description ? [r.description.slice(0, 600)] : []),
    ...(input ? ["```json", input.split("```").join("` ``"), "```"] : []),
  ].join("\n");
}

async function permissionCards(c, pending) {
  const { post, gone } = planPerms(pending, loadState().perms);
  for (const p of post) {
    const tid = await ensureThread(p.rootId).catch((x) => {
      console.error(`watch perm ${p.request.id}: no thread: ${x.message}`);
      return null;
    });
    if (!tid) continue;
    const ask = [
      { i: 0, label: "Approve", danger: false },
      { i: 1, label: "Deny", danger: true },
    ];
    const box = card("needs", permBody(p), [], ask, sessionButtons([`Open session=${p.agentId}`]));
    const m = await api(`/channels/${tid}/messages`, {
      method: "POST",
      body: { flags: 1 << 15, components: [box], allowed_mentions: { parse: [] } },
    }).catch((x) => console.error(`watch perm ${p.request.id}: ${x.message}`));
    if (!m) continue;
    console.error(`watch: permission ${p.request.id} on ${p.agentId} carded in ${tid}`);
    mutate((s) => {
      s.perms = {
        ...s.perms,
        [permKey(p.agentId, p.request.id)]: {
          rootId: p.rootId,
          agentId: p.agentId,
          requestId: p.request.id,
          threadId: tid,
          msgId: m.id,
          at: new Date().toISOString(),
        },
      };
    });
  }
  const goneSet = new Set(gone);
  for (const [k, p] of Object.entries(loadState().perms ?? {})) {
    if (p.outcome) continue;
    const m = await api(`/channels/${p.threadId}/messages/${p.msgId}`).catch(() => null);
    const pick = permPick(m?.components);
    if (goneSet.has(k))
      await settlePermCard(
        p,
        pick ? `☑️ Already resolved (${pick.user} clicked late)` : "☑️ Resolved in Frogg",
      );
    else if (pick) {
      const response = pick.allow
        ? { behavior: "allow" }
        : { behavior: "deny", message: `Denied from Discord by ${pick.user}` };
      try {
        await c.respondToPermissionAndWait(p.agentId, p.requestId, response);
        await settlePermCard(p, `${pick.allow ? "✅ Approved" : "🚫 Denied"} by ${pick.user}`);
      } catch (x) {
        console.error(`watch perm ${p.requestId}: respond: ${x.message}`);
      }
    }
  }
  // Settled cards are forgotten after a week.
  mutate((s) => {
    for (const [k, p] of Object.entries(s.perms ?? {}))
      if (p.settledAt && Date.now() - Date.parse(p.settledAt) > 7 * 864e5) delete s.perms[k];
  });
}

const agentList = async (c) => {
  const r = await c.fetchAgents({});
  return (r.entries ?? r.agents ?? r).map((e) => e.agent ?? e);
};
// Agents with a live child (a worker or mockup agent they spawned). Archiving cascades to children, so
// these must not be reaped, and an idle parent waiting on one has not stalled.
const busyParents = (all) =>
  new Set(
    all
      .filter((a) => !a.archivedAt && ["running", "initializing"].includes(a.status))
      .map((a) => a.labels?.["frogg.parent-agent-id"])
      .filter(Boolean),
  );

// Silent stall checks; nothing is posted to Discord and each owner is woken at most once, so its own
// card is the outcome.
// - Open item: the owner stopped without `triage done` and no worker of its is running.
// - Held item (`triage hold`): its worker was seen running (workerSeen) and has since stopped.
//   A hold with no worker (a to-do) is left alone.
// Owners the daemon no longer knows (e.g. from another daemon) are skipped. `mark` resets the keys.
const WATCH_KEYS = [
  "watchdogAt",
  "workerSeen",
  "heldWokeAt",
  "nudge10At",
  "nudge30At",
  "nudge2At",
  "stopPostAt",
  "cardState",
  "cardSince",
];
async function watchdog() {
  try {
    const c = await daemon();
    const all = await agentList(c);
    const byId = new Map(all.map((a) => [a.id, a]));
    const busy = busyParents(all);
    const stamp = (rootId, key) =>
      mutate((s) => {
        s.ledger[rootId] = { ...s.ledger[rootId], [key]: new Date().toISOString() };
      });
    const wake = (agentId, text) =>
      steer(agentId, [{ text, images: [] }]).catch((x) =>
        console.error(`watchdog wake ${agentId}: ${x.message}`),
      );
    for (const [rootId, e] of Object.entries(loadState().ledger)) {
      if (e.closed || !e.agentId) continue;
      const a = byId.get(e.agentId);
      if (!a) continue;
      const ownerBusy = ["running", "initializing"].includes(a.status) || busy.has(e.agentId);
      if (!e.status && e.open && !ownerBusy && !e.watchdogAt) {
        stamp(rootId, "watchdogAt");
        console.error(`watchdog: ${rootId} owner ${e.agentId} stopped without a reply`);
        await wake(
          e.agentId,
          `[watchdog] Your turn on post ${rootId} ended without \`triage done\`. Finish the item and answer with \`scripts/discord/triage done --item ${rootId} -\` (or \`hold\` if a worker still owns it).`,
        );
      } else if (e.status === "in-progress" && busy.has(e.agentId) && !e.workerSeen) {
        stamp(rootId, "workerSeen");
      } else if (e.status === "in-progress" && e.workerSeen && !ownerBusy && !e.heldWokeAt) {
        stamp(rootId, "heldWokeAt");
        console.error(`watchdog: ${rootId} worker stopped; waking ${e.agentId}`);
        await wake(
          e.agentId,
          `[worker done] The worker on held post ${rootId} has stopped. Check its result and close the item with \`scripts/discord/triage done --item ${rootId} -\` (or \`--card error\` if it failed). One short card; end your turn.`,
        );
      }
    }
  } catch (x) {
    console.error(`watchdog: ${x.message}`);
  }
}

// Older dispatch tracked delivery in a "sent" list and left the commit to the agent's ack. Commit what it
// already delivered into the cursors, so nothing is sent twice, then drop the old bookkeeping.
async function migrateSent() {
  const state = loadState();
  if (!state.sent && !state.pulled && !state.steered) return;
  const old = new Set(state.sent ?? state.steered ?? []);
  const [replies, picked] = await Promise.all([threadReplies(state), answers(state)]);
  mutate((s) => {
    // Oldest first, and only up to the first reply that was never sent, so none is skipped.
    const blocked = new Set();
    for (const [rootId, m] of replies) {
      if (blocked.has(rootId) || !old.has(m.id)) {
        blocked.add(rootId);
        continue;
      }
      s.ledger[rootId] = { ...s.ledger[rootId], threadCursor: m.id };
    }
    for (const a of picked)
      if (old.has(`answer:${a.askId}`) && s.asks?.[a.askId]) s.asks[a.askId].answered = true;
    delete s.sent;
    delete s.steered;
    delete s.pulled;
  });
}

// One read-route-deliver pass. Returns whether it found anything to deliver.
// Clean up clicks run as a script, with no agent turn: remove the thread's merged branches and
// worktrees, say so, close the thread. Returns the answers left for agents; one the script won't take
// carries the reason in its label.
async function autoClean(picked, replies, state) {
  const left = [];
  for (const a of picked) {
    const e = state.ledger[a.rootId];
    if (!isCleanup(a.label) || !e?.refs) {
      left.push(a);
      continue;
    }
    try {
      // Something else was said or picked in the thread too: that is for the agent.
      if (
        replies.some(([r]) => r === a.rootId) ||
        picked.some((b) => b !== a && b.rootId === a.rootId)
      )
        throw new Error("the thread has other new messages");
      const all = (await agentList(await daemon())).filter((x) => !x.archivedAt);
      const running = all.filter((x) => ["running", "initializing"].includes(x.status));
      if (
        family(all, e.agentId).some((x) => running.includes(x)) ||
        busyParents(all).has(e.agentId)
      )
        throw new Error("the session is still working");
      const plan = planCleanup(
        e.refs,
        REPO,
        running.map((x) => x.cwd),
      );
      if (plan.why) throw new Error(plan.why);
      runCleanup(plan.branches, REPO);
      const what = plan.branches.map((b) => `\`${b}\``).join(", ");
      await reply([
        a.rootId,
        "--plain",
        "--done",
        a.askId,
        what ? `Cleaned up ${what}` : "Wrapped up",
      ]);
      mutate((s) => {
        if (s.asks?.[a.askId]) s.asks[a.askId].answered = true;
      });
    } catch (err) {
      console.error(`clean up ${a.rootId}: ${err.message}; handing it to the agent`);
      left.push({ ...a, label: `${a.label} (script stopped: ${err.message})` });
      continue;
    }
    await close(a.rootId).catch((err) => console.error(`close ${a.rootId}: ${err.message}`));
    console.log(`cleaned up (thread:${a.rootId})`);
  }
  return left;
}

async function dispatchPass(dry, sweep) {
  const { channelId, allowed } = settings();
  const state = loadState();
  const [channel, replies, clicked, reopened] = await Promise.all([
    fetchAfter(channelId, state.cursor),
    threadReplies(state, allowed),
    answers(state, allowed),
    dry || !sweep ? 0 : sweepClosed(state).catch((e) => (console.error(`sweep: ${e.message}`), 0)),
  ]);
  const picked = dry ? clicked : await autoClean(clicked, replies, state);
  // A post already handed to an agent (the cursor stopped before an earlier failure) is not sent twice.
  const human = channel.filter(
    (m) =>
      !m.author.bot &&
      (!allowed.length || allowed.includes(m.author.id)) &&
      !state.ledger[m.id]?.agentId,
  );
  // One job per target: an existing thread owner, or a new agent for one author's posts.
  const jobs = new Map();
  const job = (key, init) =>
    jobs.get(key) ??
    jobs
      .set(key, {
        posts: [],
        context: [],
        replies: [],
        answers: [],
        heads: [],
        ...init,
      })
      .get(key);
  const threadJob = (rootId) =>
    job(`thread:${rootId}`, {
      owner: state.ledger[rootId]?.agentId,
      roots: [rootId],
    });
  for (const [rootId, m] of replies) {
    const j = threadJob(rootId);
    j.replies.push([rootId, m]);
    j.heads = [{ channel: state.ledger[rootId]?.threadId ?? rootId, id: m.id }];
  }
  for (const a of picked) threadJob(a.rootId).answers.push(a);
  // Every post is its own item, agent and thread. Only a text-less attachment (a screenshot sent just
  // after its post) by the same author within two minutes joins that post, so unrelated posts sent close
  // together never share a thread.
  const at = (id) => Number(BigInt(id) >> 22n) + 1420070400000;
  const attachmentOnly = (m) => !String(m.content ?? "").trim() && (m.attachments?.length ?? 0) > 0;
  const pending = Object.entries(state.ledger).filter(
    ([, v]) => v.open && v.agentId && !v.threadId,
  );
  let last = null;
  for (const m of human) {
    if (replyToUser(m)) continue;
    const near = (id) => at(m.id) - at(id) < 120_000;
    const prior = attachmentOnly(m)
      ? pending.findLast(([id, v]) => v.authorId === m.author.id && near(id))
      : null;
    const j =
      attachmentOnly(m) && last?.author === m.author.id && near(last.id)
        ? last.job
        : prior
          ? threadJob(prior[0])
          : job(`post:${m.id}`, { roots: [], title: text(m) });
    if (!attachmentOnly(m) || !last) last = { author: m.author.id, id: m.id, job: j };
    j.posts.push(m);
    j.heads = [{ channel: channelId, id: m.id }];
  }
  // A reply to another person is context for what it answers: a post in this batch, else the thread of
  // the post it quotes, else this batch's first new agent. With none of those it waits for the next run.
  const held = [];
  for (const m of human.filter(replyToUser)) {
    const ref = m.referenced_message.id;
    const all = [...jobs.values()];
    const j =
      all.find((x) => x.posts.some((p) => p.id === ref)) ??
      (state.ledger[ref]?.agentId ? threadJob(ref) : null) ??
      all.find((x) => x.posts.length && !x.owner);
    if (j) j.context.push(m);
    else held.push(m.id);
  }
  for (const [k, j] of jobs)
    if (!j.posts.length && !j.replies.length && !j.answers.length) jobs.delete(k);
  if (dry) {
    for (const [k, j] of jobs)
      console.log(`${k}: ${j.owner ?? "new agent"}\n${await render(j, state)}`);
    return jobs.size > 0;
  }
  // Render every job first, then send one message per live owner, so its threads' news arrive together.
  const entries = [...jobs];
  const now = loadState(); // an agent may have answered since this pass began
  for (const [, j] of entries) {
    j.joined = joinedReplies(now, j.replies, j.owner);
    j.parts = await parts(j, state);
  }
  const relay = await relays();
  const owners = new Map();
  await Promise.all(
    [...new Set(entries.map(([, j]) => j.owner).filter(Boolean))].map(async (id) =>
      owners.set(id, await agentStatus(id)),
    ),
  );
  const sends = new Map();
  for (const [, j] of entries)
    if (owners.get(j.owner)) sends.set(j.owner, [...(sends.get(j.owner) ?? []), j]);
  const sent = new Map(
    [...sends].map(([id, js]) => [
      id,
      steer(
        id,
        prompts(
          js.flatMap((j) => j.parts),
          { head: WAKE_HEAD, foot: HOWTO, relay },
        ),
      ).then(
        () => true,
        (e) => (console.error(`steer ${id}: ${e.message}; spawning new agents`), false),
      ),
    ]),
  );
  const results = await Promise.allSettled(
    entries.map(async ([key, j]) => {
      const live = owners.get(j.owner);
      if (live && (await sent.get(j.owner))) {
        await supersedeAsks(j).catch(() => {});
        commit(j, j.owner);
        const busy = live === "running" || live === "initializing";
        await Promise.all(
          j.heads.map((h) =>
            j.joined.length
              ? moveReact(h.channel, j.joined, h.id, busy ? "eyes" : "thinking")
              : busy
                ? seen(h.channel, h.id)
                : setReact(h.channel, h.id, "thinking"),
          ),
        ).catch((e) => console.error(`${key}: react: ${e.message}`));
        await answerCards(state, j).catch((e) =>
          console.error(`${key}: answer card: ${e.message}`),
        );
        return `${busy ? "steered" : "woke"} ${j.owner} (${key})`;
      }
      const topic =
        j.title ??
        (await api(`/channels/${state.ledger[j.roots[0]]?.threadId ?? j.roots[0]}`).then(
          (t) => t.name,
          () => null,
        ));
      const agent = await spawn(
        prompts(j.parts, { head: firstHead(j), foot: HOWTO, relay }),
        topic,
      );
      await supersedeAsks(j).catch(() => {});
      commit(j, agent.id);
      await Promise.all(j.heads.map((h) => moveReact(h.channel, j.joined, h.id, "thinking"))).catch(
        (e) => console.error(`${key}: thinking react failed: ${e.message}`),
      );
      await answerCards(state, j).catch((e) => console.error(`${key}: answer card: ${e.message}`));
      return `spawned ${agent.id} (${key})`;
    }),
  );
  // The channel cursor stops before the first post that wasn't delivered (or is held), so it is retried.
  const keys = entries.map(([k]) => k);
  const failed = results.flatMap((r, i) => {
    if (r.status === "fulfilled") return [];
    console.error(`${keys[i]}: ${r.reason?.message ?? r.reason}`);
    const j = jobs.get(keys[i]);
    return [...j.posts, ...j.context].map((m) => m.id);
  });
  const stop = [...failed, ...held].sort((a, b) => (BigInt(a) < BigInt(b) ? -1 : 1))[0];
  const upTo = channel.filter((m) => !stop || BigInt(m.id) < BigInt(stop)).at(-1)?.id;
  if (upTo)
    mutate((s) => {
      if (!s.cursor || BigInt(upTo) > BigInt(s.cursor)) s.cursor = upTo;
    });
  const done = results.filter((r) => r.status === "fulfilled").map((r) => r.value);
  console.log(done.length ? done.join("\n") : "nothing new");
  // A thread reopened this pass was still read as closed above: go again so its replies are routed.
  return done.length > 0 || reopened > 0;
}

const hhmm = (ts) => (ts ? new Date(ts).toISOString().slice(11, 16) : "");
const indent = (s) => s.replace(/\n/g, "\n  ");

// One readable block per message: the ids the agent needs for reply/react, who said what, and the
// local path of each attachment (images are also attached to the prompt itself).
async function line(m, state, { rootId, context } = {}) {
  const head = rootId
    ? `[reply ${m.id} in thread ${rootId}]`
    : context
      ? `[context ${m.id}, replying to ${m.referenced_message?.author?.username ?? "someone"}]`
      : `[post ${m.id}]`;
  const files = (await download(m)).map((f) => `\n  ${isImage(f) ? "image" : "file"}: ${f}`);
  return `${head} ${m.author.username} ${hhmm(m.timestamp)} UTC:\n  ${indent(text(m) || "(no text)")}${files.join("")}`;
}

// A job's messages in prompt order, each with its author, images and its `onBehalfOf.items` entry:
// [{ who, lines, images, items }].
async function parts(j, state) {
  const out = [];
  const threadOf = (rootId) => state.ledger[rootId]?.threadId ?? rootId;
  const add = async (kind, m, opts = {}) =>
    out.push({
      who: whoOf(m.author),
      lines: [await line(m, state, opts)],
      images: await imagesOf(m),
      items: [
        relayItem(kind, m, {
          text: text(m),
          threadId: kind === "context" ? undefined : threadOf(opts.rootId ?? m.id),
          threadTitle: j.title,
          images: (await download(m)).filter(isImage),
        }),
      ],
    });
  for (const m of j.posts) await add("post", m);
  for (const m of j.context) await add("context", m, { context: true });
  for (const [rootId, m] of j.replies) await add("reply", m, { rootId });
  if (j.joined?.length) out.at(-1).lines.push(`  ${joinNote(j.joined)}`);
  // An answer click knows only the username; borrow the id when that person also wrote in this job.
  const ids = new Map(
    [...j.posts, ...j.context, ...j.replies.map(([, m]) => m)].map((m) => [
      m.author.username,
      m.author,
    ]),
  );
  for (const a of j.answers)
    out.push({
      who: whoOf(ids.get(a.author) ?? { id: `user:${a.author}`, username: a.author }),
      lines: [
        `[answer to ask ${a.askId} in thread ${a.rootId}] ${a.author} picked ${a.choice} "${a.label}"`,
      ],
      images: [],
      items: [
        answerItem(a, {
          threadId: threadOf(a.rootId),
          threadTitle: j.title,
          question: state.asks?.[a.askId]?.question,
        }),
      ],
    });
  return out;
}

async function render(j, state) {
  return (await parts(j, state)).flatMap((p) => p.lines).join("\n");
}

const isImage = (f) => /\.(png|jpe?g|gif|webp)$/i.test(f);
const MIME = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
};

// Screenshots go in as images, so the agent sees them without a Read. Large files stay path-only.
async function imagesOf(m) {
  const out = [];
  for (const f of await download(m)) {
    if (!isImage(f) || statSync(f).size > 4_000_000) continue;
    out.push({
      data: readFileSync(f).toString("base64"),
      mimeType: MIME[f.split(".").pop().toLowerCase()],
    });
  }
  return out;
}

const HOWTO =
  "Answer with `scripts/discord/triage done -` (reply on stdin). It acts on the latest message above; `--item <id>` picks another. 🤔 is already set.";

const WAKE_HEAD =
  "New messages in your #frogg-app thread(s). Finish anything mid-edit, then handle them.";

const firstHead = (j) =>
  [
    "Act as the discord-triage agent: read and follow .claude/agents/discord-triage.md in this repo.",
    j.posts.length
      ? `You own ${j.posts.length} new #frogg-app post(s) and the thread you open for them.`
      : "You now own an existing #frogg-app thread that an earlier agent answered; read it with `thread <id>` before replying.",
  ].join("\n");

// A typed reply in a thread supersedes its open ask cards: disable their buttons and close the ask,
// so nobody clicks an option after already answering in words. Runs before commit reads the asks.
const disableRows = (cs = []) =>
  cs.map((c) =>
    c.type === 2 && c.style !== 5
      ? { ...c, disabled: true }
      : c.type === 3
        ? { ...c, disabled: true }
        : c.components
          ? { ...c, components: disableRows(c.components) }
          : c,
  );
async function supersedeAsks(j) {
  const roots = new Set(j.replies.map(([rootId]) => rootId));
  if (!roots.size) return;
  const picked = new Set(j.answers.map((a) => a.askId));
  const open = Object.entries(loadState().asks ?? {}).filter(
    ([id, a]) => a.buttons && !a.answered && roots.has(a.rootId) && !picked.has(id),
  );
  for (const [askId, a] of open) {
    const m = await api(`/channels/${a.threadId}/messages/${askId}`).catch(() => null);
    if (m?.components)
      await api(`/channels/${a.threadId}/messages/${askId}`, {
        method: "PATCH",
        body: { flags: m.flags, components: disableRows(m.components) },
      }).catch((e) => console.error(`supersede ${askId}: ${e.message}`));
    mutate((s) => {
      if (s.asks?.[askId]) s.asks[askId].answered = true;
    });
  }
}

// Records a delivered job: its posts open in the ledger for that agent, its threads owned by it, thread
// cursors past the delivered replies, answered asks closed. Runs only after the agent has the messages.
function commit(j, agentId) {
  mutate((s) => {
    for (const m of j.posts)
      s.ledger[m.id] = {
        ...s.ledger[m.id],
        agentId,
        open: true,
        authorId: m.author.id,
        deliveredAt: new Date().toISOString(),
      };
    for (const m of j.context)
      s.ledger[m.id] = {
        ...s.ledger[m.id],
        agentId,
        status: s.ledger[m.id]?.status ?? "skip",
      };
    for (const r of j.roots)
      s.ledger[r] = { ...s.ledger[r], agentId, deliveredAt: new Date().toISOString() };
    for (const [rootId, m] of j.replies) {
      const cur = s.ledger[rootId]?.threadCursor;
      if (!cur || BigInt(m.id) > BigInt(cur))
        s.ledger[rootId] = { ...s.ledger[rootId], threadCursor: m.id };
    }
    // Replies read as part of a later one need no answer of their own.
    for (const id of j.joined ?? [])
      if (!s.ledger[id]?.status)
        s.ledger[id] = {
          ...s.ledger[id],
          status: "skip",
          note: `read with ${j.replies.at(-1)[1].id}`,
          at: new Date().toISOString(),
        };
    for (const a of j.answers) if (s.asks?.[a.askId]) s.asks[a.askId].answered = true;
    // What `triage` acts on by default: this job's thread and its latest message (the one with the react).
    const root = j.roots[0] ?? j.posts.at(-1)?.id;
    const last = j.heads.at(-1)?.id ?? null;
    const items = { ...s.items };
    for (const m of [...j.posts, ...j.replies.map(([, x]) => x)]) items[m.id] = { root, agentId };
    // An answered ask card is an item in its thread, so `--item <askId>` looks it up there.
    for (const a of j.answers) items[a.askId] = { root: a.rootId, agentId };
    s.items = Object.fromEntries(Object.entries(items).slice(-300));
    s.current = {
      ...s.current,
      [agentId]: { root, item: last ?? j.answers.at(-1)?.askId ?? null, inThread: !!j.roots[0] },
    };
  });
}

// One shared client per process: importing the CLI client alone costs ~1s. process.exit closes it.
let client;
function daemon() {
  client ??= (async () => {
    // The daemon's own CLI resolves its host (FROGG_HOST, else its home's pid file) and credentials.
    const { connectToDaemon } = await import(join(cliDist(), "utils/client.js"));
    return connectToDaemon({ timeout: 30000 });
  })();
  return client;
}

function paz() {
  const cfg = JSON.parse(readFileSync(join(needHome(), "config.json"), "utf8"));
  const acct = cfg.providerAccounts?.claude?.accounts?.find((a) => a.name?.toLowerCase() === "paz");
  return acct?.id;
}

// Triage agents are named after their task, so they're found by this label rather than their title.
const TRIAGE_ROLE = "discord-triage";
// What the daemon stamps on agents made over its plugin API: clients list them in the plugin's
// Sessions tab. These are made over the WebSocket, so they carry it themselves.
const CREATED_BY = { "frogg.createdBy": "plugin:frogg.discord" };
const isTriage = (a) => a.labels?.role === TRIAGE_ROLE || a.title?.startsWith("Discord triage");

// Triage sessions read "DISCORD: <topic>" so they stand out among other agents in Frogg.
const agentName = (topic) => `DISCORD: ${topic}`.slice(0, 60);

async function rename(agentId, name) {
  try {
    await (await daemon()).updateAgent(agentId, { name: agentName(name) });
  } catch (e) {
    console.error(`rename: ${e.message}`);
  }
}

// Whether the daemon stamps relayed authors (`onBehalfOf`). server_info lands just after connect.
async function relays() {
  const c = await daemon();
  for (let i = 0; i < 20 && !c.getLastServerInfoMessage?.(); i++)
    await new Promise((r) => setTimeout(r, 100));
  return c.getLastServerInfoMessage?.()?.features?.messageOnBehalfOf === true;
}

// `list` is from relay.mjs prompts(): the first prompt starts the agent, any others (more authors)
// are steered into that first turn in order.
async function spawn(list, topic) {
  const [first, ...more] = list;
  const { text: prompt, images } = first;
  const c = await daemon();
  const short = String(topic ?? "")
    .split("\n")[0]
    .replace(/<@!?\d+>/g, "")
    .trim()
    .slice(0, 40);
  const opts = {
    provider: "claude",
    model: "opus", // Opus 5.5
    thinkingOptionId: "low",
    cwd: process.env.FROGG_DISCORD_REPO ?? REPO,
    title: short ? agentName(short) : "Discord triage",
    labels: { role: TRIAGE_ROLE, ...CREATED_BY },
    initialPrompt: prompt,
    ...(images.length ? { images } : {}),
    ...(first.onBehalfOf ? { onBehalfOf: first.onBehalfOf } : {}),
    modeId: "bypassPermissions",
    providerAccountId: paz(),
  };
  // Every triage agent shares one workspace, so the sidebar shows one "Discord triage" row rather than a
  // new workspace per agent. If that workspace is gone (archived), make a fresh one and remember it.
  const ws = loadState().workspaceId;
  let agent;
  try {
    agent = await c.createAgent(ws ? { ...opts, workspaceId: ws } : opts);
  } catch (e) {
    if (!ws) throw e;
    console.error(`workspace ${ws}: ${e.message}; making a new one`);
    agent = await c.createAgent(opts);
  }
  if (agent.workspaceId && agent.workspaceId !== ws) {
    mutate((s) => {
      s.workspaceId = agent.workspaceId;
    });
    await c.setWorkspaceTitle(agent.workspaceId, "Discord triage").catch(() => {});
  }
  // The agent exists and has the first author's messages: a failed follow-up is logged, not retried,
  // or the next dispatch would spawn a second agent for the same posts.
  if (more.length)
    await steer(agent.id, more).catch((e) =>
      console.error(`spawn ${agent.id}: later authors not sent: ${e.message}`),
    );
  return agent;
}

// Sends relay.mjs prompts() in order, one per author run, each stamped with its author.
async function steer(agentId, list) {
  const c = await daemon();
  for (const { text, images, onBehalfOf } of list) {
    const base = {
      activeTurnBehavior: "steer",
      ...(onBehalfOf ? { onBehalfOf } : {}),
    };
    try {
      await c.sendAgentMessage(agentId, text, {
        ...base,
        ...(images.length ? { images } : {}),
      });
    } catch (e) {
      if (!images.length) throw e;
      console.error(`steer ${agentId} with images: ${e.message}; sending text only`);
      await c.sendAgentMessage(agentId, text, base);
    }
  }
}

// Finished triage agents hold a ~250MB provider process each. Archive them: a new message to an archived
// agent unarchives and resumes it with its context, so nothing is lost.
async function reapIdle() {
  try {
    const c = await daemon();
    const all = await agentList(c);
    const busy = busyParents(all);
    for (const a of all)
      if (isTriage(a) && !a.archivedAt && a.status === "idle" && !busy.has(a.id))
        await c.archiveAgent(a.id);
    await reapWorkspaces(c);
  } catch (e) {
    console.error(`reap: ${e.message}`);
  }
}

// Older dispatch made a workspace per agent on the triage checkout. Archive every one but the shared
// workspace once nothing in it is running. The checkout itself is not a Frogg-owned worktree, so
// archiving a workspace record never removes it from disk.
async function reapWorkspaces(c) {
  const keep = loadState().workspaceId;
  if (!keep) return;
  const cwd = process.env.FROGG_DISCORD_REPO ?? REPO;
  const r = await c.fetchAgents({});
  const busy = new Set(
    (r.entries ?? r.agents ?? r)
      .map((e) => e.agent ?? e)
      // Workspaces with a working agent, or any agent that isn't a triage agent (a worker it spawned),
      // are left alone.
      .filter(
        (a) => !a.archivedAt && ((a.status !== "idle" && a.status !== "closed") || !isTriage(a)),
      )
      .map((a) => a.workspaceId),
  );
  const { entries } = await c.fetchWorkspaces({});
  for (const w of entries ?? []) {
    if (w.workspaceDirectory !== cwd || w.id === keep || w.archivedAt || busy.has(w.id)) continue;
    await c.archiveWorkspace(w.id).catch((e) => console.error(`reap ${w.id}: ${e.message}`));
  }
}

// The agent's status ("running", "idle", ...; "archived" when archived), or null if it's gone.
async function agentStatus(id) {
  try {
    const c = await daemon();
    const a = (await c.fetchAgent({ agentId: id }))?.agent;
    if (!a) return null;
    return a.archivedAt ? "archived" : a.status;
  } catch {
    return null;
  }
}

// Discord only hyperlinks http(s), so sessions are linked through frogg.app/open (website/src/pages/open),
// which forwards to the app's frogg://h/<serverId>/agent/<agentId> deep link.
const OPEN_BASE = "https://frogg.app/open";
function serverId() {
  const env = process.env.FROGG_SERVER_ID?.trim();
  if (env) return env;
  const file = join(needHome(), "server-id");
  const id = existsSync(file) ? readFileSync(file, "utf8").trim() : "";
  if (!id) throw new Error(`no server id: set FROGG_SERVER_ID or create ${file}`);
  return id;
}
function sessionLink(agentId = ME, server = serverId()) {
  if (!agentId?.trim()) throw new Error("link: pass an agent id (FROGG_AGENT_ID is not set)");
  return `${OPEN_BASE}/h/${encodeURIComponent(server.trim())}/agent/${encodeURIComponent(agentId.trim())}`;
}

// Deep-link buttons for a card. Every card links the session that wrote it ("Open in Frogg"); each
// --session [Label=]<agentId> adds another (default label "Open session <id8>").
function sessionButtons(extra) {
  const out = [];
  const add = (label, id) => {
    try {
      out.push({ label: label.slice(0, 80), url: sessionLink(id) });
    } catch {} // no server id: post the card without session buttons
  };
  if (ME) add("Open in Frogg", ME);
  for (const s of extra) {
    const i = s.indexOf("=");
    const [label, id] =
      i > 0 ? [s.slice(0, i), s.slice(i + 1)] : [`Open session ${s.slice(0, 8)}`, s];
    if (id !== ME) add(label, id);
  }
  return out;
}

function status() {
  console.log(JSON.stringify(loadState(), null, 2));
}

// live <threadId> [--every <s>] [--for <s>] [--card kind] -- <shell command>: a card that redraws itself.
// The command prints card text (tables and ```chart``` blocks become images); the card is posted once,
// then edited in place every --every seconds (default 60, min 15) until --for runs out (default 1h,
// max 24h), the thread is archived, or the card is deleted. The last state stays with a "final" note.
async function live(args) {
  const opt = (f, d) => {
    const i = args.indexOf(f);
    return i >= 0 ? args.splice(i, 2)[1] : d;
  };
  const every = Math.max(15, Number(opt("--every", 60))) * 1000;
  const until = Date.now() + Math.min(86400, Number(opt("--for", 3600))) * 1000;
  const kind = opt("--card", "progress");
  const dd = args.indexOf("--");
  const [tid] = args;
  const command = args.slice(dd + 1).join(" ");
  if (!tid || dd < 0 || !command)
    throw new Error("live <threadId> [--every s] [--for s] [--card kind] -- <command>");
  let id = null;
  for (;;) {
    const last = Date.now() + every >= until;
    const r = spawnSync("sh", ["-c", command], { encoding: "utf8", timeout: 120_000 });
    let out =
      (r.stdout || "").trim() ||
      `Live view\n\`\`\`\n${(r.stderr || "no output").trim().slice(-300)}\n\`\`\``;
    const c = chartsToImages(out);
    const t = tablesToImages(c.text);
    const stamp = new Date().toISOString().slice(11, 16);
    const body = `${t.text}\n-# ${last ? "Final" : "Live"}, updated ${stamp} UTC`;
    const files = stackImages([...c.images, ...t.images]).map((path, i) => ({
      path,
      name: `live-${i}.png`,
    }));
    const box = card(last ? "done" : kind, body, []);
    if (files.length)
      box.components.push({
        type: 12,
        items: files.map((f) => ({ media: { url: `attachment://${f.name}` } })),
      });
    const msg = {
      flags: 1 << 15,
      components: [box],
      allowed_mentions: { parse: [] },
      attachments: files.map((f, i) => ({ id: i, filename: f.name })),
    };
    try {
      id = id
        ? (await api(`/channels/${tid}/messages/${id}`, { method: "PATCH", body: msg, files })).id
        : (await api(`/channels/${tid}/messages`, { method: "POST", body: msg, files })).id;
    } catch (e) {
      if (id && /: 404 /.test(e.message)) return; // card deleted
      console.error(e.message);
    }
    if (!id) console.log("live: first post failed");
    else if (!last) console.log(id);
    if (last) return;
    await new Promise((res) => setTimeout(res, every));
    const ch = await api(`/channels/${tid}`).catch(() => null);
    if (ch?.thread_metadata?.archived) return;
  }
}

// ci <rootId> <runId> [--repo owner/name]: a card in the thread that follows a GitHub Actions run, edited
// every 10 seconds until the run (and the release it cuts) ends. An edit notifies nobody, so the
// live card is deleted at the end and the outcome posted as a new one. Stops early if the card is
// deleted or the thread is closed.
const CI_EVERY = 10_000;
const CI_MAX = 6 * 3600_000;
async function ci(args) {
  const r = args.indexOf("--repo");
  const repo = r >= 0 ? args.splice(r, 2)[1] : "frogg-app/frogg";
  const [rootId, runId] = args;
  const tid = await ensureThread(rootId);
  const read = tracker(github(repo), runId);
  const began = Date.now();
  const run = { label: "Open run", url: `https://github.com/${repo}/actions/runs/${runId}` };
  let id = null;
  let shown = null;
  while (Date.now() - began < CI_MAX) {
    // Discord limits edits to messages over an hour old far more tightly, so slow down there.
    const wait = Date.now() - began > 3600_000 ? 60_000 : CI_EVERY;
    const at = Date.now();
    try {
      shown = await read();
      const body = {
        flags: 1 << 15,
        components: [card(shown.kind, shown.body, [], null, [run])],
        allowed_mentions: { parse: [] },
      };
      const path = `/channels/${tid}/messages`;
      if (id && shown.over) {
        // Delete before posting: if the post then fails, the next pass retries it without a duplicate.
        await api(`${path}/${id}`, { method: "DELETE" });
        id = null;
      }
      if (id) await api(`${path}/${id}`, { method: "PATCH", body });
      else ({ id } = await api(path, { method: "POST", body }));
      if (shown.over) return;
    } catch (e) {
      // 10008: card deleted, 10003: thread gone, 50083: thread archived. Anything else is a blip.
      if (/"code": ?(10008|10003|50083)\b/.test(e.message)) return;
      console.error(`ci ${runId}: ${e.message}`);
    }
    await new Promise((res) => setTimeout(res, Math.max(1000, wait - (Date.now() - at))));
  }
}

const [cmd, ...rest] = process.argv.slice(2);
// The agent-facing command: `triage <verb>` acts on the agent's current item, so the agent passes no ids
// and the script does the threading, reacts, typing and ledger. --item <id> picks another delivered message.
async function triage([verb, ...args]) {
  const it = args.indexOf("--item");
  const pick = it >= 0 ? args.splice(it, 2)[1] : null;
  const state = loadState();
  const cur = pick
    ? {
        root: state.items?.[pick]?.root ?? pick,
        item: pick,
        inThread: (state.items?.[pick]?.root ?? pick) !== pick,
      }
    : state.current?.[ME ?? "cli"];
  if (!cur) throw new Error("no current item: pass --item <message id>");
  const inArgs = cur.inThread && cur.item !== cur.root ? ["--in", cur.root] : [];
  const body = () => {
    const t = args.join(" ");
    return t && t !== "-" ? t : readFileSync(0, "utf8");
  };
  // The script owns the format: done is a done card and ask a needs card unless --card/--plain says
  // otherwise; say stays plain. Unknown flags fail rather than leak into the posted text.
  const withFlags = (extra, defaultCard) => {
    const out = [];
    const plain = args.indexOf("--plain");
    if (plain >= 0) out.push(...args.splice(plain, 1)); // reply defaults to a card too
    for (const f of ["--card", "--title"]) {
      const i = args.indexOf(f);
      if (i >= 0) out.push(...args.splice(i, 2));
    }
    for (let i; (i = args.indexOf("--field")) >= 0; ) out.push(...args.splice(i, 2));
    for (let i; (i = args.indexOf("--session")) >= 0; ) out.push(...args.splice(i, 2));
    for (let i; (i = args.indexOf("--image")) >= 0; ) out.push(...args.splice(i, 2));
    if (plain < 0 && defaultCard && !out.includes("--card")) out.push("--card", defaultCard);
    const stray = args.find((a) => /^--\w/.test(a));
    if (stray) throw new Error(`triage ${verb}: unknown flag ${stray}`);
    // Local image paths in the text go up as attachments so they show inline, not as dead paths.
    let text = body();
    if (plain < 0) {
      // Markdown tables don't render in Discord: draw each one as an image in the card.
      // So are ```chart <kind>``` blocks (formats in chart-image.mjs).
      const c = chartsToImages(text);
      const t = tablesToImages(c.text);
      text = t.text;
      for (const path of stackImages([...c.images, ...t.images])) out.push("--image", path);
      text = text.replace(/`?(\/[^\s`'"()<>]+\.(?:png|jpe?g|gif|webp))`?/gi, (m, path) => {
        if (!existsSync(path) || out.includes(path)) return m;
        out.push("--image", path);
        return "";
      });
    }
    return [cur.root, ...out, ...extra, text];
  };
  switch (verb) {
    case "phase": // reading | investigating | working | thinking | writing | eyes | error
      if (!cur.item) return;
      return react([cur.item, args[0], ...inArgs]);
    case "say": // interim update: a progress card, edited in place; the status react follows it
      return reply(withFlags(cur.item ? ["--status", cur.item] : [], "progress"));
    case "done": {
      // final answer: ✅, marked done, thread's other statuses cleared. --actions "Merge|Open PR|
      // Review|Clean up" adds action buttons for the branch; --cleanup is short for --actions "Clean up".
      const acts = [];
      const c = args.indexOf("--cleanup");
      if (c >= 0) {
        args.splice(c, 1);
        acts.push("Clean up");
      }
      const a = args.indexOf("--actions");
      if (a >= 0)
        acts.unshift(
          ...args
            .splice(a, 2)[1]
            .split("|")
            .map((x) => x.trim())
            .filter(Boolean),
        );
      // Every closing done card gets Clean up at least, so the thread can always be wrapped up
      // (archived) from Discord even when there is no branch or worktree left to remove.
      const ck = args.indexOf("--card");
      const kind = ck >= 0 ? args[ck + 1] : "done";
      // --open <reason>: something is still running or undecided, so no Clean up.
      const open = takeOpen(args);
      if (!acts.length && !args.includes("--plain") && !open && kind === "done")
        acts.push("Clean up");
      // Clean up only once the work has landed: never beside Merge/Open PR.
      if (acts.includes("Merge") || acts.includes("Open PR"))
        acts.splice(0, acts.length, ...acts.filter((a) => a !== "Clean up"));
      // Clean up is destructive (removes the worktree and branch): a red button.
      const opts = [...new Set(acts)].map((x) => (x === "Clean up" ? "!Clean up 🧹" : x));
      const extra = opts.length ? ["--ask", opts.join("|"), "--actions"] : [];
      return reply(withFlags([...extra, ...(cur.item ? ["--done", cur.item] : [])], "done"));
    }
    case "ask": {
      // ask "A|B|C" text: numbered options the user clicks; marked needs-user
      const a = args.indexOf("--ask"); // accept `ask --ask "A|B"` as well as `ask "A|B"`
      const m = args.indexOf("--multi"); // ask --multi "A|B|C": a dropdown taking several picks
      if (m >= 0) args.splice(m, 1);
      // The options are the first bare argument, so flags like --title may come before them.
      const bare = args.findIndex(
        (x, i) => !x.startsWith("--") && !(args[i - 1] ?? "").startsWith("--"),
      );
      const opts = a >= 0 ? args.splice(a, 2)[1] : args.splice(bare, 1)[0];
      return reply(
        withFlags(
          [
            ...(m >= 0 ? ["--multi"] : []),
            "--ask",
            opts,
            ...(cur.item ? ["--done", cur.item] : []),
          ],
          "needs",
        ),
      );
    }
    case "skip": // nothing to reply: mark skip and ✅
      if (!cur.item) return;
      mark(cur.item, "skip", args.join(" ") || undefined);
      return react([cur.item, "clear", ...inArgs]);
    case "hold": // a to-do or agent holds it: mark in-progress. Posts nothing to Discord.
      if (args.includes("-"))
        throw new Error(
          "triage hold posts nothing: send the update with `triage say -` or `triage done -`, then hold",
        );
      if (cur.item) mark(cur.item, "in-progress", args.join(" ") || undefined);
      return;
    case "live": {
      // live [--every s] [--for s] -- <command>: a self-updating card in this thread, run detached
      const child = spawnChild(
        process.execPath,
        [fileURLToPath(import.meta.url), "live", cur.root, ...args],
        {
          detached: true,
          // The detached child can't resolve the daemon's plugin settings: hand it the token.
          env: { ...process.env, DISCORD_BOT_TOKEN: settings().token },
          stdio: [
            "ignore",
            "ignore",
            openSync(join(tmpdir(), `discord-live-${cur.root}.log`), "a"),
          ],
        },
      );
      child.unref();
      console.log(`live card started (pid ${child.pid})`);
      return;
    }
    case "ci": {
      // ci <runId | workflow.yml> [--repo owner/name]: a live CI card in this thread. It runs as its own
      // user unit, so it outlives this session and a daemon restart; one per run and thread.
      const r = args.indexOf("--repo");
      const repo = r >= 0 ? args.splice(r, 2)[1] : "frogg-app/frogg";
      if (!args[0]) throw new Error("triage ci <runId | workflow.yml> [--repo owner/name]");
      const run = await findRun(github(repo), args[0]);
      const env = { PATH: process.env.PATH, FROGG_HOME: needHome() };
      if (process.env.FROGG_CLI_DIST) env.FROGG_CLI_DIST = process.env.FROGG_CLI_DIST;
      if (process.env.FROGG_DISCORD_STATE_DIR)
        env.FROGG_DISCORD_STATE_DIR = process.env.FROGG_DISCORD_STATE_DIR;
      const started = spawnSync(
        "systemd-run",
        [
          "--user",
          "--collect",
          "--quiet",
          `--unit=frogg-ci-card-${run}-${cur.root}`,
          ...Object.entries(env).map(([k, v]) => `--setenv=${k}=${v}`),
          process.execPath,
          fileURLToPath(import.meta.url),
          "ci",
          cur.root,
          run,
          "--repo",
          repo,
        ],
        { encoding: "utf8" },
      );
      if (started.status !== 0)
        throw new Error(`triage ci: ${started.stderr?.trim() || started.error?.message}`);
      console.log(`live CI card started for run ${run}`);
      return;
    }
    case "read": // the item's thread so far
      return thread(cur.root);
    case "close": // archive the item's thread (after the Clean up button's cleanup)
      return close(cur.root);
    default:
      throw new Error("triage phase|say|done|ask|skip|hold|live|ci|read|close [--item <id>]");
  }
}

const cmds = {
  triage: () => triage(rest),
  pull: () => pull(rest),
  thread: () => thread(rest[0]),
  reply: () => reply(rest),
  typing: () => typing(rest[0]),
  react: () => react(rest),
  mark: () => mark(rest[0], rest[1], rest.slice(2).join(" ") || undefined),
  ack: () => ack(rest[0]),
  close: () => close(rest[0]),
  "archive-when-idle": () => archiveWhenIdle(rest[0]),
  status,
  link: () => console.log(sessionLink(rest[0] ?? ME)),
  dispatch: () => dispatch(rest),
  live: () => live(rest),
  ci: () => ci(rest),
  watch,
};
if (!cmds[cmd]) {
  console.error(
    readFileSync(fileURLToPath(import.meta.url), "utf8")
      .split("\n")
      .slice(1, 30)
      .join("\n"),
  );
  process.exit(2);
}
try {
  // Resolved once up front so the sync helpers can use it; a run with no daemon (DISCORD_BOT_TOKEN set
  // by hand) still works for the Discord-only commands.
  daemonHome = await froggHome().catch(() => null);
  setStateDir(daemonHome);
  cfgFile = daemonHome && join(daemonHome, "plugins/data/frogg.discord/settings.json");
  await cmds[cmd]();
  process.exit(0);
} catch (e) {
  console.error(e.message);
  process.exit(1);
}

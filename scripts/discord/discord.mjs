#!/usr/bin/env node
// Discord triage CLI for #frogg-app. Read posts, reply in per-message threads, track what's handled.
// Used by the discord-triage agent (.claude/agents/discord-triage.md) and the triage timer.
//
//   discord.mjs pull [--all] [--limit N] [--start]  new posts after the cursor, then new replies in tracked
//                                          threads, as JSON lines (attachments downloaded; thread replies carry
//                                          inThread); --start reacts 🤔 on every served item at once
//   discord.mjs thread <msgId>             messages in the thread hanging off <msgId>
//   discord.mjs reply <msgId> [--title T] [--done <id>] [--ask "A|B|C"] <text|->  reply in <msgId>'s thread (created
//                                          as T if missing); "-" reads stdin; --done reacts ✅ on <id> (the post or a
//                                          reply in its thread) once posted; --ask lists numbered options and reacts
//                                          1️⃣ 2️⃣ 3️⃣ on the reply, and pull serves the click as a type:"answer" line;
//                                          --status <id> makes it an interim reply that takes over <id>'s status react
//   discord.mjs react <msgId> <eyes|thinking|reading|working|writing|done|error|clear> [--in <rootId>]  set the bot's single status
//                                          react on <msgId>; --in for a reply in <rootId>'s thread. writing also shows
//                                          "FroggBot is typing..." in the thread until the reply posts or the react moves on
//   discord.mjs mark <msgId> <status> [note]  record status: done | skip | in-progress | needs-user
//   discord.mjs close <msgId>              archive <msgId>'s thread
//   discord.mjs ack <msgId>                advance the cursor to <msgId> and commit the thread replies pull served
//   discord.mjs status                     cursor + ledger
//   discord.mjs dispatch [--dry-run]       spawn a triage agent if new posts exist and none is running; with
//                                          a new @mention or answer click, steer the running one instead
//
// Env: DISCORD_BOT_TOKEN (else the frogg.discord plugin settings), FROGG_DISCORD_STATE_DIR.
import { readFileSync, writeFileSync, mkdirSync, existsSync, rmSync } from "node:fs";
import { spawn as spawnChild } from "node:child_process";
import { homedir } from "node:os";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";

const API = "https://discord.com/api/v10";
const PLUGIN_SETTINGS = join(homedir(), ".frogg-beta/plugins/data/frogg.discord/settings.json");
const STATE_DIR = process.env.FROGG_DISCORD_STATE_DIR ?? join(homedir(), ".frogg/discord-triage");
const STATE_FILE = join(STATE_DIR, "state.json");
const TYPING_FILE = join(STATE_DIR, "typing.json");
const REPO = join(dirname(fileURLToPath(import.meta.url)), "../..");

function settings() {
  const s = existsSync(PLUGIN_SETTINGS) ? JSON.parse(readFileSync(PLUGIN_SETTINGS, "utf8")) : {};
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
const saveState = (s) => writeFileSync(STATE_FILE, JSON.stringify(s, null, 2));

async function api(path, { method = "GET", body } = {}) {
  const { token } = settings();
  for (let attempt = 0; ; attempt++) {
    const res = await fetch(API + path, {
      method,
      headers: { Authorization: `Bot ${token}`, "Content-Type": "application/json" },
      body: body ? JSON.stringify(body) : undefined,
    });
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
    const file = join(dir, a.filename.replace(/[^\w.-]/g, "_"));
    if (!existsSync(file)) {
      const res = await fetch(a.url);
      writeFileSync(file, Buffer.from(await res.arrayBuffer()));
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
async function threadReplies(state, allowed = []) {
  // Threads are fetched in parallel: dispatch runs this on every message, so serial reads add seconds.
  const per = await Promise.all(
    [...tracked(state)].map(async ([rootId, v]) => {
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
  const msgs = await fetchAfter(channelId, args.includes("--all") ? null : state.cursor, limit);
  const start = [];
  for (const m of msgs) {
    if (m.author.bot) continue;
    const item = await summarise(m, state);
    console.log(JSON.stringify(item));
    // A re-pull mid-run serves items already handled but not yet acked; leave their reacts alone.
    if (!item.contextOnly && !state.ledger[m.id]?.status)
      start.push({ key: m.author.id, args: [m.id] });
  }
  const seen = {};
  for (const [rootId, m] of await threadReplies(state)) {
    console.log(JSON.stringify({ ...(await summarise(m, state)), inThread: rootId }));
    seen[rootId] = m.id;
    if (!state.ledger[m.id]?.status)
      start.push({ key: `thread:${rootId}`, args: [m.id, "--in", rootId] });
  }
  const picked = [];
  for (const a of await answers(state, settings().allowed)) {
    console.log(
      JSON.stringify({
        type: "answer",
        id: a.askId,
        inThread: a.rootId,
        author: a.author,
        choice: a.emoji,
        answer: a.label,
      }),
    );
    picked.push(a.askId);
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
  // ack commits these, so a reply that lands mid-triage is served next time.
  saveState({ ...loadState(), pulledThreads: seen, pulledAsks: picked });
}

// Latest message id per burst key, for items in id order.
const latest = (items) => new Map(items.map(({ key, args: [id] }) => [key, id]));

// Clicks on open --ask replies: [{ askId, rootId, author, emoji, label }] from allowed people, one per
// ask (the earliest-listed option picked). Asks stay open for a week.
async function answers(state, allowed = []) {
  const out = [];
  for (const [askId, a] of Object.entries(state.asks ?? {})) {
    if (a.answered || Date.now() - Date.parse(a.at) > 7 * 86400e3) continue;
    const m = await api(`/channels/${a.threadId}/messages/${askId}`).catch(() => null);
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
          emoji: opt.emoji,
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

// Numbered choices a reply can offer as reacts the user clicks to answer.
const CHOICES = ["1️⃣", "2️⃣", "3️⃣", "4️⃣", "5️⃣", "6️⃣", "7️⃣", "8️⃣", "9️⃣"];

async function reply(args) {
  let title, doneId, options, statusId;
  const st = args.indexOf("--status");
  if (st >= 0) [statusId] = args.splice(st, 2).slice(1);
  const o = args.indexOf("--ask");
  if (o >= 0) [options] = args.splice(o, 2).slice(1);
  const t = args.indexOf("--title");
  if (t >= 0) [title] = args.splice(t, 2).slice(1);
  const d = args.indexOf("--done");
  if (d >= 0) [doneId] = args.splice(d, 2).slice(1);
  const msgId = args[0];
  let body = args.slice(1).join(" ");
  if (body === "-") body = readFileSync(0, "utf8");
  if (!body?.trim()) throw new Error("empty reply");
  // --ask "A|B|C": list the options numbered and react each number on the reply, so a click answers.
  let ask;
  if (options) {
    const opts = options
      .split("|")
      .map((x) => x.trim())
      .filter(Boolean);
    if (opts.length < 2 || opts.length > CHOICES.length)
      throw new Error(`--ask takes 2-${CHOICES.length} options separated by |`);
    ask = opts.map((label, i) => ({ emoji: CHOICES[i], label }));
    body = `${body.trimEnd()}\n${ask.map((a) => `${a.emoji} ${a.label}`).join("\n")}`;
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
    }
  }
  typingStop();
  let last;
  for (const c of chunks(body))
    last = await api(`/channels/${tid}/messages`, {
      method: "POST",
      body: { content: c, allowed_mentions: { parse: [] } },
    });
  // --status <item>: an interim reply takes over the item's status react, so it sits on the latest message.
  if (statusId) {
    const s0 = loadState();
    const cur = s0.kinds?.[statusId];
    const from = s0.statusOn?.[statusId] ?? (cur && { channelId: cur.channelId, msgId: statusId });
    await setReact(
      tid,
      last.id,
      cur?.kind && !["done", "error", "clear"].includes(cur.kind) ? cur.kind : "working",
    );
    if (from) await setReact(from.channelId, from.msgId, "clear");
    const s1 = loadState();
    s1.statusOn = { ...s1.statusOn, [statusId]: { channelId: tid, msgId: last.id } };
    saveState(s1);
  }
  if (ask) {
    // One at a time: Discord allows one reaction write per 250ms per channel.
    for (const a of ask)
      await api(
        `/channels/${tid}/messages/${last.id}/reactions/${encodeURIComponent(a.emoji)}/@me`,
        { method: "PUT" },
      );
    const st = loadState();
    st.asks = {
      ...st.asks,
      [last.id]: { rootId: msgId, threadId: tid, options: ask, at: new Date().toISOString() },
    };
    saveState(st);
  }
  const after = loadState();
  after.ledger[msgId] = {
    ...after.ledger[msgId],
    threadId: tid,
    repliedAt: new Date().toISOString(),
  };
  saveState(after);
  // ✅ lands only once the reply is up, never ahead of it.
  if (doneId) await react(doneId === msgId ? [msgId, "done"] : [doneId, "done", "--in", msgId]);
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
// 👀 seen → 🤔 thinking → 📖 reading → 🛠️ working → ✍️ writing → ✅ done / ❌ error.
const REACTS = {
  eyes: "👀",
  thinking: "🤔",
  reading: "📖",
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
      const st = loadState();
      delete st.statusOn[msgId];
      saveState(st);
    }
  }
  // Typing shows in the thread the reply will land in; a post with no thread yet shows it in the channel.
  if (kind === "writing")
    typingStart(
      rootId ? channelId : (loadState().ledger[msgId]?.threadId ?? m.thread?.id ?? channelId),
    );
  else typingStop();
  const state = loadState();
  state.kinds = { ...state.kinds, [msgId]: { kind, channelId } };
  if (!rootId) state.ledger[msgId] = { ...state.ledger[msgId], react: kind };
  saveState(state);
}

// Sets the bot's single status react on one message; returns the message as read.
async function setReact(channelId, msgId, kind) {
  const base = `/channels/${channelId}/messages/${msgId}/reactions`;
  // Discord allows one reaction write per 250ms per channel (add and remove share it), so the add and the
  // removal can't overlap: parallel writes just earn a 429. The read is outside that limit, so it runs
  // alongside the add, and the swap costs two writes. Adding first means the status never shows empty.
  const [m] = await Promise.all([
    api(`/channels/${channelId}/messages/${msgId}`),
    REACTS[kind] && api(`${base}/${encodeURIComponent(REACTS[kind])}/@me`, { method: "PUT" }),
  ]);
  for (const r of m.reactions ?? []) {
    if (!r.me || r.emoji.name === REACTS[kind]) continue;
    const e = r.emoji.id ? `${r.emoji.name}:${r.emoji.id}` : r.emoji.name;
    await api(`${base}/${encodeURIComponent(e)}/@me`, { method: "DELETE" });
  }
  return m;
}

function mark(msgId, status, note) {
  const ok = ["done", "skip", "in-progress", "needs-user"];
  if (!ok.includes(status)) throw new Error(`status must be one of ${ok.join(", ")}`);
  const state = loadState();
  state.ledger[msgId] = { ...state.ledger[msgId], status, note, at: new Date().toISOString() };
  saveState(state);
}

function ack(msgId) {
  const state = loadState();
  if (msgId && (!state.cursor || BigInt(msgId) > BigInt(state.cursor))) state.cursor = msgId;
  // Commit the thread replies the last pull served.
  for (const [rootId, id] of Object.entries(state.pulledThreads ?? {}))
    state.ledger[rootId] = { ...state.ledger[rootId], threadCursor: id };
  state.pulledThreads = {};
  for (const id of state.pulledAsks ?? []) if (state.asks?.[id]) state.asks[id].answered = true;
  state.pulledAsks = [];
  saveState(state);
}

async function close(msgId) {
  const state = loadState();
  const tid = state.ledger[msgId]?.threadId ?? msgId;
  await api(`/channels/${tid}`, { method: "PATCH", body: { archived: true } });
  state.ledger[msgId] = { ...state.ledger[msgId], closed: true };
  saveState(state);
}

// 👀 on new items the bot hasn't reacted to yet, so authors see within seconds that a run has them.
// Skips anything already reacted, so an agent's 🤔 is never downgraded.
async function seen(channelId, msgId) {
  const m = await api(`/channels/${channelId}/messages/${msgId}`);
  if ((m.reactions ?? []).some((r) => r.me)) return;
  await api(
    `/channels/${channelId}/messages/${msgId}/reactions/${encodeURIComponent(REACTS.eyes)}/@me`,
    {
      method: "PUT",
    },
  );
}

async function dispatch(args) {
  const { channelId, allowed } = settings();
  const state = loadState();
  // Everything dispatch might need starts at once: the Discord reads, the daemon client (~1s to import)
  // with the running-agent check, and the bot's id for spotting @mentions.
  const live =
    state.agent && Date.now() - Date.parse(state.agent.startedAt) < 6 * 3600e3
      ? agentAlive(state.agent.id)
      : (daemon().catch(() => {}), Promise.resolve(false));
  const [channel, replies, picked, alive, me] = await Promise.all([
    fetchAfter(channelId, state.cursor),
    threadReplies(state, allowed),
    answers(state, allowed),
    live,
    api("/users/@me").then(
      (u) => u.id,
      () => null,
    ),
  ]);
  const fresh = channel.filter(
    (m) => !m.author.bot && !replyToUser(m) && (!allowed.length || allowed.includes(m.author.id)),
  );
  if (!fresh.length && !replies.length && !picked.length) {
    await reapIdle();
    return console.log("nothing new");
  }
  // Status on the latest message of each burst only; the listener puts 👀 there on receipt.
  const items = [
    ...fresh.map((m) => ({ key: m.author.id, args: [m.id], channel: channelId })),
    ...replies.map(([rootId, m]) => ({
      key: `thread:${rootId}`,
      args: [m.id],
      channel: state.ledger[rootId]?.threadId ?? rootId,
    })),
  ];
  const last = latest(items);
  const heads = items.filter(({ key, args: [id] }) => last.get(key) === id);
  if (alive) {
    if (!args.includes("--dry-run"))
      await Promise.all(heads.map(({ channel, args: [id] }) => seen(channel, id))).catch((e) =>
        console.error(`eyes react failed: ${e.message}`),
      );
    // The running agent re-pulls after its ack, so it picks these up. An @mention or an answer click
    // can't wait for that: steer it into the agent's current turn. Detected from the messages, not the
    // listener's FROGG_DISCORD_TRIGGER, which is lost when the listener starts dispatch via systemctl.
    // Each one steers once.
    const urgent = [
      ...[...fresh, ...replies.map(([, m]) => m)]
        .filter((m) => (m.mentions ?? []).some((u) => u.id === me))
        .map((m) => m.id),
      ...picked.map((a) => `answer:${a.askId}`),
    ].filter((id) => !(state.steered ?? []).includes(id));
    if (urgent.length && !args.includes("--dry-run")) {
      await steer(
        state.agent.id,
        "New @mention or answer click in #frogg-app just arrived. Run `node scripts/discord/discord.mjs pull --start` now and handle it next; finish anything mid-edit first.",
      ).catch((e) => console.error(`steer: ${e.message}`));
      const st = loadState();
      st.steered = [...(st.steered ?? []), ...urgent].slice(-200);
      saveState(st);
      return console.log(`steered triage agent ${state.agent.id}`);
    }
    console.log(`triage agent ${state.agent.id} still running`);
    return;
  }
  const prompt = [
    "Act as the discord-triage agent: read and follow .claude/agents/discord-triage.md in this repo.",
    `There are ${fresh.length} new #frogg-app post(s) after cursor ${state.cursor ?? "(none)"}` +
      ` and ${replies.length} new thread repl${replies.length === 1 ? "y" : "ies"}` +
      (picked.length ? ` and ${picked.length} answer(s) to your questions.` : "."),
    "Your first command, before reading anything else: `node scripts/discord/discord.mjs pull --start`.",
  ].join("\n");
  if (args.includes("--dry-run")) return console.log(prompt);
  // 🤔 now rather than from the agent's first command: its boot takes several seconds.
  const [agent] = await Promise.all([
    spawn(prompt),
    Promise.all(heads.map(({ channel, args: [id] }) => setReact(channel, id, "thinking"))).catch(
      (e) => console.error(`thinking react failed: ${e.message}`),
    ),
  ]);
  state.agent = { id: agent.id, startedAt: new Date().toISOString() };
  saveState(state);
  console.log(`spawned ${agent.id}`);
  await reapIdle();
}

// One shared client per process: importing the CLI client alone costs ~1s. process.exit closes it.
let client;
function daemon() {
  client ??= (async () => {
    const cli =
      process.env.FROGG_CLI_DIST ??
      join(homedir(), ".local/share/frogg/current/daemon/apps/cli/dist");
    const { connectToDaemon } = await import(join(cli, "utils/client.js"));
    return connectToDaemon({ host: process.env.FROGG_LISTEN ?? "127.0.0.1:9999", timeout: 30000 });
  })();
  return client;
}

function paz() {
  const cfg = JSON.parse(readFileSync(join(homedir(), ".frogg/config.json"), "utf8"));
  const acct = cfg.providerAccounts?.claude?.accounts?.find((a) => a.name?.toLowerCase() === "paz");
  return acct?.id;
}

async function spawn(prompt) {
  const c = await daemon();
  return c.createAgent({
    provider: "claude",
    model: "opus",
    cwd: process.env.FROGG_DISCORD_REPO ?? REPO,
    title: "Discord triage",
    initialPrompt: prompt,
    modeId: "bypassPermissions",
    providerAccountId: paz(),
  });
}

async function steer(agentId, text) {
  const c = await daemon();
  await c.sendAgentMessage(agentId, text, { activeTurnBehavior: "steer" });
}

// Finished triage agents hold a ~250MB provider process each. Archive them; the ledger carries the state.
async function reapIdle() {
  try {
    const c = await daemon();
    const r = await c.fetchAgents({});
    for (const e of r.entries ?? r.agents ?? r) {
      const a = e.agent ?? e;
      if (a.title === "Discord triage" && !a.archivedAt && a.status === "idle")
        await c.archiveAgent(a.id);
    }
  } catch (e) {
    console.error(`reap: ${e.message}`);
  }
}

async function agentAlive(id) {
  try {
    const c = await daemon();
    const a = (await c.fetchAgent({ agentId: id }))?.agent;
    return !!a && !a.archivedAt && ["running", "initializing"].includes(a.status);
  } catch {
    return false;
  }
}

function status() {
  console.log(JSON.stringify(loadState(), null, 2));
}

const [cmd, ...rest] = process.argv.slice(2);
const cmds = {
  pull: () => pull(rest),
  thread: () => thread(rest[0]),
  reply: () => reply(rest),
  typing: () => typing(rest[0]),
  react: () => react(rest),
  mark: () => mark(rest[0], rest[1], rest.slice(2).join(" ") || undefined),
  ack: () => ack(rest[0]),
  close: () => close(rest[0]),
  status,
  dispatch: () => dispatch(rest),
};
if (!cmds[cmd]) {
  console.error(
    readFileSync(fileURLToPath(import.meta.url), "utf8")
      .split("\n")
      .slice(1, 24)
      .join("\n"),
  );
  process.exit(2);
}
try {
  await cmds[cmd]();
  process.exit(0);
} catch (e) {
  console.error(e.message);
  process.exit(1);
}

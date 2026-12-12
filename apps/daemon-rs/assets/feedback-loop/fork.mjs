// Cache-efficient per-thread agents: a templated base Claude session (turn 1 = project rundown,
// turn 2 = "Reply only 'Ready.'"), natively forked per feedback thread and registered with Frogg.
//
//   node fork.mjs base [--keepalive|--force-keepalive]   ensure base exists (recreated if rundown changed); optionally re-warm
//   node fork.mjs fork <title> <promptFile>   fork base -> new Frogg agent, send prompt; prints agentId
//   node fork.mjs usage <sessionId>           print summed token usage of a session transcript
//
// Env (all optional): VFL_STATE_DIR, VFL_RUNDOWN (file), VFL_CWD, VFL_ACCOUNT_ID, VFL_CONFIG_DIR,
// VFL_HOST, VFL_MODEL, VFL_THINKING, VFL_CALLER_AGENT_ID, VFL_CACHE_TTL_MS, FROGG_DAEMON_DIR.
import fs from "node:fs"; import os from "node:os"; import path from "node:path"; import crypto from "node:crypto";

const E = process.env;
const DAEMON = E.FROGG_DAEMON_DIR || path.join(os.homedir(), ".local/share/frogg/current/daemon");
const STATE_DIR = E.VFL_STATE_DIR || "@VFL_ROOT@/state";
const BASE_JSON = path.join(STATE_DIR, "base.json");
const RUNDOWN = E.VFL_RUNDOWN || path.join(STATE_DIR, "rundown.md");
// Agents run in their own directory so Frogg lists them as a separate "feedback-loop" project,
// not under the repo checkout (#171). They still create worktrees from VFL_CWD by absolute path.
// The dir must be a registered Frogg project or create/resume fails; ensureProject() registers it
// and falls back to the repo checkout (pre-#171 behaviour) if registration fails.
const AGENT_CWD = E.VFL_AGENT_CWD || path.join(STATE_DIR, "..", "feedback-loop");
const FALLBACK_CWD = E.VFL_CWD || "@VFL_CWD@";
let CWD = AGENT_CWD;
const LABELS = { source: "feedback-loop" };
const ACCOUNT = E.VFL_ACCOUNT_ID || "@VFL_ACCOUNT_ID@";
const CONFIG_DIR = E.VFL_CONFIG_DIR || "@VFL_CONFIG_DIR@";
const HOST = E.VFL_HOST || "@VFL_HOST@";
const MODEL = E.VFL_MODEL || "opus", THINKING = E.VFL_THINKING || "low";
// Anthropic prompt cache: 5 min TTL. A base older than this is re-warmed by a keepalive fork turn.
// Recreating instead would cost the same cache write, so the base is only recreated when the rundown changes.
const KEEPALIVE_MS = Number(E.VFL_KEEPALIVE_MS || 4 * 60e3);
const READY = "We're about to send you a specific item to work on. Reply only 'Ready.'";

const { connectToDaemon } = await import(path.join(DAEMON, "apps/cli/dist/utils/client.js"));
const sdk = await import(path.join(DAEMON, "node_modules/@anthropic-ai/claude-agent-sdk/sdk.mjs"));
const readJ = (f, d) => { try { return JSON.parse(fs.readFileSync(f, "utf8")) } catch { return d } };
const writeJ = (f, v) => { fs.mkdirSync(path.dirname(f), { recursive: true }); fs.writeFileSync(f + ".tmp", JSON.stringify(v, null, 1)); fs.renameSync(f + ".tmp", f) };
const sha = s => crypto.createHash("sha256").update(s).digest("hex").slice(0, 16);
const sleep = ms => new Promise(r => setTimeout(r, ms));
const transcript = sid => path.join(CONFIG_DIR, "projects", CWD.replace(/[^a-zA-Z0-9]/g, "-"), sid + ".jsonl");

export function usage(sid) {
  const out = [];
  for (const l of fs.readFileSync(transcript(sid), "utf8").split("\n")) {
    if (!l) continue; let j; try { j = JSON.parse(l) } catch { continue }
    const u = j.message?.usage; if (j.type !== "assistant" || !u) continue;
    const id = j.message.id; if (out.length && out.at(-1).id === id) continue; // one API call = many content lines
    out.push({ id, input: u.input_tokens, cache_create: u.cache_creation_input_tokens || 0, cache_read: u.cache_read_input_tokens || 0, output: u.output_tokens });
  }
  return out;
}

let projectChecked = false;
async function ensureProject(c) {
  if (projectChecked) return; projectChecked = true;
  try {
    fs.mkdirSync(AGENT_CWD, { recursive: true });
    const r = await c.addProject(AGENT_CWD);
    const err = r?.error ?? r?.payload?.error; if (err) throw new Error(typeof err === "string" ? err : JSON.stringify(err));
  } catch (e) { console.error(`feedback-loop project unavailable (${e.message}); falling back to ${FALLBACK_CWD}`); CWD = FALLBACK_CWD }
}
async function client() { const c = await connectToDaemon({ host: HOST, timeout: 30000 }); await ensureProject(c); return c }
const cfg = (title) => ({ provider: "claude", model: MODEL, cwd: CWD, modeId: "bypassPermissions", thinkingOptionId: THINKING,
  providerAccountId: ACCOUNT, title, labels: LABELS, ...(E.VFL_CALLER_AGENT_ID ? { callerAgentId: E.VFL_CALLER_AGENT_ID } : {}) });

async function waitIdle(c, agentId, timeoutMs = 15 * 60e3) {
  const end = Date.now() + timeoutMs; await sleep(3000);
  for (;;) {
    const r = await c.waitForFinish(agentId, 60e3).catch(() => null);
    if (r && r.status !== "timeout") return r;
    if (Date.now() > end) throw new Error("timeout waiting for " + agentId);
  }
}
async function sessionIdOf(c, agentId) {
  for (let i = 0; i < 30; i++) {
    const a = (await c.fetchAgent(agentId))?.agent ?? (await c.fetchAgent(agentId));
    const p = a?.persistence; const sid = p?.nativeHandle || p?.sessionId;
    if (sid) return sid; await sleep(1000);
  }
  throw new Error("no native session id for " + agentId);
}

async function createBase(rundown, c) {
  const a = await c.createAgent({ ...cfg("VFL base (do not use)"), labels: { ...LABELS, role: "helper" }, initialPrompt: rundown });
  await c.archiveAgent?.(a.id).catch(() => {}); // hidden helper: forks read its transcript, not the live agent
  await waitIdle(c, a.id);
  await c.sendAgentMessage(a.id, READY); await waitIdle(c, a.id);
  const sessionId = await sessionIdOf(c, a.id);
  const b = { agentId: a.id, sessionId, cwd: CWD, rundownHash: sha(rundown), createdAt: new Date().toISOString(), warmAt: Date.now(), keepalives: 0 };
  writeJ(BASE_JSON, b); return b;
}

// The base must end on "Ready." so forks inherit a clean tail. A keepalive therefore forks the base,
// sends one tiny turn on the throwaway fork (re-reading base prefix from cache refreshes its TTL), then archives it.
async function keepalive(b, c) {
  const { agentId } = await forkAndRegister(b, c, "VFL keepalive", "Keepalive ping. Reply only 'Ok.'");
  await waitIdle(c, agentId, 5 * 60e3); await c.archiveAgent?.(agentId).catch(() => {});
  b.warmAt = Date.now(); b.keepalives = (b.keepalives || 0) + 1; writeJ(BASE_JSON, b);
}

// keepalive: true = re-warm if older than KEEPALIVE_MS (call on a timer while feedback is active);
// false = only recreate on rundown change (a fork re-warms the cache itself).
export async function ensureBase({ keepalive: warm = false, forceKeepalive = false } = {}) {
  const rundown = fs.readFileSync(RUNDOWN, "utf8");
  const c = await client();
  try {
    let b = readJ(BASE_JSON, null);
    const stale = !b || b.rundownHash !== sha(rundown) || b.cwd !== CWD || !fs.existsSync(transcript(b.sessionId));
    if (stale) { if (b?.agentId) await c.archiveAgent?.(b.agentId).catch(() => {}); b = await createBase(rundown, c) }
    else if (forceKeepalive || (warm && Date.now() - b.warmAt > KEEPALIVE_MS)) await keepalive(b, c);
    return b;
  } finally { await c.close?.() }
}

async function forkAndRegister(b, c, title, prompt) {
  // Native fork: copies the base transcript under a new session id (no model call).
  const prev = process.env.CLAUDE_CONFIG_DIR; process.env.CLAUDE_CONFIG_DIR = CONFIG_DIR;
  let fork; try { fork = await sdk.forkSession(b.sessionId, { dir: CWD }) } finally { if (prev === undefined) delete process.env.CLAUDE_CONFIG_DIR; else process.env.CLAUDE_CONFIG_DIR = prev }
  const { cwd, provider, labels, ...overrides } = cfg(title);
  const agent = await c.resumeAgent({ provider: "claude", sessionId: fork.sessionId, nativeHandle: fork.sessionId }, { cwd, ...overrides });
  await c.updateAgent?.(agent.id, { labels: title === "VFL keepalive" ? { ...labels, role: "helper" } : labels }).catch(() => {});
  await c.sendAgentMessage(agent.id, prompt.replaceAll("{{AGENT_ID}}", agent.id));
  return { agentId: agent.id, sessionId: fork.sessionId };
}

export async function forkWorker(title, prompt) {
  const b = await ensureBase();
  const c = await client();
  try { const r = await forkAndRegister(b, c, title, prompt); b.warmAt = Date.now(); writeJ(BASE_JSON, b); return r }
  finally { await c.close?.() }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const [cmd, ...a] = process.argv.slice(2);
  try {
    if (cmd === "base") console.log(JSON.stringify(await ensureBase({ keepalive: a[0] === "--keepalive", forceKeepalive: a[0] === "--force-keepalive" })));
    else if (cmd === "fork") { const r = await forkWorker(a[0], fs.readFileSync(a[1], "utf8")); console.log(r.agentId, r.sessionId) }
    else if (cmd === "archive") { const c = await client(); try { for (const id of a) await c.archiveAgent(id).catch(e => console.error(id, e.message)) } finally { await c.close?.() } }
    else if (cmd === "usage") console.log(JSON.stringify(usage(a[0])));
    else { console.error("usage: fork.mjs base [--keepalive] | fork <title> <promptFile> | usage <sessionId>"); process.exit(2) }
    process.exit(0);
  } catch (e) { console.error(e.stack || e); process.exit(1) }
}

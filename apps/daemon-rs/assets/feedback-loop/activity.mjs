// Live agent activity for the review page. Polls the Frogg daemon timeline for each feedback thread's
// in-progress agent, summarises entries to one line each, writes site/activity.json (capped) and calls
// onChange so the server can push it over SSE. No agent tokens are spent: this reads the daemon only.
import fs from "node:fs"; import path from "node:path"; import os from "node:os";

const CLI_DIST = process.env.FROGG_CLI_DIST || path.join(os.homedir(), ".local/share/frogg/current/daemon/apps/cli/dist");
const HOST = process.env.VFL_HOST || "@VFL_HOST@";
const POLL_MS = 4000, KEEP_LINES = 60, KEEP_FILES = 20, FETCH = 80, SNIP = 140;

const one = (s, n = SNIP) => { s = String(s ?? "").replace(/\s+/g, " ").trim(); return s.length > n ? s.slice(0, n - 1) + "…" : s };
const short = p => { p = String(p || ""); const m = p.match(/(apps|packages|crates|src|site|tools|scripts)\/.*/); return m ? m[0] : p.split("/").slice(-3).join("/") };
function summarise(it) {
  if (!it || !it.type) return null;
  if (it.type === "user_message") return { kind: "turn" };
  if (it.type === "assistant_message") return it.text && !/^# Environment/.test(it.text) ? { kind: "say", text: one(it.text) } : null;
  if (it.type === "reasoning" || it.type === "thinking" || it.type === "thought") return it.text ? { kind: "think", text: one(it.text) } : null;
  if (it.type !== "tool_call" || (it.metadata && it.metadata.synthetic)) return null;
  const d = it.detail || {}, st = it.status === "failed" ? "failed" : it.status || "";
  const base = { kind: "tool", tool: it.name || d.type, status: st };
  switch (d.type) {
    case "shell": return { ...base, text: "$ " + one(d.command, 120) };
    case "read": return { ...base, text: "Read " + short(d.filePath), file: d.filePath };
    case "write": return { ...base, text: "Write " + short(d.filePath), file: d.filePath, edit: true };
    case "edit": case "multi_edit": case "patch": return { ...base, text: "Edit " + short(d.filePath || d.path), file: d.filePath || d.path, edit: true };
    case "search": case "grep": case "glob": return { ...base, text: `${it.name || "Search"} ${one(d.pattern || d.query || "", 80)}` };
    case "web": case "fetch": return { ...base, text: `${it.name} ${one(d.url || d.query || "", 90)}` };
    default: {
      const label = d.label || (it.name && it.name !== "tool" ? it.name : "") ||
        ((d.output && d.output.output && d.output.output[0] && d.output.output[0].tool_name) || "tool");
      return { ...base, text: one(String(label).replace(/^mcp__\w+__/, ""), 90) };
    }
  }
}

export function startActivity({ root, onChange, log = () => {} }) {
  const FB = path.join(root, "feedback.json"), OUT = path.join(root, "activity.json");
  let state = {}; try { state = JSON.parse(fs.readFileSync(OUT, "utf8")) } catch {}
  let client = null, connecting = null, busy = false;
  async function conn() {
    if (client) return client;
    if (!connecting) connecting = (async () => {
      const { connectToDaemon } = await import(path.join(CLI_DIST, "utils/client.js"));
      client = await connectToDaemon({ host: HOST, timeout: 20000 }); return client;
    })().finally(() => { connecting = null });
    return connecting;
  }
  const save = () => { const t = OUT + ".tmp"; fs.writeFileSync(t, JSON.stringify(state)); fs.renameSync(t, OUT); onChange && onChange() };
  async function tick() {
    if (busy) return; busy = true;
    try {
      let fb = []; try { fb = JSON.parse(fs.readFileSync(FB, "utf8")).feedback || [] } catch {}
      // one active agent per item: latest in-progress thread that has an agent
      const active = {};
      for (const f of fb) if (f.state === "in-progress" && f.agentId) active[f.itemId] = { agentId: f.agentId, fid: f.id, since: f.startedAt };
      let changed = false;
      for (const [itemId, a] of Object.entries(state)) if (a.live && (!active[itemId] || active[itemId].agentId !== a.agentId)) { a.live = false; changed = true }
      if (Object.keys(active).length) {
        const c = await conn();
        for (const [itemId, a] of Object.entries(active)) {
          let r; try { r = await c.fetchAgentTimeline(a.agentId, { limit: FETCH }) } catch (e) { log("activity fetch", a.agentId, e.message); client = null; continue }
          const prev = state[itemId] && state[itemId].agentId === a.agentId ? state[itemId] : { agentId: a.agentId, fid: a.fid, steps: 0, lastSeq: 0, lines: [], files: [], startedAt: null };
          if (!prev.turns) Object.assign(prev, { turns: {}, turn: 0, lastSeq: 0, lines: [], steps: 0 }) // pre-turn state: rebuild from the timeline
          const turnOf = n => prev.turns[n] || (prev.turns[n] = { startedAt: null, steps: 0, edits: [], cmds: 0, tests: false, reads: 0 });
          let added = 0;
          for (const e of r.entries || []) {
            const seq = e.seqEnd ?? e.seqStart ?? 0;
            if (seq <= prev.lastSeq) { // a call still running when first seen: refresh its line in place
              const ln = prev.lines.find(l => l.seq === e.seqStart || l.seq === seq), s2 = ln && summarise(e.item);
              if (s2 && (s2.text !== ln.text || s2.status !== ln.status)) { Object.assign(ln, s2); added++ }
              continue;
            }
            prev.lastSeq = seq; if (!prev.startedAt) prev.startedAt = e.timestamp;
            const s = summarise(e.item); if (!s) continue;
            if (s.kind === "turn") { prev.turn++; turnOf(prev.turn).startedAt = e.timestamp; const ks = Object.keys(prev.turns).map(Number).sort((x, y) => x - y); while (ks.length > 12) delete prev.turns[ks.shift()]; added++; continue }
            const T = turnOf(prev.turn); if (!T.startedAt) T.startedAt = e.timestamp;
            if (prev.lines.some(l => l.seq === (e.seqStart ?? seq))) continue;
            if (s.kind === "tool") { prev.steps++; T.steps++;
              if (s.edit && s.file && !T.edits.includes(s.file)) T.edits.push(s.file);
              else if (/^Read /.test(s.text)) T.reads++;
              else if (/^\$ /.test(s.text)) { T.cmds++; if (/\b(test|tests|vitest|jest|pytest|playwright|tsc|typecheck|lint)\b|\.test\.|node \S+\.mjs/.test(s.text)) T.tests = true } }
            if (s.file && s.edit && !prev.files.includes(s.file)) { prev.files.push(s.file); if (prev.files.length > KEEP_FILES) prev.files.shift() }
            prev.lines.push({ at: e.timestamp, seq: e.seqStart ?? seq, turn: prev.turn, ...s }); added++;
          }
          if (prev.lines.length > KEEP_LINES) prev.lines = prev.lines.slice(-KEEP_LINES);
          const cur = [...prev.lines].reverse().find(l => l.kind === "tool");
          // live comes from the daemon: the thread can stay in-progress after the agent's turn ends
          let live = true; try { const g = await c.fetchAgent({ agentId: a.agentId }), ag = (g && (g.agent || g)) || {}; if (ag.status) live = ag.status === "running" || !!ag.activeTurn } catch {}
          const T = prev.turns[prev.turn]; if (T) { if (live) delete T.endedAt; else if (!T.endedAt) { T.endedAt = (prev.lines.filter(l => l.turn === prev.turn).at(-1) || {}).at || new Date().toISOString(); added++ } }
          const wasLive = prev.live; prev.live = live; prev.fid = a.fid; prev.current = cur ? cur.text : prev.current || "";
          if (added || wasLive !== live) { prev.updatedAt = new Date().toISOString(); state[itemId] = prev; changed = true }
        }
      }
      if (changed) save();
    } catch (e) { log("activity tick", e.message); client = null }
    busy = false;
  }
  setInterval(tick, POLL_MS).unref(); tick();
}

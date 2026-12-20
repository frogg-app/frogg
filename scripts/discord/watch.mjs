// Pure logic for `discord.mjs watch`: which threads are still open, what their agents are doing, when
// an owner is nudged, and which permission requests still need a card. No I/O, so it is unit-tested.

const RUNNING = new Set(["running", "initializing"]);
const MIN = 60_000;

// Agent ids under `rootId` through the `frogg.parent-agent-id` label, the root included.
export function family(all, rootId) {
  const kids = new Map();
  for (const a of all) {
    const p = a.labels?.["frogg.parent-agent-id"];
    if (p) kids.set(p, [...(kids.get(p) ?? []), a]);
  }
  const out = [];
  const seen = new Set();
  const byId = new Map(all.map((a) => [a.id, a]));
  const walk = (id) => {
    if (seen.has(id)) return;
    seen.add(id);
    const a = byId.get(id);
    if (a) out.push(a);
    for (const k of kids.get(id) ?? []) walk(k.id);
  };
  walk(rootId);
  return out;
}

// approval: a permission request is pending on the owner or a descendant; working: one of them runs;
// stopped: nothing runs.
export function classify(agents) {
  const live = agents.filter((a) => !a.archivedAt);
  if (live.some((a) => a.pendingPermissions?.length)) return "approval";
  if (live.some((a) => RUNNING.has(a.status))) return "working";
  return "stopped";
}

export const STATE_LABELS = {
  working: "🛠️ Working",
  approval: "⏳ Waiting on approval",
  stopped: "⏸ Stopped",
};

// The card head's subtitle line, rewritten to `label · <t:since:R>`.
export function statusLine(content, state, sinceMs) {
  const line = `\n-# ${STATE_LABELS[state]} · <t:${Math.floor(sinceMs / 1000)}:R>`;
  return /\n-# [^\n]*/.test(content) ? content.replace(/\n-# [^\n]*/, line) : `${content}${line}`;
}

// Root posts still being worked on: the root, or a reply delivered in its thread, is open (delivered,
// not done) or held (in-progress), or a reply was delivered after the thread's last mark or reply. Closed
// threads are not.
export function openRoots(state) {
  const ledger = state.ledger ?? {};
  const live = (e) => e && (e.open || e.status === "in-progress");
  const time = (t) => Date.parse(t ?? "") || 0;
  const replies = new Map();
  for (const [id, it] of Object.entries(state.items ?? {}))
    if (it.root && it.root !== id) replies.set(it.root, [...(replies.get(it.root) ?? []), id]);
  const open = (r) => {
    const e = ledger[r];
    if (!e?.agentId || e.closed) return false;
    const mine = (replies.get(r) ?? []).map((id) => ledger[id]);
    if (live(e) || mine.some(live)) return true;
    // An interim progress card with no outcome after it ("I'll post when it lands") is still open,
    // whatever an older item in the thread was marked.
    if (state.progressCard?.[e.threadId ?? r]) return true;
    return (
      time(e.deliveredAt) > Math.max(time(e.at), time(e.repliedAt), ...mine.map((x) => time(x?.at)))
    );
  };
  return Object.keys(ledger).filter(open);
}

// Latest sign of life on a root: its last reply, delivery or mark.
export function lastUpdate(e) {
  return Math.max(...[e.repliedAt, e.deliveredAt, e.at].map((t) => Date.parse(t ?? "") || 0));
}

// A root's ledger entry with repliedAt raised to the latest sign of life anywhere in its thread, so a
// done or reply on a thread item (a Merge click, a follow-up) counts as an update for the root.
export function threadEntry(state, rootId) {
  const e = state.ledger?.[rootId] ?? {};
  let last = lastUpdate(e);
  for (const [id, it] of Object.entries(state.items ?? {}))
    if (it.root === rootId && id !== rootId && state.ledger?.[id])
      last = Math.max(last, lastUpdate(state.ledger[id]));
  return last ? { ...e, repliedAt: new Date(last).toISOString() } : e;
}

// 10 or 30 when a stopped owner should be nudged now, else null. A nudge stamped before the last
// update does not count. Windows close (30 and 60 min) so a long-quiet item is never nudged late.
export function nudgeDue(e, now, state) {
  if (state !== "stopped") return null;
  const last = lastUpdate(e);
  if (!last) return null;
  const idle = now - last;
  const fresh = (k) => (Date.parse(e[k] ?? "") || 0) >= last;
  if (idle >= 30 * MIN && idle < 60 * MIN && !fresh("nudge30At")) return 30;
  if (idle >= 10 * MIN && idle < 30 * MIN && !fresh("nudge10At")) return 10;
  if (idle >= 2 * MIN && idle < 10 * MIN && !fresh("nudge2At")) return 2;
  return null;
}

export const permKey = (agentId, requestId) => `${agentId}:${requestId}`;

// Requests that need a card (no card yet), and carded requests that are no longer pending.
export function planPerms(pending, perms = {}) {
  const live = new Set(pending.map((p) => permKey(p.agentId, p.request.id)));
  return {
    post: pending.filter((p) => !perms[permKey(p.agentId, p.request.id)]),
    gone: Object.keys(perms).filter((k) => !perms[k].outcome && !live.has(k)),
  };
}

// The click on a permission card, from the listener's rewritten custom_id `ask:<i>:<user>`.
export function permPick(components = []) {
  for (const c of components) {
    const hit = c.type === 2 && /^ask:([01]):(.+)$/.exec(c.custom_id ?? "");
    if (hit) return { allow: hit[1] === "0", user: hit[2] };
    const inner = permPick(c.components);
    if (inner) return inner;
  }
  return null;
}

// True when a stopped owner was woken (2-min nudge) and still has not replied 5 minutes later, so the
// watch posts a plain reply in the thread itself rather than leaving only the card's status icon.
export function fallbackDue(e, now, state) {
  if (state !== "stopped") return false;
  const last = lastUpdate(e);
  const woke = Date.parse(e.nudge2At ?? "") || 0;
  const posted = Date.parse(e.stopPostAt ?? "") || 0;
  return woke >= last && now - woke >= 5 * MIN && posted < woke;
}

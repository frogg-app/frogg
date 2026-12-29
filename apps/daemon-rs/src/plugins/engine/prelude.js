// The plugin runtime inside the embedded QuickJS engine (`engine/mod.rs`). A port of
// `packages/server/src/server/plugins/runtime.ts`, `runtime-v2.ts`, `front-bridges.ts` and
// `timeline-projection.ts`: the same capability-gated `ctx`, the same errors, the same bridge
// views. Host services go through one async host call (`call`, answered by the Rust service with
// `{ result }` or `{ error: { code, message } }`), so the method names are the ones
// `plugin-host.ts` sends to the front. Keep the two in step.
//
// Rust drives this module with `__frogg.recv(kind, json)`; this module talks back with the native
// `__frogg_out(kind, json)` (fire-and-forget) and `__frogg_sync(kind, json)` (returns a string).
/* global __frogg_out, __frogg_sync */
/* oxlint-disable unicorn/prefer-add-event-listener -- this defines AbortSignal.onabort */

const out = (kind, value) => __frogg_out(kind, JSON.stringify(value === undefined ? null : value));
const sync = (kind, value) =>
  __frogg_sync(kind, JSON.stringify(value === undefined ? null : value));

// ---------------------------------------------------------------------------
// Globals plugins expect from a JS runtime: timers, console, AbortController, atob/btoa.

const timers = new Map();
let nextTimer = 1;
function addTimer(fn, ms, args, repeat) {
  const id = nextTimer++;
  // Whole milliseconds, as Node truncates them; the engine takes no fractions.
  const delay = Math.trunc(Math.min(Math.max(0, Number(ms) || 0), 2 ** 31 - 1));
  timers.set(id, { fn, args, repeat, delay });
  out("timer", { id, ms: delay });
  return id;
}
function clearTimer(id) {
  const key = typeof id === "object" && id !== null ? id.id : id;
  if (timers.delete(key)) out("clear_timer", { id: key });
}
class Timeout {
  constructor(id) {
    this.id = id;
  }
  unref() {
    return this;
  }
  ref() {
    return this;
  }
  hasRef() {
    return false;
  }
  [Symbol.toPrimitive]() {
    return this.id;
  }
}
globalThis.setTimeout = (fn, ms, ...args) => new Timeout(addTimer(fn, ms, args, false));
globalThis.setInterval = (fn, ms, ...args) => new Timeout(addTimer(fn, ms, args, true));
globalThis.clearTimeout = clearTimer;
globalThis.clearInterval = clearTimer;
globalThis.queueMicrotask = (fn) => void Promise.resolve().then(fn);
globalThis.structuredClone = (v) => (v === undefined ? undefined : JSON.parse(JSON.stringify(v)));

function fireTimer(id) {
  const t = timers.get(id);
  if (!t) return;
  if (t.repeat) out("timer", { id, ms: Math.max(1, t.delay) });
  else timers.delete(id);
  try {
    if (typeof t.fn === "function") t.fn(...t.args);
  } catch (err) {
    hostLog("warn", "plugin timer threw", err);
  }
}

class AbortSignal {
  constructor() {
    this.aborted = false;
    this.reason = undefined;
    this.onabort = null;
    this._listeners = new Set();
  }
  addEventListener(type, fn) {
    if (type === "abort" && typeof fn === "function") this._listeners.add(fn);
  }
  removeEventListener(type, fn) {
    this._listeners.delete(fn);
  }
  throwIfAborted() {
    if (this.aborted) throw this.reason;
  }
  _abort(reason) {
    if (this.aborted) return;
    this.aborted = true;
    this.reason =
      reason ?? Object.assign(new Error("This operation was aborted"), { name: "AbortError" });
    const event = { type: "abort", target: this };
    try {
      this.onabort?.(event);
    } catch {}
    for (const fn of Array.from(this._listeners)) {
      try {
        fn(event);
      } catch {}
    }
  }
}
class AbortController {
  constructor() {
    this.signal = new AbortSignal();
  }
  abort(reason) {
    this.signal._abort(reason);
  }
}
globalThis.AbortSignal = AbortSignal;
globalThis.AbortController = AbortController;

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
globalThis.btoa = (input) => {
  const s = String(input);
  let r = "";
  for (let i = 0; i < s.length; i += 3) {
    const a = s.charCodeAt(i),
      b = s.charCodeAt(i + 1),
      c = s.charCodeAt(i + 2);
    if (a > 255 || b > 255 || c > 255) throw new Error("btoa: character out of range");
    const n = (a << 16) | ((b || 0) << 8) | (c || 0);
    r += B64[(n >> 18) & 63] + B64[(n >> 12) & 63];
    r += i + 1 < s.length ? B64[(n >> 6) & 63] : "=";
    r += i + 2 < s.length ? B64[n & 63] : "=";
  }
  return r;
};
globalThis.atob = (input) => {
  const s = String(input).replace(/[\s=]/g, "");
  let r = "";
  let bits = 0,
    acc = 0;
  for (const ch of s) {
    const v = B64.indexOf(ch);
    if (v < 0) throw new Error("atob: invalid character");
    acc = (acc << 6) | v;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      r += String.fromCharCode((acc >> bits) & 255);
    }
  }
  return r;
};
globalThis.crypto = globalThis.crypto ?? {};
globalThis.crypto.randomUUID = () => sync("uuid");

// ---------------------------------------------------------------------------
// Errors and host calls.

class PluginServiceError extends Error {
  constructor(code, message, capabilities) {
    super(message);
    this.code = code;
    if (capabilities) this.capabilities = capabilities;
  }
}

const pending = new Map();
let nextCall = 1;
function call(method, params) {
  const id = nextCall++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    out("call", { id, method, params: params === undefined ? null : params });
  });
}
function settle(id, reply) {
  const p = pending.get(id);
  if (!p) return;
  pending.delete(id);
  const r = reply && typeof reply === "object" ? reply : {};
  if (r.error)
    p.reject(
      new PluginServiceError(r.error.code ?? "internal", r.error.message ?? "Host call failed"),
    );
  else p.resolve(r.result);
}

// Front notifications (`agents.frame`, `todos.change`, `attention`, `settings.change`).
const frontListeners = new Map();
function onFront(method, listener) {
  const set = frontListeners.get(method) ?? new Set();
  frontListeners.set(method, set);
  set.add(listener);
  return () => set.delete(listener);
}
function pushFront(method, params) {
  for (const l of Array.from(frontListeners.get(method) ?? [])) {
    try {
      l(params ?? {});
    } catch (err) {
      hostLog("warn", `plugin ${method} listener threw`, err);
    }
  }
}

function describeErr(err) {
  if (err === undefined || err === null) return null;
  if (err instanceof Error) return { message: err.message, stack: err.stack ?? null };
  return err;
}
function hostLog(level, message, detail) {
  out("log", { level, message: String(message), detail: describeErr(detail) });
}

function withTimeout(promise, ms, what) {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(
        () => reject(new PluginServiceError("timeout", `${what} timed out after ${ms}ms`)),
        ms,
      );
    }),
  ]).finally(() => clearTimeout(timer));
}

// ---------------------------------------------------------------------------
// timeline-projection.ts

const MAX_TEXT = 100_000;
const MAX_SUMMARY = 200;
const MAX_PREVIEW = 1_000;
const cap = (text, max) => (text.length > max ? `${text.slice(0, max - 1)}…` : text);
const oneLine = (text, max) => cap(String(text).replace(/\s+/g, " ").trim(), max);

function summarizeToolDetail(detail) {
  if (!detail) return undefined;
  switch (detail.type) {
    case "shell":
      return oneLine(detail.command, MAX_SUMMARY);
    case "read":
    case "edit":
    case "write":
      return oneLine(detail.filePath, MAX_SUMMARY);
    case "search":
      return oneLine(detail.query, MAX_SUMMARY);
    case "fetch":
      return oneLine(detail.url, MAX_SUMMARY);
    case "sub_agent":
      return detail.description ? oneLine(detail.description, MAX_SUMMARY) : undefined;
    case "plain_text":
      return detail.text || detail.label
        ? oneLine(detail.text ?? detail.label ?? "", MAX_SUMMARY)
        : undefined;
    case "plan":
      return oneLine(detail.text, MAX_SUMMARY);
    default:
      return undefined;
  }
}

function projectTimelineItem(item) {
  switch (item?.type) {
    case "user_message":
      return { type: "user_message", text: cap(item.text, MAX_TEXT) };
    case "assistant_message":
      return { type: "assistant_message", text: cap(item.text, MAX_TEXT) };
    case "tool_call": {
      if (item.detail?.type === "plan")
        return { type: "plan", text: cap(item.detail.text, MAX_TEXT) };
      const summary = summarizeToolDetail(item.detail);
      return {
        type: "tool_call",
        callId: item.callId,
        name: item.name,
        status: item.status,
        ...(summary ? { summary } : {}),
      };
    }
    case "todo":
      return {
        type: "todo",
        items: item.items.map((t) => ({
          text: oneLine(t.text, MAX_SUMMARY),
          completed: t.completed,
        })),
      };
    case "error":
      return { type: "error", message: cap(item.message, MAX_PREVIEW * 4) };
    case "compaction":
      return { type: "compaction" };
    default:
      return null;
  }
}

function projectTimelineRow(row) {
  const item = projectTimelineItem(row.item);
  if (!item) return null;
  return {
    seq: row.seq,
    timestamp: row.timestamp,
    ...(row.turnId ? { turnId: row.turnId } : {}),
    item,
  };
}

const encodeTimelineCursor = (c) => `${c.epoch}:${c.seq}`;
function decodeTimelineCursor(value) {
  if (!value) return null;
  const at = value.lastIndexOf(":");
  if (at <= 0) return null;
  const seq = Number(value.slice(at + 1));
  if (!Number.isInteger(seq) || seq < 0) return null;
  return { epoch: value.slice(0, at), seq };
}

function previewInput(request) {
  const fromDetail = summarizeToolDetail(request.detail);
  if (request.detail?.type === "plan") return cap(request.detail.text, MAX_PREVIEW);
  if (fromDetail) return fromDetail;
  if (request.input === undefined) return undefined;
  try {
    return oneLine(JSON.stringify(request.input), MAX_PREVIEW);
  } catch {
    return undefined;
  }
}

function projectPermissionRequest(agentId, request) {
  const inputPreview = previewInput(request);
  return {
    agentId,
    requestId: request.id,
    name: request.name,
    kind: request.kind,
    ...(request.title ? { title: oneLine(request.title, MAX_SUMMARY) } : {}),
    ...(request.description ? { description: cap(request.description, MAX_PREVIEW) } : {}),
    ...(inputPreview ? { inputPreview } : {}),
    canAlways: (request.suggestions?.length ?? 0) > 0,
  };
}

// ---------------------------------------------------------------------------
// front-bridges.ts

const CREATED_BY_LABEL = "frogg.createdBy";
function sanitizeLabels(labels) {
  if (!labels || typeof labels !== "object")
    throw new PluginServiceError("invalid_request", "labels must be an object of strings");
  const entries = Object.entries(labels);
  if (entries.length > 20) throw new PluginServiceError("invalid_request", "At most 20 labels");
  const res = {};
  for (const [k, v] of entries) {
    if (typeof v !== "string" || !k || k.length > 64 || v.length > 256)
      throw new PluginServiceError("invalid_request", `Invalid label ${k}`);
    if (k === CREATED_BY_LABEL)
      throw new PluginServiceError("invalid_request", `Label ${k} is reserved for the host`);
    res[k] = v;
  }
  return res;
}

const obj = (v) => (v && typeof v === "object" ? v : {});
const str = (v) => (typeof v === "string" ? v : null);
const num = (v) => (typeof v === "number" ? v : undefined);
const DEFAULT_TIMELINE_LIMIT = 50;
const MAX_TIMELINE_LIMIT = 500;
const MAX_TRANSCRIBE_BYTES = 16 * 1024 * 1024;

function usageView(u) {
  if (!u) return null;
  const pick = [
    ["inputTokens", "inputTokens"],
    ["cachedInputTokens", "cachedInputTokens"],
    ["outputTokens", "outputTokens"],
    ["totalCostUsd", "costUsd"],
    ["contextWindowUsedTokens", "contextWindowUsedTokens"],
    ["contextWindowMaxTokens", "contextWindowMaxTokens"],
  ];
  const res = {};
  for (const [from, to] of pick) if (num(u[from]) !== undefined) res[to] = u[from];
  return res;
}

function summaryFromSnapshot(s) {
  const runtime = obj(s.runtimeInfo);
  const title = str(s.title);
  const status = str(s.status) ?? "idle";
  const requiresAttention = s.requiresAttention === true;
  const pendingCount = Array.isArray(s.pendingPermissions) ? s.pendingPermissions.length : 0;
  return {
    id: String(s.id),
    provider: String(s.provider),
    cwd: String(s.cwd),
    status,
    ...(title ? { title } : {}),
    createdAt: String(s.createdAt),
    updatedAt: String(s.updatedAt),
    model: str(runtime.model) ?? str(s.model),
    workspaceId: str(s.workspaceId),
    branch: null,
    labels: { ...obj(s.labels) },
    prUrl: null,
    usage: usageView(s.lastUsage ? obj(s.lastUsage) : null),
    requiresAttention,
    attentionReason: requiresAttention ? (str(s.attentionReason) ?? null) : null,
    pendingPermissions: pendingCount,
    lastError: status === "error" ? str(s.lastError) : null,
  };
}

const messagesOf = (reply) => {
  const frames = obj(reply).frames;
  return Array.isArray(frames) ? frames.map((f) => obj(obj(f).message)) : [];
};
function payloadOf(reply, type) {
  const found = messagesOf(reply).find((m) => m.type === type);
  if (!found) throw new PluginServiceError("internal", `The front sent no ${type}`);
  const payload = obj(found.payload);
  const error = str(payload.error);
  if (error)
    throw new PluginServiceError(/not found/i.test(error) ? "not_found" : "internal", error);
  return payload;
}
function statusPayload(reply) {
  const status = messagesOf(reply).find((m) => m.type === "status");
  const payload = obj(status?.payload);
  if (payload.status === "agent_created") return payload;
  throw new PluginServiceError("internal", str(payload.error) ?? "Agent creation failed");
}
function wireRow(e) {
  const r = obj(e);
  const turnId = str(r.turnId);
  const row = { seq: Number(r.seqStart), timestamp: String(r.timestamp), item: r.item };
  return turnId ? Object.assign(row, { turnId }) : row;
}

/**
 * Attention pushed by the front, completed with the agent's summary as Node's plugin host does
 * (`relayAttention`); events for agents the front no longer knows are dropped.
 */
function subscribeAttention(agents, listener) {
  return onFront("attention", (params) => {
    const agentId = String(params.agentId);
    void agents
      .get(agentId)
      .then((agent) => {
        if (!agent) return null;
        listener({
          agentId,
          reason: params.reason,
          agent,
          message: typeof params.message === "string" ? params.message : null,
          clientActive: params.clientActive === true,
        });
        return null;
      })
      .catch((err) => hostLog("warn", "Failed to publish plugin attention", err));
  });
}

// A plugin's `view` as the relayed sender; the plugin's identity comes from its manifest. The
// daemon checks the rest and falls back to the plain text when it is malformed.
function pluginSender(manifest, view) {
  if (!Array.isArray(view.items) || !view.items.length || view.items.length > 50)
    throw new PluginServiceError("invalid_request", "view is not valid");
  const name = String(manifest.name).slice(0, 80);
  return {
    source: "plugin",
    plugin: { id: manifest.id, name, ...(view.icon ? { icon: String(view.icon) } : {}) },
    externalId: String(view.from?.id ?? "self"),
    displayName: String(view.from?.name ?? name),
    items: view.items,
  };
}

function createAgentBridge() {
  const dispatch = (type, fields) =>
    call("agents.dispatch", { message: { type, requestId: crypto.randomUUID(), ...fields } });
  const fetchSnapshot = async (agentId) => {
    const payload = payloadOf(
      await dispatch("fetch_agent_request", { agentId }),
      "fetch_agent_response",
    );
    return payload.agent ? obj(payload.agent) : null;
  };
  const requireSnapshot = async (agentId) => {
    const s = await fetchSnapshot(agentId).catch(() => null);
    if (!s || s.archivedAt) throw new PluginServiceError("not_found", `No agent ${agentId}`);
    return s;
  };
  const listSnapshots = async () => {
    const payload = payloadOf(await dispatch("fetch_agents_request", {}), "fetch_agents_response");
    const entries = Array.isArray(payload.entries) ? payload.entries : [];
    return entries.map((e) => obj(obj(e).agent)).filter((a) => !a.archivedAt);
  };
  let watching = false;
  const watch = (listener) => {
    if (!watching) {
      watching = true;
      void call("agents.watch").catch(() => {
        watching = false;
      });
    }
    return onFront("agents.frame", (params) => listener(obj(obj(params.frame).message)));
  };
  return {
    list: async () => (await listSnapshots()).map(summaryFromSnapshot),
    get: async (agentId) => {
      const s = await fetchSnapshot(agentId).catch(() => null);
      return s && !s.archivedAt ? summaryFromSnapshot(s) : null;
    },
    subscribe: (listener) =>
      watch((message) => {
        const payload = obj(message.payload);
        if (message.type === "agent_update" && payload.kind === "upsert") {
          const agent = obj(payload.agent);
          listener({ agentId: String(agent.id), kind: "state", agent: summaryFromSnapshot(agent) });
          return;
        }
        if (message.type !== "agent_stream") return;
        const event = obj(payload.event);
        if (event.type !== "timeline") return;
        const seq = num(payload.seq);
        const entry =
          seq !== undefined
            ? projectTimelineRow({
                seq,
                timestamp: String(payload.timestamp),
                item: event.item,
                ...(str(event.turnId) ? { turnId: String(event.turnId) } : {}),
              })
            : null;
        const epoch = str(payload.epoch);
        listener({
          agentId: String(payload.agentId),
          kind: "timeline",
          ...(entry ? { entry } : {}),
          ...(entry && epoch ? { cursor: encodeTimelineCursor({ epoch, seq: entry.seq }) } : {}),
        });
      }),
    sendMessage: async (agentId, text, attachments, onBehalfOf) => {
      await requireSnapshot(agentId);
      const list = Array.isArray(attachments) ? attachments : [];
      const images = list
        .filter((a) => a.mime.startsWith("image/"))
        .map((a) => ({ data: a.data, mimeType: a.mime }));
      const inlined = list
        .filter((a) => !a.mime.startsWith("image/"))
        .map((a) => `Attached file ${a.name} (${a.mime}):\n\n${sync("b64utf8", a.data)}`);
      const payload = payloadOf(
        await dispatch("send_agent_message_request", {
          agentId,
          // A plugin never brings an archived agent back.
          unarchive: false,
          text: [text, ...inlined].join("\n\n"),
          ...(images.length ? { images } : {}),
          ...(onBehalfOf ? { onBehalfOf } : {}),
        }),
        "send_agent_message_response",
      );
      if (payload.accepted === false)
        throw new PluginServiceError("internal", "Message not accepted");
    },
    getTimeline: async (agentId, options) => {
      await requireSnapshot(agentId);
      const limit = Math.min(
        Math.max(1, Math.floor(options?.limit ?? DEFAULT_TIMELINE_LIMIT)),
        MAX_TIMELINE_LIMIT,
      );
      const cursor = decodeTimelineCursor(options?.cursor);
      const p = payloadOf(
        await dispatch("fetch_agent_timeline_request", {
          agentId,
          projection: "canonical",
          limit,
          ...(cursor ? { direction: "after", cursor } : { direction: "tail" }),
        }),
        "fetch_agent_timeline_response",
      );
      const rows = (Array.isArray(p.entries) ? p.entries : []).map(wireRow);
      const win = obj(p.window);
      const epoch = String(p.epoch);
      const maxSeq = Number(win.maxSeq ?? 0);
      const reset = cursor
        ? p.reset === true || p.staleCursor === true || cursor.epoch !== epoch
        : false;
      const last = rows.length ? rows[rows.length - 1].seq : (cursor?.seq ?? maxSeq);
      return {
        entries: rows.map(projectTimelineRow).filter((e) => e !== null),
        cursor: encodeTimelineCursor({ epoch, seq: reset && !rows.length ? maxSeq : last }),
        reset,
        hasMore: p.hasNewer === true,
      };
    },
    getLastAssistantMessage: async (agentId) => {
      await requireSnapshot(agentId);
      const p = payloadOf(
        await dispatch("fetch_agent_timeline_request", {
          agentId,
          projection: "canonical",
          direction: "tail",
          limit: 200,
        }),
        "fetch_agent_timeline_response",
      );
      const entries = Array.isArray(p.entries) ? p.entries : [];
      for (let i = entries.length - 1; i >= 0; i--) {
        const item = obj(obj(entries[i]).item);
        if (item.type === "assistant_message") return str(item.text);
      }
      return null;
    },
    getDiffStat: async (agentId) => {
      await requireSnapshot(agentId);
      return null;
    },
    listProviders: async () => {
      const ids = await call("agents.providers");
      return (Array.isArray(ids) ? ids : []).map((id) => ({ id, label: id, available: true }));
    },
    create: async (input, owner) => {
      const workspace = obj(await call("workspaces.snapshot"));
      const record = (Array.isArray(workspace.workspaces) ? workspace.workspaces : [])
        .map(obj)
        .find((w) => w.workspaceId === input.workspaceId && !w.archivedAt);
      if (!record)
        throw new PluginServiceError("not_found", `No active workspace ${input.workspaceId}`);
      const title = input.title?.trim() || null;
      const created = statusPayload(
        await dispatch("create_agent_request", {
          config: {
            provider: input.provider,
            cwd: record.cwd,
            ...(title ? { title } : {}),
            ...(input.model ? { model: input.model } : {}),
            ...(input.modeId ? { modeId: input.modeId } : {}),
          },
          workspaceId: input.workspaceId,
          labels: {
            ...(input.labels ? sanitizeLabels(input.labels) : {}),
            [CREATED_BY_LABEL]: owner,
          },
          ...(input.prompt ? { initialPrompt: input.prompt } : {}),
        }),
      );
      const agentId = String(created.agentId ?? obj(created.agent).id);
      return summaryFromSnapshot(await requireSnapshot(agentId));
    },
    cancel: async (agentId) => {
      await requireSnapshot(agentId);
      payloadOf(await dispatch("cancel_agent_request", { agentId }), "cancel_agent_response");
    },
    archive: async (agentId) => {
      await requireSnapshot(agentId);
      const reply = await dispatch("archive_agent_request", { agentId });
      if (!messagesOf(reply).some((m) => m.type === "agent_archived"))
        payloadOf(reply, "archive_agent_response");
    },
    listPermissions: async (agentId) => {
      const snapshots = agentId ? [await requireSnapshot(agentId)] : await listSnapshots();
      return snapshots.flatMap((s) =>
        (Array.isArray(s.pendingPermissions) ? s.pendingPermissions : []).map((r) =>
          projectPermissionRequest(String(s.id), r),
        ),
      );
    },
    subscribePermissions: (onRequest, onResolved) =>
      watch((message) => {
        const payload = obj(message.payload);
        if (message.type === "agent_permission_request") {
          onRequest({
            ...projectPermissionRequest(String(payload.agentId), payload.request),
            requestedAt: new Date().toISOString(),
          });
        } else if (message.type === "agent_permission_resolved") {
          onResolved({
            agentId: String(payload.agentId),
            requestId: String(payload.requestId),
            behavior: obj(payload.resolution).behavior,
          });
        }
      }),
    respondToPermission: async (agentId, requestId, decision, message) => {
      const snapshot = await requireSnapshot(agentId);
      const request = (
        Array.isArray(snapshot.pendingPermissions) ? snapshot.pendingPermissions : []
      )
        .map(obj)
        .find((r) => r.id === requestId);
      if (!request)
        throw new PluginServiceError(
          "already_resolved",
          "That permission request is no longer pending",
        );
      const suggestions = Array.isArray(request.suggestions) ? request.suggestions : [];
      const response =
        decision === "deny"
          ? { behavior: "deny", ...(message ? { message } : {}) }
          : {
              behavior: "allow",
              ...(decision === "always" && suggestions.length
                ? { updatedPermissions: suggestions }
                : {}),
            };
      await dispatch("agent_permission_response", { agentId, requestId, response });
    },
  };
}

function createWorkspacesBridge() {
  const snapshot = async () => {
    const s = obj(await call("workspaces.snapshot"));
    return {
      projects: (Array.isArray(s.projects) ? s.projects : []).map(obj),
      workspaces: (Array.isArray(s.workspaces) ? s.workspaces : []).map(obj),
    };
  };
  const projectView = (p) => ({
    id: String(p.projectId),
    name: String(p.customName ?? p.displayName),
    rootPath: String(p.rootPath),
  });
  const workspaceView = (w) => ({
    id: String(w.workspaceId),
    projectId: String(w.projectId),
    title: String(w.title ?? w.displayName),
    cwd: String(w.cwd),
    branch: str(w.branch),
    kind: w.kind,
  });
  return {
    listProjects: async () =>
      (await snapshot()).projects.filter((p) => !p.archivedAt).map(projectView),
    list: async (projectId) =>
      (await snapshot()).workspaces
        .filter((w) => !w.archivedAt && (!projectId || w.projectId === projectId))
        .map(workspaceView),
    get: async (workspaceId) => {
      const w = (await snapshot()).workspaces.find((x) => x.workspaceId === workspaceId);
      return w && !w.archivedAt ? workspaceView(w) : null;
    },
  };
}

function createTodosBridge() {
  const tcall = (method, ...args) => call("todos.call", { method, args });
  let watching = false;
  return {
    list: (projectId, filter) => tcall("list", projectId, filter),
    get: (projectId, todoId) => tcall("get", projectId, todoId),
    subscribe: (listener) => {
      if (!watching) {
        watching = true;
        void call("todos.watch").catch(() => {
          watching = false;
        });
      }
      return onFront("todos.change", (params) => listener(params));
    },
    create: (projectId, input) => tcall("create", projectId, input),
    update: (projectId, todoId, patch) => tcall("update", projectId, todoId, patch),
    setStatus: (projectId, todoId, status, note) =>
      tcall("setStatus", projectId, todoId, status, note),
    addNote: async (projectId, todoId, note) => {
      await tcall("addNote", projectId, todoId, note);
    },
  };
}

const SUPPORTED_ENCODED_MIME = ["audio/ogg", "audio/opus", "audio/wav"];
function createSpeechBridge(available) {
  return {
    available: () => ({ ...available }),
    transcribe: async (input) => {
      if (!available.stt)
        throw new PluginServiceError("not_active", "This host has no speech-to-text backend");
      const raw = "pcm16" in input ? input.pcm16 : input.audio;
      const bytes = Math.floor((raw.replace(/=+$/, "").length * 3) / 4);
      if (bytes === 0) return { text: "" };
      if (bytes > MAX_TRANSCRIBE_BYTES)
        throw new PluginServiceError("invalid_request", "audio is too long to transcribe");
      // The engine has no ogg/opus decoder yet; encoded audio still needs the Node host.
      if (!("pcm16" in input))
        throw new PluginServiceError(
          "not_active",
          "Encoded audio is not supported by this plugin engine; send pcm16",
        );
      return call("speech.transcribe", {
        pcm16: input.pcm16,
        sampleRate: input.sampleRate,
        ...(input.language ? { language: input.language } : {}),
      });
    },
    synthesize: async (text) => {
      if (!available.tts)
        throw new PluginServiceError("not_active", "This host has no text-to-speech backend");
      return call("speech.synthesize", { text });
    },
  };
}

// ---------------------------------------------------------------------------
// runtime-v2.ts

const MAX_ACTOR = 200;
const forbidden = (c) => new PluginServiceError("forbidden", `capability ${c} not granted`);
const unavailable = (what) =>
  new PluginServiceError("not_active", `${what} is not available on this host`);

function requireActor(options) {
  const actor = options?.actor;
  if (typeof actor !== "string" || !actor.trim())
    throw new PluginServiceError(
      "invalid_request",
      'this call needs { actor }, e.g. { actor: "discord:1234" }',
    );
  return actor.trim().slice(0, MAX_ACTOR);
}

function gate(deps, c, remote) {
  if (!deps.has(c)) throw forbidden(c);
  if (remote && !deps.remoteControl())
    throw new PluginServiceError(
      "forbidden",
      `remote control is off for ${deps.pluginId}; the host owner can turn it on under Plugins`,
    );
}

function asyncCall(fn) {
  try {
    return fn();
  } catch (err) {
    return Promise.reject(err);
  }
}

function buildHostInfo(deps) {
  return {
    version: deps.host.version,
    apiVersions: [...deps.host.apiVersions],
    features: [...deps.host.features],
    get remoteControl() {
      return deps.remoteControl();
    },
    onRemoteControlChange: (listener) =>
      deps.track(deps.onRemoteControlChange(deps.guard("remote control", listener))),
  };
}

function buildAgentsV2(deps) {
  const agents = () => {
    if (!deps.agents) throw unavailable("The agent API");
    return deps.agents;
  };
  const read = (fn) =>
    asyncCall(() => {
      gate(deps, "agent.read", false);
      return fn();
    });
  const manage = (op, target, options, fn) =>
    asyncCall(async () => {
      gate(deps, "agent.manage", true);
      const actor = requireActor(options);
      const result = await fn();
      deps.audit({ actor, op, target });
      return result;
    });
  return {
    getTimeline: (agentId, options) => read(() => agents().getTimeline(agentId, options)),
    getLastAssistantMessage: (agentId) => read(() => agents().getLastAssistantMessage(agentId)),
    getDiffStat: (agentId) => read(() => agents().getDiffStat(agentId)),
    listProviders: () => read(() => agents().listProviders()),
    onAttention: (listener, options) => {
      gate(deps, "agent.read", false);
      if (!deps.subscribeAttention) throw unavailable("Attention events");
      const force = options?.force === true;
      const safe = deps.guard("attention", listener);
      return deps.track(
        deps.subscribeAttention((event) => {
          if (event.clientActive && !force) return;
          safe(event);
        }),
      );
    },
    create: (input) =>
      manage("agents.create", input?.workspaceId ?? "", input, async () => {
        if (!input || typeof input.prompt !== "string" || !input.prompt.trim())
          throw new PluginServiceError("invalid_request", "prompt is required");
        if (typeof input.provider !== "string" || !input.provider)
          throw new PluginServiceError("invalid_request", "provider is required");
        if (typeof input.workspaceId !== "string" || !input.workspaceId)
          throw new PluginServiceError("invalid_request", "workspaceId is required");
        return agents().create(input, `plugin:${deps.pluginId}`);
      }),
    cancel: (agentId, options) =>
      manage("agents.cancel", agentId, options, () => agents().cancel(agentId)),
    archive: (agentId, options) =>
      manage("agents.archive", agentId, options, () => agents().archive(agentId)),
  };
}

function buildPermissionsV2(deps) {
  const agents = () => {
    if (!deps.agents) throw unavailable("The permissions API");
    return deps.agents;
  };
  let requestListeners = null;
  let resolvedListeners = null;
  let unsubscribe = null;
  const ensure = () => {
    if (unsubscribe) return;
    requestListeners = new Set();
    resolvedListeners = new Set();
    unsubscribe = agents().subscribePermissions(
      (request) => {
        if (!deps.remoteControl()) return;
        for (const l of requestListeners ?? []) l(request);
      },
      (resolved) => {
        if (!deps.remoteControl()) return;
        for (const l of resolvedListeners ?? []) l(resolved);
      },
    );
    deps.track(() => {
      unsubscribe?.();
      unsubscribe = null;
    });
  };
  return {
    list: (agentId) =>
      asyncCall(() => {
        gate(deps, "agent.permissions", true);
        return agents().listPermissions(agentId);
      }),
    onRequest: (listener) => {
      if (!deps.has("agent.permissions")) throw forbidden("agent.permissions");
      ensure();
      const safe = deps.guard("permission request", listener);
      requestListeners.add(safe);
      return deps.track(() => requestListeners?.delete(safe));
    },
    onResolved: (listener) => {
      if (!deps.has("agent.permissions")) throw forbidden("agent.permissions");
      ensure();
      const safe = deps.guard("permission resolved", listener);
      resolvedListeners.add(safe);
      return deps.track(() => resolvedListeners?.delete(safe));
    },
    respond: (agentId, requestId, decision, options) =>
      asyncCall(async () => {
        gate(deps, "agent.permissions", true);
        const actor = requireActor(options);
        if (decision !== "allow" && decision !== "deny" && decision !== "always")
          throw new PluginServiceError("invalid_request", "decision must be allow, deny or always");
        const message =
          typeof options?.message === "string" ? options.message.slice(0, 2000) : undefined;
        await agents().respondToPermission(agentId, requestId, decision, message);
        deps.audit({ actor, op: `permissions.${decision}`, target: `${agentId}/${requestId}` });
      }),
  };
}

function buildWorkspacesV2(deps) {
  const ws = () => {
    if (!deps.workspaces) throw unavailable("The workspaces API");
    return deps.workspaces;
  };
  const read = (fn) =>
    asyncCall(() => {
      gate(deps, "workspaces.read", false);
      return fn();
    });
  return {
    listProjects: () => read(() => ws().listProjects()),
    list: (projectId) => read(() => ws().list(projectId)),
    get: (workspaceId) => read(() => ws().get(workspaceId)),
  };
}

function buildProvidersV2(deps) {
  let environment = null;
  return {
    setEnvironment: (env) =>
      asyncCall(async () => {
        gate(deps, "process.spawn", false);
        const { pluginId } = deps;
        // The new one first, so that no agent starts without either.
        const token = env ? `${pluginId}:env:${Date.now()}:${Math.random()}` : null;
        if (token) await call("environment.register", { pluginId, token, env });
        const old = environment;
        environment =
          token &&
          deps.track(() => {
            call("environment.unregister", { pluginId, token }).catch(() => undefined);
          });
        old?.dispose();
      }),
    register: (provider) =>
      asyncCall(async () => {
        gate(deps, "process.spawn", false);
        const { pluginId, pluginName } = deps;
        const token = `${pluginId}:${Date.now()}:${Math.random()}`;
        await call("providers.register", { pluginId, pluginName, token, provider });
        return deps.track(() => {
          call("providers.unregister", { pluginId, token }).catch(() => undefined);
        });
      }),
  };
}

function buildTodosV2(deps) {
  const todos = () => {
    if (!deps.todos) throw unavailable("The to-dos API");
    return deps.todos;
  };
  const read = (fn) =>
    asyncCall(() => {
      gate(deps, "todos.read", false);
      return fn();
    });
  const write = (op, target, options, fn) =>
    asyncCall(async () => {
      gate(deps, "todos.write", true);
      const actor = requireActor(options);
      const result = await fn(actor);
      deps.audit({ actor, op, target });
      return result;
    });
  return {
    list: (projectId, filter) => read(() => todos().list(projectId, filter)),
    get: (projectId, todoId) => read(() => todos().get(projectId, todoId)),
    onChange: (listener) => {
      gate(deps, "todos.read", false);
      return deps.track(todos().subscribe(deps.guard("todo", listener)));
    },
    create: (projectId, input, options) =>
      write("todos.create", projectId, options, () => todos().create(projectId, input)),
    update: (projectId, todoId, patch, options) =>
      write("todos.update", `${projectId}/${todoId}`, options, () =>
        todos().update(projectId, todoId, patch),
      ),
    setStatus: (projectId, todoId, status, options) =>
      write("todos.set_status", `${projectId}/${todoId}`, options, (actor) =>
        todos().setStatus(projectId, todoId, status, `Status set to ${status} by ${actor}`),
      ),
    addNote: (projectId, todoId, note, options) =>
      write("todos.add_note", `${projectId}/${todoId}`, options, (actor) =>
        todos().addNote(projectId, todoId, `${note}\n— ${actor}`),
      ),
  };
}

// ---------------------------------------------------------------------------
// runtime.ts

const CAPABILITIES = new Set([
  "agent.read",
  "agent.write",
  "agent.manage",
  "agent.permissions",
  "workspaces.read",
  "todos.read",
  "todos.write",
  "network",
  "process.spawn",
  "settings.store",
  "ui.contribute",
  "rpc",
  "speech",
]);
const MAX_EVENT_BYTES = 256 * 1024;
const MAX_SYNTHESIZE_CHARS = 4000;
const MAX_NOTICES = 5;

/** Bounded copy of what a plugin passed to `setNotice`. Kept in step with runtime.ts. */
function cleanNotice(id, n) {
  const actions = Array.isArray(n.actions) ? n.actions : [];
  return {
    id,
    title: String(n.title ?? "").slice(0, 120),
    ...(n.detail ? { detail: String(n.detail).slice(0, 500) } : {}),
    level: String(n.level ?? "info"),
    actions: actions.slice(0, 2).map((a) => {
      const action = {
        label: String(a.label).slice(0, 40),
        method: String(a.method).slice(0, 128),
      };
      if (a.params) action.params = a.params;
      return action;
    }),
  };
}

// Globals a Node-only module touches at load time; a ReferenceError naming one means the plugin
// needs Node, so the service falls back to the Node host.
const NODE_GLOBALS =
  /^(require|module|exports|process|Buffer|__dirname|__filename|global|setImmediate) is not defined/;

class Runtime {
  constructor(spec) {
    this.spec = spec;
    this.id = spec.manifest.id;
    this.rpc = new Map();
    this.badges = new Map();
    this.notices = new Map();
    this.cleanups = new Set();
    this.module = null;
    this.abort = new AbortController();
    this.status = "inactive";
    this.remote = spec.remoteControl === true;
    this.remoteListeners = new Set();
  }
  has(c) {
    return this.spec.granted.includes(c);
  }
  track(fn) {
    let done = false;
    const wrapped = () => fn();
    this.cleanups.add(wrapped);
    return {
      dispose: () => {
        if (done) return;
        done = true;
        this.cleanups.delete(wrapped);
        fn();
      },
    };
  }
  warn(err, message, level = "warn") {
    hostLog(level, message, err);
  }
  guard(what, fn) {
    return (...args) => {
      try {
        fn(...args);
      } catch (err) {
        this.warn(err, `plugin ${what} listener threw`);
      }
    };
  }
  audit(entry) {
    out("audit", { at: new Date().toISOString(), pluginId: this.id, ...entry });
  }
  v2Gate() {
    return { pluginId: this.id, has: (c) => this.has(c), remoteControl: () => this.remote };
  }

  buildContext() {
    const { manifest } = this.spec;
    const line = (level) => (m, d) =>
      out("plugin_log", { level, message: String(m), detail: describeErr(d) });
    const v2 = manifest.apiVersion >= 2;
    const ctx = {
      apiVersion: v2 ? 2 : 1,
      signal: this.abort.signal,
      log: { debug: line("debug"), info: line("info"), warn: line("warn"), error: line("error") },
      plugin: {
        id: manifest.id,
        version: manifest.version,
        dataDir: this.spec.dataDir,
        dev: this.spec.dev,
        capabilities: this.spec.granted.filter((c) => CAPABILITIES.has(c)),
      },
    };
    if (this.has("settings.store")) {
      ctx.settings = {
        get: async (key) => {
          const v = await call("settings.get", { key });
          return v === null ? undefined : v;
        },
        set: (key, value) =>
          call("settings.set", { values: { [key]: value ?? null } }).then(() => undefined),
        delete: (key) => call("settings.set", { values: { [key]: null } }).then(() => undefined),
        all: () => call("settings.all"),
        onChange: (listener) => {
          const safe = this.guard("settings", listener);
          return this.track(
            onFront("settings.change", (p) => safe(p.key, p.value === null ? undefined : p.value)),
          );
        },
      };
    }
    const agents = this.spec.availability.agents ? createAgentBridge() : null;
    this.agents = agents;
    if (agents && (this.has("agent.read") || this.has("agent.write") || this.has("agent.manage"))) {
      const denied = (c) => () =>
        Promise.reject(new PluginServiceError("forbidden", `capability ${c} not granted`));
      ctx.agents = {
        list: this.has("agent.read") ? () => agents.list() : denied("agent.read"),
        get: this.has("agent.read") ? (id) => agents.get(id) : denied("agent.read"),
        onEvent: (listener) => {
          if (!this.has("agent.read"))
            throw new PluginServiceError("forbidden", "capability agent.read not granted");
          return this.track(agents.subscribe(this.guard("agent", listener)));
        },
        sendMessage: this.has("agent.write")
          ? async (id, text, options) => {
              if (typeof text !== "string" || !text.trim())
                throw new PluginServiceError("invalid_request", "text is required");
              if (v2) gate(this.v2Gate(), "agent.write", true);
              const attachments = v2 ? options?.attachments : undefined;
              const view = v2 ? options?.view : undefined;
              await agents.sendMessage(
                id,
                text,
                attachments,
                view ? pluginSender(manifest, view) : undefined,
              );
              if (v2) {
                const actor =
                  typeof options?.actor === "string" && options.actor.trim()
                    ? options.actor.trim().slice(0, 200)
                    : `plugin:${manifest.id}`;
                this.audit({ actor, op: "agents.send_message", target: id });
              }
            }
          : denied("agent.write"),
      };
    }
    if (v2) this.addV2(ctx);
    if (this.has("rpc")) {
      ctx.rpc = {
        handle: (method, handler) => {
          if (typeof method !== "string" || !method || typeof handler !== "function")
            throw new PluginServiceError(
              "invalid_request",
              "rpc.handle(method, handler) requires a method name and function",
            );
          this.rpc.set(method, handler);
          return this.track(() => {
            if (this.rpc.get(method) === handler) this.rpc.delete(method);
          });
        },
      };
      ctx.events = {
        emit: (event, data) => {
          if (typeof event !== "string" || !event || event.length > 128)
            throw new PluginServiceError("invalid_request", "events.emit(event) needs a name");
          let json;
          try {
            json = data === undefined ? null : JSON.parse(JSON.stringify(data));
          } catch {
            throw new PluginServiceError("invalid_request", "event data must be JSON");
          }
          if (JSON.stringify(json).length > MAX_EVENT_BYTES)
            throw new PluginServiceError("invalid_request", "event data is too large");
          out("event", { event, data: json });
        },
      };
    }
    if (this.has("speech")) {
      const sp = this.spec.availability.speech;
      const speech = sp && (sp.stt || sp.tts) ? createSpeechBridge(sp) : null;
      const noSpeech = () =>
        Promise.reject(new PluginServiceError("not_active", "This host has no speech backend"));
      ctx.speech = {
        available: async () => speech?.available() ?? { stt: false, tts: false },
        transcribe: (input) => {
          if (!speech) return noSpeech();
          const pcmOk =
            !!input &&
            "pcm16" in input &&
            typeof input.pcm16 === "string" &&
            Number.isInteger(input.sampleRate) &&
            input.sampleRate >= 8000 &&
            input.sampleRate <= 96000;
          const encodedOk =
            !!input &&
            !("pcm16" in input) &&
            typeof input.audio === "string" &&
            typeof input.mimeType === "string" &&
            SUPPORTED_ENCODED_MIME.includes(input.mimeType.split(";")[0].trim().toLowerCase());
          if (!pcmOk && !encodedOk)
            return Promise.reject(
              new PluginServiceError(
                "invalid_request",
                "transcribe needs { pcm16, sampleRate } (base64 PCM16, rate 8000..96000) or " +
                  `{ audio, mimeType } (base64; mimeType one of ${SUPPORTED_ENCODED_MIME.join(", ")})`,
              ),
            );
          return speech.transcribe(input);
        },
        synthesize: (text, options) => {
          if (!speech) return noSpeech();
          if (typeof text !== "string" || !text.trim())
            return Promise.reject(new PluginServiceError("invalid_request", "text is required"));
          return speech.synthesize(text.slice(0, MAX_SYNTHESIZE_CHARS), options);
        },
      };
    }
    if (this.has("ui.contribute")) {
      ctx.ui = {
        setBadge: (id, text) => {
          if (text === null || text === "") this.badges.delete(id);
          else this.badges.set(id, String(text).slice(0, 32));
          out("badges", Object.fromEntries(this.badges));
        },
        setNotice: (id, notice) => {
          const key = String(id).slice(0, 64);
          if (notice === null) {
            if (!this.notices.delete(key)) return;
          } else {
            if (!this.notices.has(key) && this.notices.size >= MAX_NOTICES)
              throw new PluginServiceError("invalid_request", "too many notices");
            this.notices.set(key, cleanNotice(key, notice));
          }
          out("notices", [...this.notices.values()]);
        },
        notify: (message, level = "info") =>
          out("notify", { message: String(message).slice(0, 500), level }),
        refreshPanel: (panelId) => out("refresh_panel", { panelId }),
      };
    }
    return ctx;
  }

  addV2(ctx) {
    const a = this.spec.availability;
    const deps = {
      pluginId: this.id,
      pluginName: this.spec.manifest?.name ?? this.id,
      has: (c) => this.has(c),
      remoteControl: () => this.remote,
      onRemoteControlChange: (listener) => {
        this.remoteListeners.add(listener);
        return () => this.remoteListeners.delete(listener);
      },
      track: (fn) => this.track(fn),
      guard: (what, fn) => this.guard(what, fn),
      audit: (entry) => this.audit(entry),
      host: { version: this.spec.hostVersion, apiVersions: [1, 2], features: this.spec.features },
      agents: this.agents,
      subscribeAttention: a.agents ? (listener) => subscribeAttention(this.agents, listener) : null,
      workspaces: a.workspaces ? createWorkspacesBridge() : null,
      todos: a.todos ? createTodosBridge() : null,
    };
    ctx.host = buildHostInfo(deps);
    if (ctx.agents) Object.assign(ctx.agents, buildAgentsV2(deps));
    if (this.has("agent.permissions")) ctx.permissions = buildPermissionsV2(deps);
    if (a.providers && this.has("process.spawn")) ctx.providers = buildProvidersV2(deps);
    if (this.has("workspaces.read")) ctx.workspaces = buildWorkspacesV2(deps);
    if (this.has("todos.read") || this.has("todos.write")) ctx.todos = buildTodosV2(deps);
  }

  setRemoteControl(enabled) {
    this.remote = enabled === true;
    for (const l of Array.from(this.remoteListeners)) l(this.remote);
  }

  async activate() {
    const entry = this.spec.entryPath;
    if (!entry) {
      this.status = "inactive";
      return { status: "inactive" };
    }
    try {
      const mod = (await withTimeout(import(entry), this.spec.activateTimeoutMs, "import")) ?? {};
      const activate = typeof mod.default === "function" ? mod.default : mod.activate;
      if (typeof activate !== "function")
        throw new Error("entry module must export activate(ctx) as default or named export");
      this.module = mod;
      await withTimeout(
        Promise.resolve().then(() => activate(this.buildContext())),
        this.spec.activateTimeoutMs,
        "activate",
      );
      this.status = "active";
      return { status: "active" };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      if (
        /FROGG_NEEDS_NODE/.test(message) ||
        (err instanceof ReferenceError && NODE_GLOBALS.test(message))
      ) {
        await this.deactivate().catch(() => undefined);
        return { status: "needs_node", error: message.replace(/^.*FROGG_NEEDS_NODE:\s*/, "") };
      }
      this.warn(err, "plugin failed to activate", "error");
      await this.deactivate().catch(() => undefined);
      this.status = "error";
      return { status: "error", error: message };
    }
  }

  async deactivate() {
    const mod = this.module;
    this.module = null;
    this.abort.abort();
    try {
      if (mod && typeof mod.deactivate === "function")
        await withTimeout(
          Promise.resolve().then(() => mod.deactivate()),
          5_000,
          "deactivate",
        );
    } catch (err) {
      this.warn(err, "plugin deactivate failed");
    } finally {
      for (const fn of Array.from(this.cleanups)) {
        try {
          fn();
        } catch {}
      }
      this.cleanups.clear();
      this.rpc.clear();
      this.badges.clear();
      this.notices.clear();
      this.abort = new AbortController();
      if (this.status === "active") this.status = "inactive";
    }
  }

  async call(method, params, context) {
    if (this.status !== "active")
      throw new PluginServiceError("not_active", `Plugin ${this.id} is not active`);
    const handler = this.rpc.get(method);
    if (!handler)
      throw new PluginServiceError("not_found", `Plugin ${this.id} has no RPC method ${method}`);
    let result;
    try {
      result = await withTimeout(
        Promise.resolve().then(() => handler(params, context)),
        this.spec.rpcTimeoutMs,
        `${this.id} ${method}`,
      );
    } catch (err) {
      if (err instanceof PluginServiceError && err.code === "timeout") throw err;
      throw new PluginServiceError(
        "plugin_error",
        err instanceof Error ? err.message : String(err),
      );
    }
    try {
      return result === undefined ? null : JSON.parse(JSON.stringify(result));
    } catch {
      throw new PluginServiceError(
        "plugin_error",
        `${method} returned a value that is not JSON-serializable`,
      );
    }
  }
}

// ---------------------------------------------------------------------------
// The Rust side's entry point.

let runtime = null;
const reply = (rid, promise) =>
  Promise.resolve()
    .then(() => promise())
    .then(
      (value) => out("reply", { rid, ok: true, value: value === undefined ? null : value }),
      (err) =>
        out("reply", {
          rid,
          ok: false,
          code: err instanceof PluginServiceError ? err.code : "internal",
          message: err instanceof Error ? err.message : String(err),
        }),
    );

globalThis.__frogg = {
  recv(kind, json) {
    const m = JSON.parse(json);
    switch (kind) {
      case "init":
        runtime = new Runtime(m);
        return;
      case "activate":
        return void reply(m.rid, () => runtime.activate());
      case "deactivate":
        return void reply(m.rid, () => runtime.deactivate());
      case "call":
        return void reply(m.rid, () => runtime.call(m.method, m.params, m.context ?? {}));
      case "settle":
        return settle(m.id, m.reply);
      case "timer":
        return fireTimer(m.id);
      case "remote_control":
        return runtime.setRemoteControl(m.enabled);
      case "push":
        return pushFront(m.method, m.params);
      case "status":
        return void reply(m.rid, async () => ({
          status: runtime.status,
          badges: Object.fromEntries(runtime.badges),
        }));
    }
  },
};

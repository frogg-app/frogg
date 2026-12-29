// Plugin host bridges served by the Rust front (FROGG_RS_NATIVE_PLUGINS). The host reaches the
// front over its stdio link (`FrontLink`): agents speak the native agent wire (the same
// request/response frames a client sends), workspaces read the front's registry, speech runs on
// the front's speech service, and to-dos go through the front to Node, which still owns them.
// The views match the in-process bridges (agent-bridge.ts, host-bridges.ts, speech-bridge.ts).
import { randomUUID } from "node:crypto";
import type {
  PluginAgentSummary,
  PluginPermissionRequest,
  PluginProject,
  PluginTimelinePage,
  PluginTodo,
  PluginTodoChange,
  PluginTodoDetail,
  PluginWorkspace,
} from "@frogg/protocol/plugins/api-v1";
import type { AgentPermissionRequest, AgentTimelineItem } from "../agent/agent-sdk-types.js";
import { CREATED_BY_LABEL, sanitizeLabels } from "./agent-bridge.js";
import { decodeEncodedAudio } from "./encoded-audio.js";
import { PluginServiceError } from "./errors.js";
import type {
  PluginAgentBridge,
  PluginProvidersBridge,
  PluginSpeechBridge,
  PluginTodosBridge,
  PluginWorkspacesBridge,
} from "./runtime.js";
import {
  decodeTimelineCursor,
  encodeTimelineCursor,
  projectPermissionRequest,
  projectTimelineRow,
} from "./timeline-projection.js";

export interface FrontLink {
  /** A host call; rejects with a PluginServiceError carrying the front's code. */
  call(method: string, params?: unknown): Promise<unknown>;
  /** Front notifications (`agents.frame`, `todos.change`); returns an unsubscribe. */
  on(method: string, listener: (params: Record<string, unknown>) => void): () => void;
}

export interface FrontAvailability {
  agents: boolean;
  providers: boolean;
  workspaces: boolean;
  todos: boolean;
  speech: { stt: boolean; tts: boolean };
}

type Obj = Record<string, unknown>;
const obj = (v: unknown): Obj => (v && typeof v === "object" ? (v as Obj) : {});
const str = (v: unknown): string | null => (typeof v === "string" ? v : null);
const num = (v: unknown): number | undefined => (typeof v === "number" ? v : undefined);

const DEFAULT_TIMELINE_LIMIT = 50;
const MAX_TIMELINE_LIMIT = 500;
const MAX_TRANSCRIBE_BYTES = 16 * 1024 * 1024;

/** The wire `lastUsage` as the plugin summary's `usage`. */
function usageView(u: Obj | null): PluginAgentSummary["usage"] {
  if (!u) return null;
  const pick: Array<[string, string]> = [
    ["inputTokens", "inputTokens"],
    ["cachedInputTokens", "cachedInputTokens"],
    ["outputTokens", "outputTokens"],
    ["totalCostUsd", "costUsd"],
    ["contextWindowUsedTokens", "contextWindowUsedTokens"],
    ["contextWindowMaxTokens", "contextWindowMaxTokens"],
  ];
  const out: Obj = {};
  for (const [from, to] of pick) if (num(u[from]) !== undefined) out[to] = u[from];
  return out as PluginAgentSummary["usage"];
}

/** A wire agent snapshot as the plugin API's summary. */
export function summaryFromSnapshot(s: Obj): PluginAgentSummary {
  const runtime = obj(s.runtimeInfo);
  const title = str(s.title);
  const status = str(s.status) ?? "idle";
  const requiresAttention = s.requiresAttention === true;
  const pending = Array.isArray(s.pendingPermissions) ? s.pendingPermissions.length : 0;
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
    labels: { ...(obj(s.labels) as Record<string, string>) },
    prUrl: null,
    usage: usageView(s.lastUsage ? obj(s.lastUsage) : null),
    requiresAttention,
    attentionReason: requiresAttention ? (str(s.attentionReason) ?? null) : null,
    pendingPermissions: pending,
    lastError: status === "error" ? str(s.lastError) : null,
  } as PluginAgentSummary;
}

/** The session messages in a dispatch reply. */
function messages(reply: unknown): Obj[] {
  const frames = obj(reply).frames;
  return Array.isArray(frames) ? frames.map((f) => obj(obj(f).message)) : [];
}

function payloadOf(reply: unknown, type: string): Obj {
  const found = messages(reply).find((m) => m.type === type);
  if (!found) throw new PluginServiceError("internal", `The front sent no ${type}`);
  const payload = obj(found.payload);
  const error = str(payload.error);
  if (error)
    throw new PluginServiceError(/not found/i.test(error) ? "not_found" : "internal", error);
  return payload;
}

function statusPayload(reply: unknown): Obj {
  const status = messages(reply).find((m) => m.type === "status");
  const payload = obj(status?.payload);
  if (payload.status === "agent_created") return payload;
  throw new PluginServiceError("internal", str(payload.error) ?? "Agent creation failed");
}

/** A wire timeline entry as the row `projectTimelineRow` takes. */
function wireRow(e: unknown) {
  const r = obj(e);
  const turnId = str(r.turnId);
  const row = {
    seq: Number(r.seqStart),
    timestamp: String(r.timestamp),
    item: r.item as AgentTimelineItem,
  };
  return turnId ? Object.assign(row, { turnId }) : row;
}

export function createFrontAgentBridge(link: FrontLink): PluginAgentBridge {
  const dispatch = (type: string, fields: Obj) =>
    link.call("agents.dispatch", { message: { type, requestId: randomUUID(), ...fields } });
  const fetchSnapshot = async (agentId: string): Promise<Obj | null> => {
    const payload = payloadOf(
      await dispatch("fetch_agent_request", { agentId }),
      "fetch_agent_response",
    );
    return payload.agent ? obj(payload.agent) : null;
  };
  const requireSnapshot = async (agentId: string): Promise<Obj> => {
    const s = await fetchSnapshot(agentId).catch(() => null);
    if (!s || s.archivedAt) throw new PluginServiceError("not_found", `No agent ${agentId}`);
    return s;
  };
  const listSnapshots = async (): Promise<Obj[]> => {
    const payload = payloadOf(await dispatch("fetch_agents_request", {}), "fetch_agents_response");
    const entries = Array.isArray(payload.entries) ? payload.entries : [];
    return entries.map((e) => obj(obj(e).agent)).filter((a) => !a.archivedAt);
  };
  let watching = false;
  const watch = (listener: (message: Obj) => void) => {
    if (!watching) {
      watching = true;
      void link.call("agents.watch").catch(() => {
        watching = false;
      });
    }
    return link.on("agents.frame", (params) => listener(obj(obj(params.frame).message)));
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
                item: event.item as AgentTimelineItem,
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
      const images = (attachments ?? [])
        .filter((a) => a.mime.startsWith("image/"))
        .map((a) => ({ data: a.data, mimeType: a.mime }));
      const inlined = (attachments ?? [])
        .filter((a) => !a.mime.startsWith("image/"))
        .map(
          (a) =>
            `Attached file ${a.name} (${a.mime}):\n\n${Buffer.from(a.data, "base64").toString("utf8")}`,
        );
      const payload = payloadOf(
        await dispatch("send_agent_message_request", {
          agentId,
          text: [text, ...inlined].join("\n\n"),
          ...(images.length ? { images } : {}),
          ...(onBehalfOf ? { onBehalfOf } : {}),
        }),
        "send_agent_message_response",
      );
      if (payload.accepted === false)
        throw new PluginServiceError("internal", "Message not accepted");
    },
    getTimeline: async (agentId, options): Promise<PluginTimelinePage> => {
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
      const window = obj(p.window);
      const epoch = String(p.epoch);
      const maxSeq = Number(window.maxSeq ?? 0);
      const reset = cursor
        ? p.reset === true || p.staleCursor === true || cursor.epoch !== epoch
        : false;
      const last = rows.length ? rows[rows.length - 1]!.seq : (cursor?.seq ?? maxSeq);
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
      const ids = (await link.call("agents.providers")) as string[];
      return ids.map((id) => ({ id, label: id, available: true }));
    },
    create: async (input, owner) => {
      const workspace = obj(await link.call("workspaces.snapshot"));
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
      if (!messages(reply).some((m) => m.type === "agent_archived"))
        payloadOf(reply, "archive_agent_response");
    },
    listPermissions: async (agentId) => {
      const snapshots = agentId ? [await requireSnapshot(agentId)] : await listSnapshots();
      return snapshots.flatMap((s) =>
        (Array.isArray(s.pendingPermissions) ? s.pendingPermissions : []).map((r) =>
          projectPermissionRequest(String(s.id), r as AgentPermissionRequest),
        ),
      );
    },
    subscribePermissions: (onRequest, onResolved) =>
      watch((message) => {
        const payload = obj(message.payload);
        if (message.type === "agent_permission_request") {
          onRequest({
            ...projectPermissionRequest(
              String(payload.agentId),
              payload.request as AgentPermissionRequest,
            ),
            requestedAt: new Date().toISOString(),
          } as PluginPermissionRequest);
        } else if (message.type === "agent_permission_resolved") {
          onResolved({
            agentId: String(payload.agentId),
            requestId: String(payload.requestId),
            behavior: obj(payload.resolution).behavior as "allow" | "deny",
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

export function createFrontWorkspacesBridge(link: FrontLink): PluginWorkspacesBridge {
  const snapshot = async () => {
    const s = obj(await link.call("workspaces.snapshot"));
    return {
      projects: (Array.isArray(s.projects) ? s.projects : []).map(obj),
      workspaces: (Array.isArray(s.workspaces) ? s.workspaces : []).map(obj),
    };
  };
  const projectView = (p: Obj): PluginProject => ({
    id: String(p.projectId),
    name: String(p.customName ?? p.displayName),
    rootPath: String(p.rootPath),
  });
  const workspaceView = (w: Obj): PluginWorkspace =>
    ({
      id: String(w.workspaceId),
      projectId: String(w.projectId),
      title: String(w.title ?? w.displayName),
      cwd: String(w.cwd),
      branch: str(w.branch),
      kind: w.kind,
    }) as PluginWorkspace;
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

export function createFrontProvidersBridge(link: FrontLink): PluginProvidersBridge {
  return {
    register: async (input) => {
      await link.call("providers.register", input);
    },
    unregister: async (input) => {
      await link.call("providers.unregister", input);
    },
    registerEnvironment: async (input) => {
      await link.call("environment.register", input);
    },
    unregisterEnvironment: async (input) => {
      await link.call("environment.unregister", input);
    },
  };
}

export function createFrontTodosBridge(link: FrontLink): PluginTodosBridge {
  const call = (method: string, ...args: unknown[]) => link.call("todos.call", { method, args });
  let watching = false;
  return {
    list: async (projectId, filter) => (await call("list", projectId, filter)) as PluginTodo[],
    get: async (projectId, todoId) => (await call("get", projectId, todoId)) as PluginTodoDetail,
    subscribe: (listener) => {
      if (!watching) {
        watching = true;
        void link.call("todos.watch").catch(() => {
          watching = false;
        });
      }
      return link.on("todos.change", (params) => listener(params as unknown as PluginTodoChange));
    },
    create: async (projectId, input) => (await call("create", projectId, input)) as PluginTodo,
    update: async (projectId, todoId, patch) =>
      (await call("update", projectId, todoId, patch)) as PluginTodo,
    setStatus: async (projectId, todoId, status, note) =>
      (await call("setStatus", projectId, todoId, status, note)) as PluginTodo,
    addNote: async (projectId, todoId, note) => {
      await call("addNote", projectId, todoId, note);
    },
  };
}

export function createFrontSpeechBridge(
  link: FrontLink,
  available: FrontAvailability["speech"],
): PluginSpeechBridge {
  return {
    available: () => ({ ...available }),
    transcribe: async (input) => {
      if (!available.stt)
        throw new PluginServiceError("not_active", "This host has no speech-to-text backend");
      const raw = Buffer.from("pcm16" in input ? input.pcm16 : input.audio, "base64");
      if (raw.length === 0) return { text: "" };
      if (raw.length > MAX_TRANSCRIBE_BYTES)
        throw new PluginServiceError("invalid_request", "audio is too long to transcribe");
      const { pcm16, sampleRate } =
        "pcm16" in input
          ? { pcm16: raw, sampleRate: input.sampleRate }
          : await decodeEncodedAudio(raw, input.mimeType);
      if (pcm16.length === 0) return { text: "" };
      return (await link.call("speech.transcribe", {
        pcm16: pcm16.toString("base64"),
        sampleRate,
        ...(input.language ? { language: input.language } : {}),
      })) as { text: string; language?: string };
    },
    synthesize: async (text) => {
      if (!available.tts)
        throw new PluginServiceError("not_active", "This host has no text-to-speech backend");
      return (await link.call("speech.synthesize", { text })) as { audio: string; format: string };
    },
  };
}

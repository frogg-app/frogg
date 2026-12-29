// Loads, activates and deactivates one daemon-side plugin with an error boundary, and builds
// its capability-gated `ctx`. Plugins run in-process: gating limits the API surface, it is not
// a sandbox (see docs/plans/plugins.md).
import path from "node:path";
import { pathToFileURL } from "node:url";
import { promises as fs } from "node:fs";
import type pino from "pino";
import type {
  PluginAgentEvent,
  PluginAgentSummary,
  PluginAttachment,
  PluginAttentionEvent,
  PluginCapabilityName,
  PluginContext,
  PluginDisposable,
  PluginModule,
  PluginMessageView,
  PluginNotice,
  PluginNotifyLevel,
  PluginRpcContext,
  PluginRpcHandler,
  PluginSpeechAvailability,
  PluginSynthesis,
  PluginTranscribeInput,
  PluginTranscription,
  PluginCreateAgentInput,
  PluginDiffStat,
  PluginPermissionDecision,
  PluginPermissionRequest,
  PluginPermissionResolved,
  PluginProject,
  PluginProviderDefinition,
  PluginProviderInfo,
  PluginTimelinePage,
  PluginTodo,
  PluginTodoChange,
  PluginTodoDetail,
  PluginTodoInput,
  PluginWorkspace,
} from "@frogg/protocol/plugins/api-v1";
import { MessageOnBehalfOfSchema, type MessageOnBehalfOf } from "@frogg/protocol/messages";
import {
  SUPPORTED_PLUGIN_API_VERSIONS,
  isPluginCapability,
  type PluginManifest,
  type PluginNoticeEntry,
} from "@frogg/protocol/plugins/manifest";
import { isSupportedEncodedMime, SUPPORTED_ENCODED_MIME } from "./encoded-audio.js";
import { PluginServiceError } from "./errors.js";
import type { PluginLogLevel } from "./plugin-logs.js";
import type { PluginSettingsFile } from "./settings-store.js";
import {
  buildAgentsV2,
  buildHostInfo,
  buildPermissionsV2,
  buildProvidersV2,
  buildTodosV2,
  buildWorkspacesV2,
  gate,
  type RuntimeV2Deps,
} from "./runtime-v2.js";

/** A plugin's `view` as the relayed sender; the plugin's identity comes from its manifest. */
function pluginSender(
  manifest: { id: string; name: string },
  view: PluginMessageView,
): MessageOnBehalfOf {
  const parsed = MessageOnBehalfOfSchema.safeParse({
    source: "plugin",
    plugin: {
      id: manifest.id,
      name: manifest.name.slice(0, 80),
      ...(view.icon ? { icon: view.icon } : {}),
    },
    externalId: view.from?.id ?? "self",
    displayName: view.from?.name ?? manifest.name.slice(0, 80),
    items: view.items,
  });
  if (!parsed.success || !parsed.data.items?.length)
    throw new PluginServiceError("invalid_request", "view is not valid");
  return parsed.data;
}

export interface PluginAgentBridge {
  list(): Promise<PluginAgentSummary[]>;
  get(agentId: string): Promise<PluginAgentSummary | null>;
  subscribe(listener: (event: PluginAgentEvent) => void): () => void;
  sendMessage(
    agentId: string,
    text: string,
    attachments?: PluginAttachment[],
    onBehalfOf?: MessageOnBehalfOf,
  ): Promise<void>;
  getTimeline(
    agentId: string,
    options?: { cursor?: string | null; limit?: number },
  ): Promise<PluginTimelinePage>;
  getLastAssistantMessage(agentId: string): Promise<string | null>;
  getDiffStat(agentId: string): Promise<PluginDiffStat | null>;
  listProviders(): Promise<PluginProviderInfo[]>;
  /** `owner` is stamped as the reserved `frogg.createdBy` label, e.g. `plugin:<id>`. */
  create(input: PluginCreateAgentInput, owner: string): Promise<PluginAgentSummary>;
  cancel(agentId: string): Promise<void>;
  archive(agentId: string): Promise<void>;
  listPermissions(agentId?: string): Promise<PluginPermissionRequest[]>;
  subscribePermissions(
    onRequest: (request: PluginPermissionRequest) => void,
    onResolved: (resolved: PluginPermissionResolved) => void,
  ): () => void;
  respondToPermission(
    agentId: string,
    requestId: string,
    decision: PluginPermissionDecision,
    message?: string,
  ): Promise<void>;
}

export interface PluginWorkspacesBridge {
  listProjects(): Promise<PluginProject[]>;
  list(projectId?: string): Promise<PluginWorkspace[]>;
  get(workspaceId: string): Promise<PluginWorkspace | null>;
}

export interface PluginTodosBridge {
  list(projectId: string, filter?: { status?: string[] }): Promise<PluginTodo[]>;
  get(projectId: string, todoId: string): Promise<PluginTodoDetail>;
  subscribe(listener: (change: PluginTodoChange) => void): () => void;
  create(projectId: string, input: PluginTodoInput): Promise<PluginTodo>;
  update(projectId: string, todoId: string, patch: Partial<PluginTodoInput>): Promise<PluginTodo>;
  setStatus(projectId: string, todoId: string, status: string, note?: string): Promise<PluginTodo>;
  addNote(projectId: string, todoId: string, note: string): Promise<void>;
}

/** `token` names one registration, so a late unregister can't drop its replacement. */
export interface PluginProvidersBridge {
  register(input: {
    pluginId: string;
    pluginName: string;
    token: string;
    provider: PluginProviderDefinition;
  }): Promise<void>;
  unregister(input: { pluginId: string; token: string }): Promise<void>;
  registerEnvironment(input: {
    pluginId: string;
    token: string;
    env: Record<string, string>;
  }): Promise<void>;
  unregisterEnvironment(input: { pluginId: string; token: string }): Promise<void>;
}

/** One audited plugin action: who (the external identity the plugin names) did what to what. */
export interface PluginAuditEntry {
  at: string;
  pluginId: string;
  actor: string;
  op: string;
  target: string;
}

/** Host services and policy shared by every plugin runtime on this daemon. */
export interface PluginHostServices {
  version: string;
  features: readonly string[];
  workspaces?: PluginWorkspacesBridge | null;
  todos?: PluginTodosBridge | null;
  providers?: PluginProvidersBridge | null;
  subscribeAttention?: ((listener: (event: PluginAttentionEvent) => void) => () => void) | null;
  audit?: (entry: PluginAuditEntry) => void;
}

export interface PluginSpeechBridge {
  available(): PluginSpeechAvailability;
  transcribe(input: PluginTranscribeInput): Promise<PluginTranscription>;
  synthesize(text: string, options?: { speed?: number }): Promise<PluginSynthesis>;
}

export interface PluginRuntimeHooks {
  notify(pluginId: string, message: string, level: PluginNotifyLevel): void;
  emitEvent(pluginId: string, event: string, data: unknown): void;
  badgesChanged(pluginId: string): void;
  refreshPanel(pluginId: string, panelId: string): void;
}

export interface PluginRuntimeOptions {
  manifest: PluginManifest;
  rootDir: string;
  dataDir: string;
  dev: boolean;
  granted: readonly string[];
  settings: PluginSettingsFile;
  agents: PluginAgentBridge | null;
  speech?: PluginSpeechBridge | null;
  host?: PluginHostServices | null;
  /** Whether the owner has enabled remote control for this plugin; read on every gated call. */
  remoteControl?: () => boolean;
  hooks: PluginRuntimeHooks;
  logger: pino.Logger;
  /** Receives every line the plugin logs, and host lines about it, for its Logs tab. */
  onLog?: (level: PluginLogLevel, message: string, detail?: unknown) => void;
  activateTimeoutMs?: number;
  rpcTimeoutMs?: number;
}

let importNonce = 0;
const MAX_EVENT_BYTES = 256 * 1024;
const MAX_SYNTHESIZE_CHARS = 4000;
const MAX_NOTICES = 5;

/** Bounded copy of what a plugin passed to `setNotice`. Kept in step with engine/prelude.js. */
function cleanNotice(id: string, n: PluginNotice): PluginNoticeEntry {
  const actions = Array.isArray(n.actions) ? n.actions : [];
  return {
    id,
    title: String(n.title ?? "").slice(0, 120),
    ...(n.detail ? { detail: String(n.detail).slice(0, 500) } : {}),
    level: String(n.level ?? "info"),
    actions: actions.slice(0, 2).map((a) => {
      const action: PluginNoticeEntry["actions"][number] = {
        label: String(a.label).slice(0, 40),
        method: String(a.method).slice(0, 128),
      };
      if (a.params) action.params = a.params;
      return action;
    }),
  };
}

function withTimeout<T>(promise: Promise<T>, ms: number, what: string): Promise<T> {
  let timer: NodeJS.Timeout | undefined;
  return Promise.race([
    promise,
    new Promise<never>((_, reject) => {
      timer = setTimeout(
        () => reject(new PluginServiceError("timeout", `${what} timed out after ${ms}ms`)),
        ms,
      );
      timer.unref?.();
    }),
  ]).finally(() => clearTimeout(timer));
}

function disposable(fn: () => void): PluginDisposable {
  let done = false;
  return {
    dispose: () => {
      if (!done) {
        done = true;
        fn();
      }
    },
  };
}

export class PluginRuntime {
  readonly id: string;
  private readonly rpc = new Map<string, PluginRpcHandler>();
  private readonly badges = new Map<string, string>();
  private readonly notices = new Map<string, PluginNoticeEntry>();
  private readonly cleanups = new Set<() => void>();
  private module: PluginModule | null = null;
  private abort = new AbortController();
  status: "inactive" | "active" | "error" = "inactive";
  error: string | null = null;

  constructor(private readonly opts: PluginRuntimeOptions) {
    this.id = opts.manifest.id;
  }

  get noticeList(): PluginNoticeEntry[] {
    return [...this.notices.values()];
  }

  get badgeMap(): Record<string, string> {
    return Object.fromEntries(this.badges);
  }

  private has(cap: PluginCapabilityName): boolean {
    return this.opts.granted.includes(cap);
  }

  private track(fn: () => void): PluginDisposable {
    const d = disposable(() => {
      this.cleanups.delete(fn);
      fn();
    });
    this.cleanups.add(fn);
    return d;
  }

  private warn(err: unknown, message: string, level: PluginLogLevel = "warn"): void {
    this.opts.logger.warn({ err, pluginId: this.id }, message);
    this.opts.onLog?.(level, message, err);
  }

  private guard<A extends unknown[]>(what: string, fn: (...args: A) => void): (...args: A) => void {
    return (...args: A) => {
      try {
        fn(...args);
      } catch (err) {
        this.warn(err, `plugin ${what} listener threw`);
      }
    };
  }

  buildContext(): PluginContext {
    const { manifest, logger, hooks } = this.opts;
    const log = logger.child({ pluginId: manifest.id });
    const line =
      (level: PluginLogLevel): PluginContext["log"][PluginLogLevel] =>
      (m, d) => {
        log[level](d ?? {}, m);
        this.opts.onLog?.(level, m, d);
      };
    const v2 = manifest.apiVersion >= 2;
    const ctx: Partial<PluginContext> = {
      apiVersion: v2 ? 2 : 1,
      signal: this.abort.signal,
      log: {
        debug: line("debug"),
        info: line("info"),
        warn: line("warn"),
        error: line("error"),
      },
      plugin: {
        id: manifest.id,
        version: manifest.version,
        dataDir: this.opts.dataDir,
        dev: this.opts.dev,
        capabilities: this.opts.granted.filter(isPluginCapability),
      },
    };
    if (this.has("settings.store")) {
      const s = this.opts.settings;
      ctx.settings = {
        get: async <T>(key: string) => (await s.get(key)) as T | undefined,
        set: (key, value) => s.setMany({ [key]: value ?? null }),
        delete: (key) => s.setMany({ [key]: null }),
        all: () => s.all(),
        onChange: (listener) => this.track(s.onChange(this.guard("settings", listener))),
      };
    }
    const agents = this.opts.agents;
    if (agents && (this.has("agent.read") || this.has("agent.write") || this.has("agent.manage"))) {
      const denied = (cap: string) => () =>
        Promise.reject(new PluginServiceError("forbidden", `capability ${cap} not granted`));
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
              const shown = v2 && options?.view ? pluginSender(manifest, options.view) : null;
              await (shown
                ? agents.sendMessage(id, text, attachments, shown)
                : agents.sendMessage(id, text, attachments));
              if (v2) {
                const actor =
                  typeof options?.actor === "string" && options.actor.trim()
                    ? options.actor.trim().slice(0, 200)
                    : `plugin:${manifest.id}`;
                this.audit({ actor, op: "agents.send_message", target: id });
              }
            }
          : denied("agent.write"),
      } as PluginContext["agents"];
    }
    if (v2) this.addV2(ctx);
    if (this.has("rpc")) {
      ctx.rpc = {
        handle: (method, handler) => {
          if (typeof method !== "string" || !method || typeof handler !== "function") {
            throw new PluginServiceError(
              "invalid_request",
              "rpc.handle(method, handler) requires a method name and function",
            );
          }
          this.rpc.set(method, handler);
          return this.track(() => {
            if (this.rpc.get(method) === handler) this.rpc.delete(method);
          });
        },
      };
      ctx.events = {
        emit: (event, data) => {
          if (typeof event !== "string" || !event || event.length > 128) {
            throw new PluginServiceError("invalid_request", "events.emit(event) needs a name");
          }
          let json: unknown;
          try {
            json = data === undefined ? null : JSON.parse(JSON.stringify(data));
          } catch {
            throw new PluginServiceError("invalid_request", "event data must be JSON");
          }
          if (JSON.stringify(json).length > MAX_EVENT_BYTES) {
            throw new PluginServiceError("invalid_request", "event data is too large");
          }
          hooks.emitEvent(manifest.id, event, json);
        },
      };
    }
    if (this.has("speech")) {
      const speech = this.opts.speech ?? null;
      const unavailable = () =>
        Promise.reject(new PluginServiceError("not_active", "This host has no speech backend"));
      ctx.speech = {
        available: async () => speech?.available() ?? { stt: false, tts: false },
        transcribe: (input) => {
          if (!speech) return unavailable();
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
            typeof (input as { audio?: unknown }).audio === "string" &&
            typeof (input as { mimeType?: unknown }).mimeType === "string" &&
            isSupportedEncodedMime((input as { mimeType: string }).mimeType);
          if (!pcmOk && !encodedOk) {
            return Promise.reject(
              new PluginServiceError(
                "invalid_request",
                "transcribe needs { pcm16, sampleRate } (base64 PCM16, rate 8000..96000) or " +
                  `{ audio, mimeType } (base64; mimeType one of ${SUPPORTED_ENCODED_MIME.join(", ")})`,
              ),
            );
          }
          return speech.transcribe(input);
        },
        synthesize: (text, options) => {
          if (!speech) return unavailable();
          if (typeof text !== "string" || !text.trim()) {
            return Promise.reject(new PluginServiceError("invalid_request", "text is required"));
          }
          return speech.synthesize(text.slice(0, MAX_SYNTHESIZE_CHARS), options);
        },
      };
    }
    if (this.has("ui.contribute")) {
      ctx.ui = {
        setBadge: (id, text) => {
          if (text === null || text === "") this.badges.delete(id);
          else this.badges.set(id, String(text).slice(0, 32));
          hooks.badgesChanged(manifest.id);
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
          hooks.badgesChanged(manifest.id);
        },
        notify: (message, level = "info") =>
          hooks.notify(manifest.id, String(message).slice(0, 500), level),
        refreshPanel: (panelId) => hooks.refreshPanel(manifest.id, panelId),
      };
    }
    return ctx as PluginContext;
  }

  private audit(entry: Omit<PluginAuditEntry, "pluginId" | "at">): void {
    const full = { at: new Date().toISOString(), pluginId: this.id, ...entry };
    this.opts.logger.info({ audit: full }, "plugin action");
    this.opts.host?.audit?.(full);
  }

  private readonly remoteControlListeners = new Set<(enabled: boolean) => void>();

  /** Called by the service after the owner toggles remote control for this plugin. */
  remoteControlChanged(enabled: boolean): void {
    for (const listener of this.remoteControlListeners) listener(enabled);
  }

  private v2Gate() {
    return {
      pluginId: this.id,
      has: (cap: PluginCapabilityName) => this.has(cap),
      remoteControl: () => this.opts.remoteControl?.() === true,
    };
  }

  private addV2(ctx: Partial<PluginContext>): void {
    const host = this.opts.host ?? null;
    const deps: RuntimeV2Deps = {
      pluginId: this.id,
      pluginName: this.opts.manifest.name,
      has: (cap) => this.has(cap),
      remoteControl: () => this.opts.remoteControl?.() === true,
      onRemoteControlChange: (listener) => {
        this.remoteControlListeners.add(listener);
        return () => this.remoteControlListeners.delete(listener);
      },
      track: (fn) => this.track(fn),
      guard: (what, fn) => this.guard(what, fn),
      audit: (entry) => this.audit(entry),
      host: {
        version: host?.version ?? "unknown",
        apiVersions: SUPPORTED_PLUGIN_API_VERSIONS,
        features: host?.features ?? [],
      },
      agents: this.opts.agents,
      subscribeAttention: host?.subscribeAttention ?? null,
      workspaces: host?.workspaces ?? null,
      todos: host?.todos ?? null,
      providers: host?.providers ?? null,
    };
    ctx.host = buildHostInfo(deps);
    if (ctx.agents) Object.assign(ctx.agents, buildAgentsV2(deps));
    if (this.has("agent.permissions")) ctx.permissions = buildPermissionsV2(deps);
    if (deps.providers && this.has("process.spawn"))
      ctx.providers = buildProvidersV2(deps, deps.providers, this.abort.signal);
    if (this.has("workspaces.read")) ctx.workspaces = buildWorkspacesV2(deps);
    if (this.has("todos.read") || this.has("todos.write")) ctx.todos = buildTodosV2(deps);
  }

  async activate(): Promise<void> {
    const entry = this.opts.manifest.entry?.daemon;
    if (!entry) {
      this.status = "inactive";
      return;
    }
    const file = path.resolve(this.opts.rootDir, entry);
    if (!file.startsWith(path.resolve(this.opts.rootDir) + path.sep)) {
      throw new PluginServiceError("invalid_request", "entry.daemon escapes the plugin directory");
    }
    try {
      await fs.mkdir(this.opts.dataDir, { recursive: true });
      // A fresh query string defeats the ESM cache so dev reloads pick up rebuilt code.
      const url = `${pathToFileURL(file).href}?v=${++importNonce}`;
      const mod =
        (await withTimeout(
          import(url) as Promise<PluginModule>,
          this.opts.activateTimeoutMs ?? 15_000,
          "import",
        )) ?? {};
      const activate = typeof mod.default === "function" ? mod.default : mod.activate;
      if (typeof activate !== "function")
        throw new Error("entry module must export activate(ctx) as default or named export");
      this.module = mod;
      await withTimeout(
        Promise.resolve().then(() => activate(this.buildContext())),
        this.opts.activateTimeoutMs ?? 15_000,
        "activate",
      );
      this.status = "active";
      this.error = null;
    } catch (err) {
      this.status = "error";
      this.error = err instanceof Error ? err.message : String(err);
      this.warn(err, "plugin failed to activate", "error");
      await this.deactivate().catch(() => undefined);
      this.status = "error";
    }
  }

  async deactivate(): Promise<void> {
    const mod = this.module;
    this.module = null;
    this.abort.abort();
    try {
      if (mod && typeof mod.deactivate === "function") {
        await withTimeout(
          Promise.resolve().then(() => mod.deactivate!()),
          5_000,
          "deactivate",
        );
      }
    } catch (err) {
      this.warn(err, "plugin deactivate failed");
    } finally {
      for (const fn of Array.from(this.cleanups)) {
        try {
          fn();
        } catch {
          // ignore
        }
      }
      this.cleanups.clear();
      this.rpc.clear();
      this.badges.clear();
      this.notices.clear();
      this.abort = new AbortController();
      if (this.status === "active") this.status = "inactive";
    }
  }

  async call(method: string, params: unknown, context: PluginRpcContext): Promise<unknown> {
    if (this.status !== "active")
      throw new PluginServiceError("not_active", `Plugin ${this.id} is not active`);
    const handler = this.rpc.get(method);
    if (!handler)
      throw new PluginServiceError("not_found", `Plugin ${this.id} has no RPC method ${method}`);
    let result: unknown;
    try {
      result = await withTimeout(
        Promise.resolve().then(() => handler(params, context)),
        this.opts.rpcTimeoutMs ?? 30_000,
        `${this.id} ${method}`,
      );
    } catch (err) {
      if (err instanceof PluginServiceError && err.code === "timeout") throw err;
      throw new PluginServiceError(
        "plugin_error",
        err instanceof Error ? err.message : String(err),
      );
    }
    // Results cross the wire as JSON; drop anything that is not.
    try {
      return result === undefined ? undefined : (JSON.parse(JSON.stringify(result)) as unknown);
    } catch {
      throw new PluginServiceError(
        "plugin_error",
        `${method} returned a value that is not JSON-serializable`,
      );
    }
  }
}

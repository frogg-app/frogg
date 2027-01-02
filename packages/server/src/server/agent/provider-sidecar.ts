/**
 * Provider sidecar for the Rust daemon (docs/plans/rust-daemon-full-port.md, phase 4).
 *
 * With `FROGG_RS_NATIVE_AGENTS` the Rust front owns agent lifecycle, but the Claude
 * provider stays JavaScript: it wraps the Agent SDK. This process hosts one TS
 * `AgentClient` (`node provider-sidecar.js claude`) and serves its sessions over
 * JSON-RPC 2.0, one object per line on stdio. The Rust side is
 * `apps/daemon-rs/src/agents/sidecar.rs`.
 *
 * Requests (all keyed by `agentId`):
 *   session.open    { agentId, config, handle?, accountId?, skills?, env?, internal? } -> { persistence }
 *   session.configure { agentId, changes }                    -> { notice }
 *   session.turn    { agentId, prompt }                       -> { turnId }
 *   session.permission { agentId, requestId, response }      -> {}
 *   session.interrupt  { agentId }                            -> {}
 *   session.persistence { agentId }                           -> { persistence }
 *   session.rewind  { ...session.open, messageId, mode }      -> { persistence }
 *   commands.list   { ...session.open }                       -> { commands }
 *   session.close   { agentId }                               -> {}
 *   history.load    { handle }                                -> { items }
 * Notifications from the sidecar:
 *   session.event   { agentId, event }   every AgentStreamEvent of the session, and
 *                                        { type: "background_tasks", count, since }
 */
import type { SkillLaunchPolicy } from "../skills/catalog.js";
import { createInterface } from "node:readline";
import pino, { type Logger } from "pino";

import type {
  AgentPromptContentBlock,
  AgentPromptInput,
  AgentClient,
  AgentPermissionResponse,
  AgentPersistenceHandle,
  AgentProviderNotice,
  AgentSession,
  AgentSessionConfig,
} from "./agent-sdk-types.js";
import { ClaudeAgentClient } from "./providers/claude/agent.js";
import { claudeModelSupportsFastMode } from "./providers/claude/feature-definitions.js";
import { hasClaudeModelCatalog } from "./providers/claude/model-catalog.js";
import { buildProviderRegistry } from "./provider-registry.js";
import { ProviderOverrideSchema, type ProviderOverride } from "./provider-launch-config.js";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { invokeRewindCapability, type RewindMode } from "./rewind/rewind.js";
import { ProviderAccountStore } from "../provider-accounts/provider-account-store.js";
import { resolveFroggHome } from "../frogg-home.js";
import { resolveAgentProviderAccountEnv } from "../provider-accounts/provider-account-env.js";

type Params = Record<string, unknown>;

interface OpenSession {
  session: AgentSession;
  unsubscribe: () => void;
  /** The running turn, for steering into it. */
  turnId?: string;
  /** The settings the daemon last asked for, to tell what changed since. */
  requested: ConfigChanges;
  /** The settings it was launched with that only a new launch can change (`launchSettings`). */
  launchedWith: string;
  /** Settles when the latest settings change has been applied; changes run one at a time. */
  configuring: Promise<unknown>;
  /** Opened only to rewind: closed again afterwards unless a turn has taken it over. */
  temporary: boolean;
}

/** Settings a live session can change; an absent field is left alone, null is the default. */
interface ConfigChanges {
  model?: string | null;
  modeId?: string | null;
  thinkingOptionId?: string | null;
  featureValues?: Record<string, unknown>;
}

function requestedConfig(config: AgentSessionConfig): ConfigChanges {
  return {
    model: config.model ?? null,
    modeId: config.modeId ?? null,
    thinkingOptionId: config.thinkingOptionId ?? null,
    featureValues: { ...config.featureValues },
  };
}

/** Read only when Claude starts: a session open with others is resumed to take them up. */
function launchSettings(config: AgentSessionConfig): string {
  return JSON.stringify([
    config.systemPrompt ?? null,
    config.daemonAppendSystemPrompt ?? null,
    config.mcpServers ?? null,
    compactWindow(config.providerOptions) ?? null,
  ]);
}

/** `settings.autoCompactWindow` in Claude's provider options: how full its context may get. */
function compactWindow(providerOptions: unknown): unknown {
  const { settings } = (providerOptions ?? {}) as { settings?: unknown };
  return settings && typeof settings === "object"
    ? (settings as { autoCompactWindow?: unknown }).autoCompactWindow
    : undefined;
}

/** Provider options without `settings.autoCompactWindow`. */
function withoutCompactWindow(providerOptions: unknown): unknown {
  if (compactWindow(providerOptions) === undefined) return providerOptions;
  const options = providerOptions as { settings: Record<string, unknown> };
  const { autoCompactWindow: _window, ...settings } = options.settings;
  return { ...options, settings };
}

/**
 * The daemon's config says all there is to say about these. What the handle remembers from an
 * earlier launch would bring back a prompt or server that was removed since.
 */
function withoutLaunchSettings(handle: AgentPersistenceHandle): AgentPersistenceHandle {
  if (!handle.metadata) return handle;
  const { systemPrompt: _prompt, mcpServers: _servers, ...metadata } = handle.metadata;
  if (metadata.providerOptions !== undefined) {
    metadata.providerOptions = withoutCompactWindow(metadata.providerOptions);
  }
  return { ...handle, metadata };
}

/** What of `wanted` the daemon has not asked this session for yet. */
function changedConfig(requested: ConfigChanges, wanted: ConfigChanges): ConfigChanges {
  const changes: ConfigChanges = {};
  for (const key of ["model", "modeId", "thinkingOptionId"] as const) {
    if (wanted[key] !== requested[key]) changes[key] = wanted[key];
  }
  const features = Object.entries(wanted.featureValues ?? {}).filter(
    ([id, value]) => JSON.stringify(value) !== JSON.stringify(requested.featureValues?.[id]),
  );
  if (features.length > 0) changes.featureValues = Object.fromEntries(features);
  return changes;
}

/**
 * Applies settings to a live session: the model first, since a thinking option only means
 * anything against the model that offers it, and features last (`applyBundle` in
 * agent-config-session.ts). Each one that succeeds is recorded in `requested`.
 */
async function applyConfig(
  { session, requested }: OpenSession,
  changes: ConfigChanges,
): Promise<AgentProviderNotice | null> {
  let notice: AgentProviderNotice | null = null;
  if (changes.model !== undefined) {
    await session.setModel?.(changes.model);
    requested.model = changes.model;
  }
  if (changes.modeId !== undefined) {
    const mode = changes.modeId ?? "default";
    // The session may have got there itself (approving a plan leaves plan mode).
    if ((await session.getCurrentMode()) !== mode) {
      notice = (await session.setMode(mode)) ?? null;
    }
    requested.modeId = changes.modeId;
  }
  if (changes.thinkingOptionId !== undefined) {
    const thinkingNotice = await session.setThinkingOption?.(changes.thinkingOptionId);
    notice ??= thinkingNotice ?? null;
    requested.thinkingOptionId = changes.thinkingOptionId;
  }
  const features = { ...changes.featureValues };
  if (changes.model !== undefined) {
    // A model without a feature switched it off; the daemon still has it on for this one.
    for (const { id, value } of session.features ?? []) {
      const asked = requested.featureValues?.[id];
      if (!(id in features) && asked !== undefined && asked !== value) features[id] = asked;
    }
  }
  for (const [featureId, value] of Object.entries(features)) {
    await session.setFeature?.(featureId, value);
    requested.featureValues = { ...requested.featureValues, [featureId]: value };
  }
  return notice;
}

/** Runs `change` once the session's earlier settings changes have settled. */
function configure<T>(open: OpenSession, change: () => Promise<T>): Promise<T> {
  const result = open.configuring.then(change);
  open.configuring = result.catch(() => undefined);
  return result;
}

/**
 * The client for `provider` as the daemon would build it: config.json
 * `agents.providers` applies, so a custom `extends: "claude"` provider gets its
 * command, env, models and disallowed tools.
 */
function createClient(provider: string, logger: Logger): AgentClient {
  const providerOverrides = readProviderOverrides(resolveFroggHome());
  if (provider === "claude" && !providerOverrides?.claude) {
    return new ClaudeAgentClient({ logger });
  }
  const registry = buildProviderRegistry(logger, providerOverrides ? { providerOverrides } : {});
  const definition = registry[provider];
  if (!definition) throw new Error(`The provider sidecar does not host ${provider}`);
  return definition.createClient(logger);
}

/** `agents.providers` from config.json, the entries that parse (as config.ts reads them). */
function readProviderOverrides(froggHome: string): Record<string, ProviderOverride> | undefined {
  let providers: unknown;
  try {
    const config = JSON.parse(readFileSync(join(froggHome, "config.json"), "utf8")) as {
      agents?: { providers?: unknown };
    };
    providers = config.agents?.providers;
  } catch {
    return undefined;
  }
  if (!providers || typeof providers !== "object") return undefined;
  const entries = Object.entries(providers).flatMap(([id, entry]) => {
    const parsed = ProviderOverrideSchema.safeParse(entry);
    return parsed.success ? [[id, parsed.data] as const] : [];
  });
  return entries.length > 0 ? Object.fromEntries(entries) : undefined;
}

/** The prompt as blocks when it carries images. */
function promptInput(params: Params): AgentPromptInput {
  const text = String(params.prompt ?? "");
  const images = Array.isArray(params.images) ? params.images : [];
  if (images.length === 0) return text;
  const blocks: AgentPromptContentBlock[] = text ? [{ type: "text", text }] : [];
  for (const image of images as Array<{ data?: unknown; mimeType?: unknown }>) {
    if (typeof image.data === "string" && typeof image.mimeType === "string") {
      blocks.push({ type: "image", data: image.data, mimeType: image.mimeType });
    }
  }
  return blocks;
}

async function hasHistory(session: AgentSession): Promise<boolean> {
  for await (const _event of session.streamHistory()) return true;
  return false;
}

export interface ProviderSidecarOptions {
  /** Test seams: the client to host, and the line streams (stdio by default). */
  client?: AgentClient;
  input?: NodeJS.ReadableStream;
  output?: (line: string) => void;
  onClose?: () => void;
}

export async function runProviderSidecar(
  provider: string,
  options: ProviderSidecarOptions = {},
): Promise<void> {
  // stdout carries the protocol; logs go to stderr.
  const logger = pino(
    { level: process.env.FROGG_SIDECAR_LOG_LEVEL ?? "warn" },
    pino.destination(2),
  );
  const client = options.client ?? createClient(provider, logger);
  const accounts = new ProviderAccountStore({ froggHome: resolveFroggHome() });
  const sessions = new Map<string, OpenSession>();
  /** Opens in progress; another open or a settings change that arrives meanwhile waits. */
  const opening = new Map<string, Promise<unknown>>();

  const write = (frame: Params) => {
    const line = `${JSON.stringify({ jsonrpc: "2.0", ...frame })}\n`;
    if (options.output) options.output(line);
    else process.stdout.write(line);
  };
  const notify = (method: string, params: Params) => write({ method, params });

  const accountEnv = (accountId: unknown): Record<string, string> | undefined => {
    let id: string | null | undefined;
    if (accountId === null) id = null;
    else if (typeof accountId === "string") id = accountId;
    const { env } = resolveAgentProviderAccountEnv(accounts, provider, id);
    return Object.keys(env).length > 0 ? env : undefined;
  };

  const requireSession = (params: Params): AgentSession => {
    const open = sessions.get(String(params.agentId));
    if (!open) throw new Error(`No open session for agent ${String(params.agentId)}`);
    return open.session;
  };

  const closeSession = async (agentId: string) => {
    const open = sessions.get(agentId);
    sessions.delete(agentId);
    if (open) {
      open.unsubscribe();
      await open.session.close();
    }
  };

  /** Claude ignores fast mode for a model it does not know to have it, and it learns that here. */
  const knowModels = async (settings: ConfigChanges) => {
    if (settings.featureValues?.fast_mode !== true || hasClaudeModelCatalog()) return;
    await client.fetchCatalog({ scope: "global", force: false }).catch((error: unknown) => {
      logger.warn({ err: error }, "Could not read the model list; fast mode may stay off");
    });
  };

  const openSession = async (params: Params, temporary: boolean) => {
    const agentId = String(params.agentId);
    const config = params.config as AgentSessionConfig;
    const launchedWith = launchSettings(config);
    let handle = params.handle as AgentPersistenceHandle | null | undefined;
    let existing = sessions.get(agentId);
    // Not under a rewind that is still using the session; the next turn sees to it.
    if (existing && !temporary && !existing.temporary && existing.launchedWith !== launchedWith) {
      // Its own handle is the newest, but without a stored one there is nothing to resume.
      if (handle) handle = existing.session.describePersistence() ?? handle;
      await closeSession(agentId).catch((error: unknown) => {
        logger.warn({ err: error, agentId }, "Could not close a session to change its settings");
      });
      existing = undefined;
    }
    if (existing) {
      // A rewind takes the session as it is.
      if (temporary) return { persistence: existing.session.describePersistence() };
      existing.temporary = false;
      // Never start a turn on settings the agent no longer has.
      await configure(existing, () =>
        applyConfig(existing, changedConfig(existing.requested, requestedConfig(config))),
      );
      return { persistence: existing.session.describePersistence() };
    }
    const requested = requestedConfig(config);
    await knowModels(requested);
    // The front's skill launch policy (skills/mod.rs), applied like Node's own launches.
    const launch = {
      agentId,
      env: {
        ...accountEnv(params.accountId),
        ...(params.env as Record<string, string> | undefined),
        FROGG_AGENT_ID: agentId,
        FROGG_AGENT_CWD: config.cwd,
      },
      ...(params.skills ? { skills: params.skills as SkillLaunchPolicy } : {}),
    };
    const session = handle
      ? await client.resumeSession(withoutLaunchSettings(handle), config, launch)
      : await client.createSession(
          config,
          launch,
          // One of the daemon's own runs (a title, a summary).
          params.internal === true ? { persistSession: false, tools: false } : undefined,
        );
    const open: OpenSession = {
      session,
      unsubscribe: () => undefined,
      requested,
      launchedWith,
      configuring: Promise.resolve(),
      temporary,
    };
    open.unsubscribe = session.subscribe((event) => {
      // Background sub-agents make the session open turns of its own; steer into those too.
      if (event.type === "turn_started" && event.turnId) open.turnId = event.turnId;
      notify("session.event", { agentId, event });
    });
    // For the daemon only, so not an event of the session: it keeps the agent working.
    session.watchBackgroundTasks?.((count, since) => {
      notify("session.event", { agentId, event: { type: "background_tasks", count, since } });
    });
    sessions.set(agentId, open);
    return { persistence: session.describePersistence() };
  };

  /** Opens the agent's session once any open in progress has settled, so it never has two. */
  const openInTurn = async (params: Params, temporary: boolean) => {
    const agentId = String(params.agentId);
    const earlier = opening.get(agentId);
    const opened = earlier
      ? earlier.catch(() => undefined).then(() => openSession(params, temporary))
      : openSession(params, temporary);
    opening.set(agentId, opened);
    try {
      return await opened;
    } finally {
      if (opening.get(agentId) === opened) opening.delete(agentId);
    }
  };

  const handlers: Record<string, (params: Params) => Promise<unknown>> = {
    "session.open": async (params) => await openInTurn(params, false),
    "session.configure": async (params) => {
      const agentId = String(params.agentId);
      await knowModels(params.changes as ConfigChanges);
      await opening.get(agentId)?.catch(() => undefined);
      const open = sessions.get(agentId);
      // Not open: `session.open` brings the stored settings.
      if (!open) return { notice: null };
      const changes = params.changes as ConfigChanges;
      return { notice: await configure(open, () => applyConfig(open, changes)) };
    },
    "session.turn": async (params) => {
      const session = requireSession(params);
      const started = await session.startTurn(promptInput(params));
      const open = sessions.get(String(params.agentId));
      if (open) open.turnId = started.turnId;
      return started;
    },
    "session.steer": async (params) => {
      const open = sessions.get(String(params.agentId));
      if (!open?.session.steerActiveTurn || !open.turnId) return { status: "unavailable" };
      return await open.session.steerActiveTurn(promptInput(params), {
        expectedTurnId: open.turnId,
        clearPendingPermissions: params.clearPermissions !== false,
        ...(typeof params.messageId === "string" ? { clientMessageId: params.messageId } : {}),
      });
    },
    "commands.list": async (params) => {
      const open = sessions.get(String(params.agentId ?? ""));
      if (open?.session.listCommands) return { commands: await open.session.listCommands() };
      const config = params.config as AgentSessionConfig;
      if (client.listCommands) return { commands: await client.listCommands(config) };
      // Claude lists them only in a session, so open one just to ask.
      const session = await client.createSession(
        config,
        {
          env: accountEnv(params.accountId),
          ...(params.skills ? { skills: params.skills as SkillLaunchPolicy } : {}),
        },
        { persistSession: false },
      );
      try {
        return { commands: (await session.listCommands?.()) ?? [] };
      } finally {
        await session.close().catch(() => undefined);
      }
    },
    "models.list": async (params) => {
      const cwd = typeof params.cwd === "string" ? params.cwd : undefined;
      const catalog = await client.fetchCatalog(
        cwd ? { scope: "workspace", cwd, force: false } : { scope: "global", force: false },
      );
      const fastModels = catalog.models
        .flatMap((model) => [model.id, ...(model.aliases ?? [])])
        .filter((id) => claudeModelSupportsFastMode(id));
      return { models: catalog.models, fastModels };
    },
    "session.permission": async (params) => {
      await requireSession(params).respondToPermission(
        String(params.requestId),
        params.response as AgentPermissionResponse,
      );
      return {};
    },
    "session.interrupt": async (params) => {
      await requireSession(params).interrupt();
      return {};
    },
    "session.persistence": async (params) => ({
      persistence: requireSession(params).describePersistence(),
    }),
    "session.rewind": async (params) => {
      // After a restart or an idle unload there is no session yet.
      await openInTurn(params, true);
      const agentId = String(params.agentId);
      const session = requireSession(params);
      try {
        await invokeRewindCapability(session, {
          messageId: String(params.messageId),
          mode: params.mode as RewindMode,
        });
        const persistence = session.describePersistence();
        // Rewound to its first message, the session has an id but no transcript to resume.
        const empty = params.mode !== "files" && !(await hasHistory(session));
        return { persistence: empty ? null : persistence };
      } finally {
        const open = sessions.get(agentId);
        if (open?.session === session && open.temporary) {
          await closeSession(agentId).catch(() => undefined);
        }
      }
    },
    "session.close": async (params) => {
      await closeSession(String(params.agentId));
      return {};
    },
    "history.load": async (params) => {
      const handle = params.handle as AgentPersistenceHandle;
      const session = await client.resumeSession(handle, undefined, {});
      const items: unknown[] = [];
      try {
        for await (const event of session.streamHistory()) {
          if (event.type === "timeline") items.push(event.item);
        }
      } finally {
        await session.close().catch(() => undefined);
      }
      return { items };
    },
  };

  const lines = createInterface({ input: options.input ?? process.stdin });
  lines.on("line", (line) => {
    let message: { id?: unknown; method?: string; params?: Params };
    try {
      message = JSON.parse(line);
    } catch {
      return;
    }
    const { id, method } = message;
    const handler = method ? handlers[method] : undefined;
    if (!handler) {
      if (id !== undefined) write({ id, error: { code: -32601, message: `Unknown ${method}` } });
      return;
    }
    handler(message.params ?? {}).then(
      (result) => {
        if (id !== undefined) write({ id, result: result ?? {} });
        return undefined;
      },
      (error: unknown) => {
        const text = error instanceof Error ? error.message : String(error);
        if (id !== undefined) write({ id, error: { code: -32000, message: text } });
      },
    );
  });
  lines.on("close", () => {
    void Promise.allSettled([...sessions.values()].map((open) => open.session.close())).then(() =>
      options.onClose ? options.onClose() : process.exit(0),
    );
  });
}

if (process.argv[1] && /provider-sidecar\.(js|ts)$/.test(process.argv[1])) {
  void runProviderSidecar(process.argv[2] ?? "claude");
}

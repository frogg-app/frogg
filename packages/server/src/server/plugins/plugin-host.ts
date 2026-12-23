// The plugin host process for the Rust daemon (FROGG_RS_NATIVE_PLUGINS). Rust spawns this with
// `node plugin-host.js` and talks newline-delimited JSON-RPC on stdio:
//   -> { id, method: "session", params: { clientId, message } }   a plugins.* request
//   <- { id, result: { messages: [...] } }                         the session's replies
//   -> { id, method: "stop" }                                      deactivate every plugin
//   -> { id, method: "sync", params: { pluginId? } }              re-read state.json (Rust wrote it)
//   -> { id, method: "maintenance" }                               preinstall + auto-update (unused by the Rust front)
//   <- { id, method: "plugins.claim", params: { pluginId } }      before a plugin starts: { run }
//   <- { method: "event", params: <plugins.changed|notify|event> } broadcast to every client
// Plugin code stays JavaScript; signing, tar, state and settings files are shared with the Rust
// port (apps/daemon-rs/src/plugins) and keep the same on-disk format.
import readline from "node:readline";
import type { Readable, Writable } from "node:stream";
import { pino, type Logger } from "pino";
import { brand } from "@frogg/branding";
import { isStableVersion } from "@frogg/protocol/release-version";
import { resolveDaemonVersion } from "../daemon-version.js";
import type { SessionInboundMessage, SessionOutboundMessage } from "../messages.js";
import { PluginsSession } from "../session/plugins/plugins-session.js";
import { PLUGIN_HOST_FEATURES } from "./host-features.js";
import { PluginService, type PluginServiceOptions } from "./plugin-service.js";
import { PluginServiceError } from "./errors.js";
import {
  createFrontAgentBridge,
  createFrontProvidersBridge,
  createFrontSpeechBridge,
  createFrontTodosBridge,
  createFrontWorkspacesBridge,
  type FrontAvailability,
  type FrontLink,
} from "./front-bridges.js";

export interface PluginHostOptions {
  input?: Readable;
  output?: Writable;
  logger?: Logger;
  froggHome?: string;
  /** Test hook: overrides for the service (official repo, fetch, policy). */
  service?: Partial<PluginServiceOptions>;
}

/** Newline JSON-RPC to the front: our calls, its replies and its notifications. */
function createFrontLink(write: (message: unknown) => void): {
  link: FrontLink;
  receive(frame: Record<string, unknown>): boolean;
} {
  const pending = new Map<string, { resolve(v: unknown): void; reject(e: unknown): void }>();
  const listeners = new Map<string, Set<(params: Record<string, unknown>) => void>>();
  let next = 0;
  const link: FrontLink = {
    call(method, params) {
      const id = `h${++next}`;
      write({ id, method, params: params ?? {} });
      return new Promise((resolve, reject) => pending.set(id, { resolve, reject }));
    },
    on(method, listener) {
      const set = listeners.get(method) ?? new Set();
      listeners.set(method, set);
      set.add(listener);
      return () => set.delete(listener);
    },
  };
  const settle = (frame: Record<string, unknown>) => {
    const waiter = pending.get(String(frame.id));
    if (!waiter) return;
    pending.delete(String(frame.id));
    const reply = (frame.result ?? {}) as {
      result?: unknown;
      error?: { code: string; message: string };
    };
    if (frame.error || reply.error) {
      const e = reply.error ?? {
        code: "internal",
        message: String((frame.error as { message?: unknown })?.message),
      };
      waiter.reject(new PluginServiceError(e.code as never, e.message));
    } else waiter.resolve(reply.result);
  };
  /** True when the frame was ours (a reply or a notification). */
  const receive = (frame: Record<string, unknown>): boolean => {
    if (frame.method === undefined && frame.id !== undefined) {
      settle(frame);
      return true;
    }
    if (frame.id !== undefined) return false;
    for (const l of listeners.get(String(frame.method)) ?? [])
      l((frame.params ?? {}) as Record<string, unknown>);
    return true;
  };
  return { link, receive };
}

const NO_AVAILABILITY: FrontAvailability = {
  agents: false,
  providers: false,
  workspaces: false,
  todos: false,
  speech: { stt: false, tts: false },
};

async function frontAvailability(link: FrontLink): Promise<FrontAvailability> {
  const timeout = new Promise<FrontAvailability>((resolve) =>
    setTimeout(() => resolve(NO_AVAILABILITY), 5000).unref(),
  );
  const asked = link.call("host.availability").then(
    (v) => ({ ...NO_AVAILABILITY, ...(v as Partial<FrontAvailability>) }),
    () => NO_AVAILABILITY,
  );
  return Promise.race([asked, timeout]);
}

function createService(
  options: PluginHostOptions,
  ctx: { froggHome: string; logger: Logger; version: string; link: FrontLink },
  available: FrontAvailability,
): PluginService {
  const { link } = ctx;
  return new PluginService({
    froggHome: ctx.froggHome,
    logger: ctx.logger,
    policy: brand.plugins,
    localLinking: !isStableVersion(ctx.version),
    agents: available.agents ? createFrontAgentBridge(link) : null,
    speech: createFrontSpeechBridge(link, available.speech),
    host: {
      version: ctx.version,
      features: available.providers ? [...PLUGIN_HOST_FEATURES, "providers"] : PLUGIN_HOST_FEATURES,
      providers: available.providers ? createFrontProvidersBridge(link) : null,
      workspaces: available.workspaces ? createFrontWorkspacesBridge(link) : null,
      todos: available.todos ? createFrontTodosBridge(link) : null,
    },
    // The Rust front installs, updates and preinstalls; it runs plugins in its embedded engine
    // and this host runs the rest.
    maintenance: false,
    claimRuntime: (pluginId) =>
      link.call("plugins.claim", { pluginId }).then(
        (v) => (v as { run?: boolean })?.run !== false,
        () => true,
      ),
    ...options.service,
  });
}

/** Attention from native agents, published to plugins like websocket-server.ts does. */
function relayAttention(service: PluginService, link: FrontLink, logger: Logger): void {
  link.on("attention", (params) => {
    const agentId = String(params.agentId);
    const reason = params.reason as "finished" | "error" | "permission";
    const publish = async () => {
      const agent = await service.listAgentSummary(agentId);
      if (!agent) return;
      service.publishAttention({
        agentId,
        reason,
        agent,
        message: typeof params.message === "string" ? params.message : null,
        clientActive: params.clientActive === true,
      });
    };
    publish().catch((err: unknown) =>
      logger.warn({ err, agentId }, "Failed to publish plugin attention"),
    );
  });
}

export function runPluginHost(options: PluginHostOptions = {}): {
  done: Promise<void>;
} {
  const input = options.input ?? process.stdin;
  const output = options.output ?? process.stdout;
  const logger =
    options.logger ?? pino({ level: process.env.FROGG_LOG_LEVEL ?? "info" }, process.stderr);
  const froggHome = options.froggHome ?? process.env.FROGG_HOME;
  if (!froggHome) throw new Error("plugin host needs FROGG_HOME");
  const version = resolveDaemonVersion(import.meta.url);
  const write = (message: unknown) => output.write(`${JSON.stringify(message)}\n`);
  const { link, receive } = createFrontLink(write);

  const ready = frontAvailability(link).then((available) => {
    const service = createService(options, { froggHome, logger, version, link }, available);
    const reportFeatures = () =>
      void link
        .call("features.report", {
          companion: service.isFeatureUnlocked("companion"),
        })
        .catch(() => undefined);
    service.onEvent((event) => {
      if (event.type === "plugins.changed") reportFeatures();
      // The boot "loaded" change carries nothing a client can miss: every request waits for
      // start(), so any answer already reflects the loaded state. In-process Node emits it
      // before clients connect; here it would land late on sockets that never asked.
      if (event.type === "plugins.changed" && event.payload.reason === "loaded") return;
      write({ method: "event", params: event });
    });
    relayAttention(service, link, logger);
    return service
      .start()
      .catch((err) => logger.error({ err }, "Plugin system failed to start"))
      .then(() => service);
  });

  async function handle(method: string, params: Record<string, unknown>): Promise<unknown> {
    const service = await ready;
    switch (method) {
      case "session": {
        const messages: SessionOutboundMessage[] = [];
        const session = new PluginsSession({
          service,
          clientId: String(params.clientId ?? ""),
          emit: (m) => messages.push(m),
        });
        await session.dispatch(params.message as SessionInboundMessage);
        return { messages };
      }
      case "status":
        return { enabled: service.enabled };
      case "sync":
        await service.syncFromState(
          typeof params.pluginId === "string" ? params.pluginId : undefined,
        );
        return {};
      case "maintenance":
        await service.installPreinstalled();
        return { updated: await service.runAutoUpdate() };
      case "stop":
        await service.stop();
        return {};
      // Agent connector tools for the plugins this host runs; the front merges its own.
      case "agentConnectors":
        return { connectors: service.listAgentConnectors() };
      case "agentTool":
        try {
          const result = await service.callAgentTool(
            String(params.pluginId ?? ""),
            String(params.tool ?? ""),
            params.args ?? {},
            String(params.agentId ?? ""),
          );
          return { result: result ?? null };
        } catch (err) {
          if (err instanceof PluginServiceError)
            return { error: { code: err.code, message: err.message } };
          throw err;
        }
      default:
        throw new Error(`Unknown method ${method}`);
    }
  }

  const rl = readline.createInterface({ input });
  rl.on("line", (line) => {
    if (!line.trim()) return;
    let frame: {
      id?: unknown;
      method?: string;
      params?: Record<string, unknown>;
    };
    try {
      frame = JSON.parse(line);
    } catch {
      return;
    }
    if (receive(frame as Record<string, unknown>)) return;
    if (frame.id === undefined || !frame.method) return;
    void handle(frame.method, frame.params ?? {}).then(
      (result) => write({ id: frame.id, result }),
      (err: unknown) =>
        write({
          id: frame.id,
          error: {
            code: -32000,
            message: err instanceof Error ? err.message : String(err),
          },
        }),
    );
  });
  const done = new Promise<void>((resolve) =>
    rl.on("close", () => {
      void ready.then((service) => service.stop()).finally(resolve);
    }),
  );
  return { done };
}

if (process.argv[1] && /plugin-host\.(js|ts)$/.test(process.argv[1])) {
  const { done } = runPluginHost();
  void done.then(() => process.exit(0));
}

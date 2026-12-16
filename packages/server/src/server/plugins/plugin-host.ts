// The plugin host process for the Rust daemon (FROGG_RS_NATIVE_PLUGINS). Rust spawns this with
// `node plugin-host.js` and talks newline-delimited JSON-RPC on stdio:
//   -> { id, method: "session", params: { clientId, message } }   a plugins.* request
//   <- { id, result: { messages: [...] } }                         the session's replies
//   -> { id, method: "stop" }                                      deactivate every plugin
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

export interface PluginHostOptions {
  input?: Readable;
  output?: Writable;
  logger?: Logger;
  froggHome?: string;
  /** Test hook: overrides for the service (official repo, fetch, policy). */
  service?: Partial<PluginServiceOptions>;
}

export function runPluginHost(options: PluginHostOptions = {}): { done: Promise<void> } {
  const input = options.input ?? process.stdin;
  const output = options.output ?? process.stdout;
  const logger =
    options.logger ?? pino({ level: process.env.FROGG_LOG_LEVEL ?? "info" }, process.stderr);
  const froggHome = options.froggHome ?? process.env.FROGG_HOME;
  if (!froggHome) throw new Error("plugin host needs FROGG_HOME");
  const version = resolveDaemonVersion(import.meta.url);
  const write = (message: unknown) => output.write(`${JSON.stringify(message)}\n`);

  // Agent, speech, workspace and to-do bridges live in the Rust daemon and are not wired to
  // this host yet; plugins see them as "not available on this host".
  const service = new PluginService({
    froggHome,
    logger,
    policy: brand.plugins,
    localLinking: !isStableVersion(version),
    host: { version, features: PLUGIN_HOST_FEATURES },
    ...options.service,
  });
  service.onEvent((event) => {
    // The boot "loaded" change carries nothing a client can miss: every request waits for
    // start() below, so any answer already reflects the loaded state. In-process Node emits it
    // before clients connect; here it would land late on sockets that never asked.
    if (event.type === "plugins.changed" && event.payload.reason === "loaded") return;
    write({ method: "event", params: event });
  });
  const started = service
    .start()
    .catch((err) => logger.error({ err }, "Plugin system failed to start"));

  async function handle(method: string, params: Record<string, unknown>): Promise<unknown> {
    switch (method) {
      case "session": {
        await started;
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
        await started;
        return { enabled: service.enabled };
      case "stop":
        await started;
        await service.stop();
        return {};
      default:
        throw new Error(`Unknown method ${method}`);
    }
  }

  const rl = readline.createInterface({ input });
  rl.on("line", (line) => {
    if (!line.trim()) return;
    let frame: { id?: unknown; method?: string; params?: Record<string, unknown> };
    try {
      frame = JSON.parse(line);
    } catch {
      return;
    }
    if (frame.id === undefined || !frame.method) return;
    void handle(frame.method, frame.params ?? {}).then(
      (result) => write({ id: frame.id, result }),
      (err: unknown) =>
        write({
          id: frame.id,
          error: { code: -32000, message: err instanceof Error ? err.message : String(err) },
        }),
    );
  });
  const done = new Promise<void>((resolve) =>
    rl.on("close", () => {
      void service.stop().finally(resolve);
    }),
  );
  return { done };
}

if (process.argv[1] && /plugin-host\.(js|ts)$/.test(process.argv[1])) {
  const { done } = runPluginHost();
  void done.then(() => process.exit(0));
}

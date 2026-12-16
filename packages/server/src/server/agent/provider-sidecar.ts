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
 *   session.open    { agentId, config, handle?, accountId? } -> { persistence }
 *   session.turn    { agentId, prompt }                       -> { turnId }
 *   session.permission { agentId, requestId, response }      -> {}
 *   session.interrupt  { agentId }                            -> {}
 *   session.persistence { agentId }                           -> { persistence }
 *   session.rewind  { agentId, messageId, mode }              -> {}
 *   session.close   { agentId }                               -> {}
 *   history.load    { handle }                                -> { items }
 * Notifications from the sidecar:
 *   session.event   { agentId, event }   every AgentStreamEvent of the session
 */
import { createInterface } from "node:readline";
import pino, { type Logger } from "pino";

import type {
  AgentClient,
  AgentPermissionResponse,
  AgentPersistenceHandle,
  AgentSession,
  AgentSessionConfig,
} from "./agent-sdk-types.js";
import { ClaudeAgentClient } from "./providers/claude/agent.js";
import { invokeRewindCapability, type RewindMode } from "./rewind/rewind.js";
import { ProviderAccountStore } from "../provider-accounts/provider-account-store.js";
import { resolveAgentProviderAccountEnv } from "../provider-accounts/provider-account-env.js";

type Params = Record<string, unknown>;

interface OpenSession {
  session: AgentSession;
  unsubscribe: () => void;
}

function createClient(provider: string, logger: Logger): AgentClient {
  if (provider === "claude") return new ClaudeAgentClient({ logger });
  throw new Error(`The provider sidecar does not host ${provider}`);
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
  const froggHome = process.env.FROGG_HOME;
  const accounts = froggHome ? new ProviderAccountStore({ froggHome }) : null;
  const sessions = new Map<string, OpenSession>();

  const write = (frame: Params) => {
    const line = `${JSON.stringify({ jsonrpc: "2.0", ...frame })}\n`;
    if (options.output) options.output(line);
    else process.stdout.write(line);
  };
  const notify = (method: string, params: Params) => write({ method, params });

  const accountEnv = (accountId: unknown): Record<string, string> | undefined => {
    if (!accounts) return undefined;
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

  const handlers: Record<string, (params: Params) => Promise<unknown>> = {
    "session.open": async (params) => {
      const agentId = String(params.agentId);
      const existing = sessions.get(agentId);
      if (existing) {
        return { persistence: existing.session.describePersistence() };
      }
      const config = params.config as AgentSessionConfig;
      const launch = { agentId, env: accountEnv(params.accountId) };
      const handle = params.handle as AgentPersistenceHandle | null | undefined;
      const session = handle
        ? await client.resumeSession(handle, config, launch)
        : await client.createSession(config, launch);
      const unsubscribe = session.subscribe((event) => {
        notify("session.event", { agentId, event });
      });
      sessions.set(agentId, { session, unsubscribe });
      return { persistence: session.describePersistence() };
    },
    "session.turn": async (params) => {
      const session = requireSession(params);
      return await session.startTurn(params.prompt as string);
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
      await invokeRewindCapability(requireSession(params), {
        messageId: String(params.messageId),
        mode: params.mode as RewindMode,
      });
      return {};
    },
    "session.close": async (params) => {
      const agentId = String(params.agentId);
      const open = sessions.get(agentId);
      sessions.delete(agentId);
      if (open) {
        open.unsubscribe();
        await open.session.close();
      }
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

import { WebSocket } from "ws";
import {
  DaemonClient as SharedDaemonClient,
  type DaemonClientConfig as SharedDaemonClientConfig,
  type AgentSnapshotPayload,
  type CreateAgentRequestOptions,
  type DaemonEvent,
  type DaemonEventHandler,
  type SendMessageOptions,
  type WebSocketLike,
} from "@frogg/client/internal/daemon-client";

export type DaemonClientConfig = Omit<
  SharedDaemonClientConfig,
  "webSocketFactory" | "transportFactory" | "clientId"
> & { clientId?: string };
export type CreateAgentOptions = CreateAgentRequestOptions;
export { type SendMessageOptions, type DaemonEvent, type DaemonEventHandler };

let testClientCounter = 0;

/**
 * Local tokens of running test daemons by port. Every connection must carry a
 * credential, so a test client that names none presents its daemon's local
 * token, as the local CLI does.
 */
const testDaemonLocalTokens = new Map<number, string>();

export function registerTestDaemonLocalToken(port: number, token: string): () => void {
  testDaemonLocalTokens.set(port, token);
  return () => {
    if (testDaemonLocalTokens.get(port) === token) testDaemonLocalTokens.delete(port);
  };
}

function defaultLocalToken(url: string): string | undefined {
  try {
    const parsed = new URL(url);
    return testDaemonLocalTokens.get(Number(parsed.port));
  } catch {
    return undefined;
  }
}

/**
 * WebSocket subprotocols that authenticate a raw socket to a running test daemon, for tests that
 * speak the wire protocol without a DaemonClient. The daemon reads the WebSocket bearer from the
 * `frogg.bearer.<token>` subprotocol, as DaemonClient sends it.
 */
export function testDaemonBearerProtocols(port: number): string[] {
  const token = testDaemonLocalTokens.get(port);
  return token ? [`frogg.bearer.${token}`] : [];
}

function nextTestClientId(): string {
  testClientCounter += 1;
  return `clid_test_client_${testClientCounter}`;
}

export class DaemonClient extends SharedDaemonClient {
  private readonly registeredProjectCwds = new Set<string>();

  /**
   * Agents are created in a workspace of a registered project. A real client registers the
   * project (open/add) before creating agents in it; tests that only name a temp `cwd` get the
   * same step here, so a fixture directory is a project like one the user added.
   */
  override async createAgent(options: CreateAgentOptions): Promise<AgentSnapshotPayload> {
    if (options.cwd && options.workspaceId === undefined) {
      await this.ensureProjectRegistered(options.cwd);
    }
    return super.createAgent(options);
  }

  override async createWorkspace(
    input: Parameters<SharedDaemonClient["createWorkspace"]>[0],
    requestId?: string,
  ): ReturnType<SharedDaemonClient["createWorkspace"]> {
    if (input.source.kind === "directory") {
      await this.ensureProjectRegistered(input.source.path);
    }
    return super.createWorkspace(input, requestId);
  }

  async ensureProjectRegistered(cwd: string): Promise<void> {
    if (this.registeredProjectCwds.has(cwd)) return;
    // A missing directory is left for createAgent to reject the way the test expects.
    const result = await this.addProject(cwd).catch(() => null);
    if (result?.project) this.registeredProjectCwds.add(cwd);
  }

  constructor(config: DaemonClientConfig) {
    const clientId = config.clientId ?? nextTestClientId();
    const password =
      config.password === undefined && !config.authHeader
        ? defaultLocalToken(config.url)
        : config.password;
    super({
      ...config,
      ...(password !== undefined ? { password } : {}),
      clientId,
      webSocketFactory: (url, options) =>
        new WebSocket(url, options?.protocols, {
          headers: options?.headers,
        }) as unknown as WebSocketLike,
    });
  }
}

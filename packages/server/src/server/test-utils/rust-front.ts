import { spawn, type ChildProcess } from "node:child_process";
import { appendFileSync, existsSync, readFileSync, writeFileSync } from "node:fs";
import net from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Conformance hook for the Rust front (`apps/daemon-rs`, docs/plans/rust-rebuild.md): with
 * `FROGG_TEST_RS_FRONT=<path to frogg-daemond>`, every test daemon is reached through the
 * Rust front, which terminates the client connection and forwards to the in-process Node
 * daemon exactly as it does in production. Running a suite with and without it shows any
 * protocol behaviour the front changes.
 */
export const RUST_FRONT_ENV = "FROGG_TEST_RS_FRONT";

/**
 * Parity harness (scripts/parity, docs/plans/rust-daemon-full-port.md Phase 0). With this set to
 * a file path, the front's protocol validation warnings are appended there, one per line, and
 * `FROGG_RS_VALIDATE_PROTOCOL` is forced on, so the runner can fail on any frame the generated
 * types reject or reshape.
 */
export const RUST_FRONT_PROTOCOL_LOG_ENV = "FROGG_TEST_RS_PROTOCOL_LOG";

/** Front settings the harness passes through: native-path flags, validation, the record tap. */
function passthroughEnv(): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [key, value] of Object.entries(process.env)) {
    if (value === undefined) continue;
    if (
      key.startsWith("FROGG_RS_NATIVE_") ||
      key === "FROGG_RS_VALIDATE_PROTOCOL" ||
      key === "FROGG_RS_RECORD_DIR" ||
      key === "FROGG_RS_FAKE_PROVIDERS" ||
      key === "FROGG_RS_SPEECH_SIDECAR" ||
      key === "FROGG_RS_NODE" ||
      key === "FROGG_RS_PLUGIN_HOST" ||
      key === "FROGG_RS_PLUGIN_HOST_NODE" ||
      key === "FROGG_EXPO_PUSH_URL" ||
      // Provider config dirs a test points at fixtures (Claude's on-disk sessions).
      key === "CLAUDE_CONFIG_DIR" ||
      key === "CODEX_HOME"
    ) {
      out[key] = value;
    }
  }
  if (process.env[RUST_FRONT_PROTOCOL_LOG_ENV]) out.FROGG_RS_VALIDATE_PROTOCOL = "1";
  // Native plugins: run the plugin host from source through tsx unless the caller picked one.
  if (out.FROGG_RS_NATIVE_PLUGINS === "1" && !out.FROGG_RS_PLUGIN_HOST) {
    const here = path.dirname(fileURLToPath(import.meta.url));
    out.FROGG_RS_PLUGIN_HOST = path.resolve(here, "../plugins/plugin-host.ts");
    out.FROGG_RS_PLUGIN_HOST_NODE = path.resolve(here, "../../../../../node_modules/.bin/tsx");
  }
  return out;
}

const PROTOCOL_WARNING =
  /generated types rejected a real message|protocol round trip changed the message/;

export interface RustFront {
  port: number;
  close(): Promise<void>;
}

export function freePort(): Promise<number> {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const address = server.address();
      const port = typeof address === "object" && address ? address.port : null;
      server.close(() => {
        if (port === null) reject(new Error("no port"));
        else resolve(port);
      });
    });
  });
}

function waitForPort(port: number, child: ChildProcess, timeoutMs: number): Promise<void> {
  const deadline = Date.now() + timeoutMs;
  return new Promise((resolve, reject) => {
    const attempt = () => {
      if (child.exitCode !== null) {
        reject(new Error(`Rust front exited ${child.exitCode}`));
        return;
      }
      const socket = net.connect(port, "127.0.0.1");
      socket.once("connect", () => {
        socket.destroy();
        resolve();
      });
      socket.once("error", () => {
        socket.destroy();
        if (Date.now() > deadline) reject(new Error("Timed out waiting for the Rust front"));
        else setTimeout(attempt, 10);
      });
    };
    attempt();
  });
}

export async function startRustFront(input: {
  binary: string;
  upstreamPort: number;
  froggHome: string;
  /** Shared with the in-process daemon so the front can use its session channel. */
  channelSecret?: string | null;
  /**
   * The in-process daemon's password hash. A real front and worker share it through
   * config.json; the test daemon takes it in memory, so it is mirrored there for the front.
   */
  passwordHash?: string;
  trustLan?: boolean;
  trustedProxies?: true | string[];
  /** `daemon.cors.allowedOrigins`, which a front with no worker checks itself. */
  corsAllowedOrigins?: string[];
  /** Picked up front so the daemon can advertise it as its public listen address. */
  port?: number;
  /** `daemon.relay`, which a native relay (FROGG_RS_NATIVE_RELAY) reads from config.json. */
  relay?: { enabled: boolean; endpoint: string; useTls?: boolean };
  /** Mirrors the test daemon's `downloadTokenTtlMs` for native download tokens. */
  downloadTokenTtlMs?: number;
  /** `daemon.browserTools.enabled`, which the front's own MCP endpoint reads with no worker. */
  browserToolsEnabled?: boolean;
  /** FROGG_DESKTOP_MANAGED, as the desktop app sets it for the daemon it runs. */
  desktopManaged?: boolean;
  /** Overrides FROGG_RS_UPSTREAM; null runs the front with no Node behind it. */
  upstreamUrl?: string | null;
  /** The web UI bundle; the front serves it (and the claim gate) on its own port. */
  webUiDist?: string;
}): Promise<RustFront> {
  const port = input.port ?? (await freePort());
  // A real front and worker share these through config.json; the test daemon takes
  // them in memory, so they are mirrored there for the front.
  const daemon: Record<string, unknown> = {};
  if (input.passwordHash) daemon.auth = { password: input.passwordHash };
  if (input.trustLan !== undefined) daemon.trustLan = input.trustLan;
  if (input.trustedProxies !== undefined) daemon.trustedProxies = input.trustedProxies;
  if (input.relay) daemon.relay = input.relay;
  if (input.browserToolsEnabled) daemon.browserTools = { enabled: true };
  if (input.corsAllowedOrigins?.length) {
    daemon.cors = { allowedOrigins: input.corsAllowedOrigins };
  }
  const configPath = path.join(input.froggHome, "config.json");
  if (Object.keys(daemon).length > 0) {
    const existing = existsSync(configPath)
      ? (JSON.parse(readFileSync(configPath, "utf8")) as Record<string, unknown>)
      : {};
    const merged = {
      ...(existing.daemon as Record<string, unknown> | undefined),
      ...daemon,
    };
    writeFileSync(configPath, JSON.stringify({ ...existing, daemon: merged }));
  }
  const protocolLog = process.env[RUST_FRONT_PROTOCOL_LOG_ENV];
  const child = spawn(input.binary, [], {
    env: {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      FROGG_HOME: input.froggHome,
      FROGG_LISTEN: `127.0.0.1:${port}`,
      ...(input.upstreamUrl === null
        ? {}
        : {
            FROGG_RS_UPSTREAM: input.upstreamUrl ?? `ws://127.0.0.1:${input.upstreamPort}/ws`,
          }),
      RUST_LOG: process.env.RUST_LOG ?? "error",
      // A test that fails before closing its daemon must not leave the front running.
      FROGG_RS_EXIT_WITH_PARENT: "1",
      ...(input.desktopManaged ? { FROGG_DESKTOP_MANAGED: "1" } : {}),
      ...(input.downloadTokenTtlMs !== undefined
        ? { FROGG_RS_DOWNLOAD_TOKEN_TTL_MS: String(input.downloadTokenTtlMs) }
        : {}),
      ...(input.channelSecret ? { FROGG_RS_CHANNEL_SECRET: input.channelSecret } : {}),
      ...(input.webUiDist ? { FROGG_RS_WEB_UI_DIST: input.webUiDist } : {}),
      ...passthroughEnv(),
      ...(protocolLog && !process.env.RUST_LOG ? { RUST_LOG: "warn" } : {}),
    },
    stdio: ["ignore", "ignore", protocolLog ? "pipe" : "inherit"],
  });
  if (protocolLog && child.stderr) {
    let pending = "";
    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk: string) => {
      pending += chunk;
      const lines = pending.split("\n");
      pending = lines.pop() ?? "";
      for (const line of lines) {
        if (PROTOCOL_WARNING.test(line)) appendFileSync(protocolLog, `${line}\n`);
        else if (/\b(ERROR|WARN)\b/.test(line)) process.stderr.write(`${line}\n`);
      }
    });
  }
  const killOnExit = () => child.kill("SIGKILL");
  process.once("exit", killOnExit);
  child.once("exit", () => process.off("exit", killOnExit));
  await waitForPort(port, child, 10_000);
  return {
    port,
    close: () =>
      new Promise<void>((resolve) => {
        if (child.exitCode !== null) {
          resolve();
          return;
        }
        child.once("exit", () => resolve());
        child.kill("SIGTERM");
      }),
  };
}

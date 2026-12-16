import { spawn, type ChildProcess } from "node:child_process";
import { appendFileSync } from "node:fs";
import net from "node:net";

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
      key === "FROGG_RS_FAKE_PROVIDERS"
    ) {
      out[key] = value;
    }
  }
  if (process.env[RUST_FRONT_PROTOCOL_LOG_ENV]) out.FROGG_RS_VALIDATE_PROTOCOL = "1";
  return out;
}

const PROTOCOL_WARNING =
  /generated types rejected a real message|protocol round trip changed the message/;

export interface RustFront {
  port: number;
  close(): Promise<void>;
}

function freePort(): Promise<number> {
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
}): Promise<RustFront> {
  const port = await freePort();
  const protocolLog = process.env[RUST_FRONT_PROTOCOL_LOG_ENV];
  const child = spawn(input.binary, [], {
    env: {
      PATH: process.env.PATH,
      HOME: process.env.HOME,
      FROGG_HOME: input.froggHome,
      FROGG_LISTEN: `127.0.0.1:${port}`,
      FROGG_RS_UPSTREAM: `ws://127.0.0.1:${input.upstreamPort}/ws`,
      RUST_LOG: process.env.RUST_LOG ?? "error",
      // A test that fails before closing its daemon must not leave the front running.
      FROGG_RS_EXIT_WITH_PARENT: "1",
      ...(input.channelSecret ? { FROGG_RS_CHANNEL_SECRET: input.channelSecret } : {}),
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

import net from "node:net";

/**
 * The worker's line to its supervisor.
 *
 * Two transports carry the same JSON messages (`frogg:ready`, `frogg:supervisor-heartbeat`, ...):
 *
 * - Node IPC (`process.send`), which the Node supervisor and the Rust front on Unix use (fd 3).
 * - A socket the supervisor listens on, named by `FROGG_SUPERVISOR_CHANNEL`: a named pipe
 *   (`\\.\pipe\...`) on Windows, where a non-Node parent cannot easily hand Node its IPC pipe,
 *   or a Unix socket path. Newline-delimited JSON, the framing Node IPC uses in json mode.
 */
export interface SupervisorChannel {
  readonly kind: "ipc" | "socket";
  send(message: object): boolean;
  connected(): boolean;
  onMessage(listener: (message: unknown) => void): void;
  onDisconnect(listener: () => void): void;
}

export function openSupervisorChannel(
  env: NodeJS.ProcessEnv = process.env,
  proc: NodeJS.Process = process,
): SupervisorChannel | null {
  const socketPath = env.FROGG_SUPERVISOR_CHANNEL?.trim();
  if (socketPath) return connectSocketChannel(socketPath);
  if (typeof proc.send !== "function") return null;
  return {
    kind: "ipc",
    send: (message) => {
      proc.send!(message);
      return true;
    },
    connected: () => (typeof proc.connected === "boolean" ? proc.connected : true),
    onMessage: (listener) => {
      proc.on("message", listener);
    },
    onDisconnect: (listener) => {
      proc.on("disconnect", listener);
    },
  };
}

export function connectSocketChannel(socketPath: string): SupervisorChannel {
  const socket = net.connect(socketPath);
  let open = true;
  const messageListeners: Array<(message: unknown) => void> = [];
  const disconnectListeners: Array<() => void> = [];
  let buffered = "";

  const close = () => {
    if (!open) return;
    open = false;
    for (const listener of disconnectListeners) listener();
  };
  socket.setEncoding("utf8");
  socket.on("data", (chunk: string) => {
    buffered += chunk;
    let newline = buffered.indexOf("\n");
    while (newline >= 0) {
      const line = buffered.slice(0, newline).trim();
      buffered = buffered.slice(newline + 1);
      newline = buffered.indexOf("\n");
      if (!line) continue;
      let message: unknown;
      try {
        message = JSON.parse(line);
      } catch {
        continue;
      }
      for (const listener of messageListeners) listener(message);
    }
  });
  socket.on("error", close);
  socket.on("close", close);
  // The channel must not keep a worker alive that has otherwise finished.
  socket.unref();

  return {
    kind: "socket",
    send: (message) => {
      if (!open) return false;
      socket.write(`${JSON.stringify(message)}\n`);
      return true;
    },
    connected: () => open,
    onMessage: (listener) => {
      messageListeners.push(listener);
    },
    onDisconnect: (listener) => {
      disconnectListeners.push(listener);
    },
  };
}

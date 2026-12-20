import { createServer, type Server } from "node:http";

/**
 * The update watchdog's live status. The `--apply` supervisor outlives the daemon it
 * restarts, so while the daemon is down it serves `GET /update-status` on the daemon's
 * host, one port up (or `FROGG_UPDATE_STATUS_PORT`). Clients poll it during the restart
 * to show the real phase (restart, health check, rolling back) and the outcome instead of
 * a blind countdown. It only reports versions and phases; it closes shortly after the run.
 */
export interface UpdateStatus {
  phase: "restart" | "health_check" | "rolling_back" | "applied" | "rolled_back" | "failed";
  from: string | null;
  to: string;
  message: string | null;
  at: string;
}

export interface StatusServer {
  set(status: UpdateStatus): void;
  close(afterMs?: number): Promise<void>;
}

/** `host:port` of the status listener for a daemon listening on `listen`, or null. */
export function statusAddress(
  listen: string | null,
  env: NodeJS.ProcessEnv = process.env,
): { host: string; port: number } | null {
  if (!listen) return null;
  const m = /^(?:tcp:\/\/)?(\[[^\]]+\]|[^:/]+):(\d+)$/.exec(listen.trim());
  if (!m) return null;
  const host = m[1].replace(/^\[|\]$/g, "");
  const override = Number(env.FROGG_UPDATE_STATUS_PORT);
  const port = Number.isInteger(override) && override > 0 ? override : Number(m[2]) + 1;
  return port > 0 && port < 65536 ? { host, port } : null;
}

const NOOP: StatusServer = { set() {}, close: async () => {} };

export async function startStatusServer(
  address: { host: string; port: number } | null,
  log: (line: string) => void,
): Promise<StatusServer> {
  if (!address) return NOOP;
  let current: UpdateStatus | null = null;
  const server: Server = createServer((req, res) => {
    res.setHeader("Access-Control-Allow-Origin", "*");
    res.setHeader("Cache-Control", "no-store");
    if (req.method === "GET" && req.url?.split("?")[0] === "/update-status") {
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(current));
      return;
    }
    res.writeHead(404).end();
  });
  const ok = await new Promise<boolean>((resolve) => {
    server.once("error", (error) => {
      log(
        `update status listener unavailable on ${address.host}:${address.port}: ${error.message}`,
      );
      resolve(false);
    });
    server.listen(address.port, address.host, () => resolve(true));
  });
  if (!ok) return NOOP;
  log(`update status on http://${address.host}:${address.port}/update-status`);
  return {
    set(status) {
      current = status;
    },
    close(afterMs = 0) {
      return new Promise((resolve) => {
        setTimeout(() => server.close(() => resolve()), afterMs).unref?.();
      });
    },
  };
}

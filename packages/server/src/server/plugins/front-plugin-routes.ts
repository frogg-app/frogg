// Node-side routes for the Rust front's plugin host (FROGG_RS_NATIVE_PLUGINS). To-dos are still
// Node's, so the host's to-do bridge calls land here; the front long-polls to-do changes for the
// host; and the front reports which built-in features active plugins unlock (the Companion), since
// Node's own PluginService stays unstarted under the flag.
import express from "express";
import type { PluginTodoChange } from "@frogg/protocol/plugins/api-v1";
import { toPluginError } from "./errors.js";
import { createPluginTodosBridge } from "./host-bridges.js";
import type { ProjectTodoService } from "../project-todos/service.js";

const PREFIX = "/internal/front/";
const KEEP = 500;
const POLL_MS = 25_000;
const TODO_METHODS = new Set(["list", "get", "create", "update", "setStatus", "addNote"]);

export interface FrontPluginFeatures {
  companion: boolean;
}

export interface FrontPluginRoutesDeps {
  isFrontQuery(req: express.Request): boolean;
  todos(): ProjectTodoService | null;
  onFeatures(features: FrontPluginFeatures): void;
}

interface Change {
  seq: number;
  change: PluginTodoChange;
}

export function registerFrontPluginRoutes(app: express.Express, deps: FrontPluginRoutesDeps): void {
  let bridge: ReturnType<typeof createPluginTodosBridge> | null = null;
  const changes: Change[] = [];
  const waiters = new Set<() => void>();
  let seq = 0;
  const todosBridge = () => {
    if (bridge) return bridge;
    const todos = deps.todos();
    if (!todos) return null;
    bridge = createPluginTodosBridge({ todos });
    bridge.subscribe((change) => {
      changes.push({ seq: ++seq, change });
      if (changes.length > KEEP) changes.splice(0, changes.length - KEEP);
      for (const wake of waiters) wake();
    });
    return bridge;
  };
  const guard = (req: express.Request, res: express.Response): boolean => {
    if (deps.isFrontQuery(req)) return true;
    res.status(404).end();
    return false;
  };

  app.post(`${PREFIX}plugin-todos`, express.json({ limit: "4mb" }), (req, res) => {
    if (!guard(req, res)) return;
    const { method, args } = req.body as { method?: unknown; args?: unknown };
    const b = todosBridge();
    if (!b || typeof method !== "string" || !TODO_METHODS.has(method) || !Array.isArray(args)) {
      res.json({ error: { code: "invalid_request", message: "Unknown to-do call" } });
      return;
    }
    const call = (b as unknown as Record<string, (...a: unknown[]) => Promise<unknown>>)[method]!;
    call(...args).then(
      (result) => res.json({ result: result ?? null }),
      (err: unknown) => res.json({ error: toPluginError(err) }),
    );
  });

  app.post(`${PREFIX}plugin-todos-changes`, express.json(), (req, res) => {
    if (!guard(req, res)) return;
    if (!todosBridge()) {
      res.json({ error: { code: "not_active", message: "To-dos are not ready" } });
      return;
    }
    const raw = (req.body as { after?: unknown }).after;
    // A first poll starts at the current position rather than replaying history.
    const after = typeof raw === "number" ? raw : seq;
    let done = false;
    const reply = () => {
      if (done) return;
      done = true;
      waiters.delete(wake);
      clearTimeout(timer);
      res.json({
        result: { seq, changes: changes.filter((c) => c.seq > after).map((c) => c.change) },
      });
    };
    const wake = () => reply();
    const timer = setTimeout(reply, POLL_MS);
    if (seq > after) reply();
    else waiters.add(wake);
    req.on("close", () => {
      waiters.delete(wake);
      clearTimeout(timer);
    });
  });

  app.post(`${PREFIX}plugin-features`, express.json(), (req, res) => {
    if (!guard(req, res)) return;
    const body = req.body as { companion?: unknown };
    deps.onFeatures({ companion: body.companion === true });
    res.json({ ok: true });
  });
}

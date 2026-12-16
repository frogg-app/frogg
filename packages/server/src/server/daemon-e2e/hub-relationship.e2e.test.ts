// A Hub relationship end to end against a local fake Hub (HTTP enrollment and the
// daemon's outbound socket): connect, the Hub session's hello, owned executions,
// scoped authorization, a permission update and disconnect. Node runs it in-process;
// with native agents (`FROGG_RS_NATIVE_AGENTS=1`, parity mode `rust:agents`) the
// front owns the relationship and the executions (apps/daemon-rs/src/hubexec).
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { createServer, type IncomingMessage, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import { WebSocket, WebSocketServer } from "ws";

import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestAgentClients } from "../test-utils/fake-agent-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

interface HubCall {
  method: string;
  url: string;
  authorization: string | undefined;
  body: Record<string, unknown> | null;
}

type Frame = Record<string, unknown> & {
  type?: string;
  message?: { type?: string; payload?: Record<string, unknown> };
};

class FakeHub {
  readonly calls: HubCall[] = [];
  private readonly sockets: WebSocket[] = [];
  private readonly frames: Frame[] = [];
  private readonly waiters: Array<() => void> = [];
  private readonly wss = new WebSocketServer({ noServer: true });
  private server: Server | null = null;
  origin = "";

  async start(): Promise<void> {
    this.wss.on("headers", (headers) => headers.push("x-frogg-session-protocol: 1"));
    this.server = createServer((req, res) => void this.answer(req, res));
    this.server.on("upgrade", (req, socket, head) => {
      if (req.headers.authorization === undefined) {
        socket.destroy();
        return;
      }
      this.wss.handleUpgrade(req, socket, head, (ws) => this.accept(ws));
    });
    await new Promise<void>((resolve) => this.server!.listen(0, "127.0.0.1", resolve));
    this.origin = `http://127.0.0.1:${(this.server.address() as AddressInfo).port}`;
  }

  private async answer(
    req: IncomingMessage,
    res: import("node:http").ServerResponse,
  ): Promise<void> {
    let raw = "";
    for await (const chunk of req) raw += String(chunk);
    const body = raw ? (JSON.parse(raw) as Record<string, unknown>) : null;
    this.calls.push({
      method: req.method ?? "",
      url: req.url ?? "",
      authorization: req.headers.authorization,
      body,
    });
    res.setHeader("content-type", "application/json");
    if (req.method === "POST" && req.url === "/api/daemons/enroll") {
      res.end(
        JSON.stringify({
          daemonId: body?.daemonId,
          permissions: body?.permissions,
          webSocketUrl: `${this.origin.replace("http", "ws")}/ws`,
        }),
      );
      return;
    }
    if (req.method === "PATCH") {
      res.end(JSON.stringify({ permissions: body?.permissions }));
      return;
    }
    res.statusCode = req.method === "DELETE" ? 204 : 404;
    res.end();
  }

  private accept(ws: WebSocket): void {
    this.sockets.push(ws);
    ws.on("message", (data) => {
      this.frames.push(JSON.parse(String(data)) as Frame);
      for (const wake of this.waiters.splice(0)) wake();
    });
    for (const wake of this.waiters.splice(0)) wake();
  }

  async socket(): Promise<WebSocket> {
    await this.until(() => this.sockets.length > 0);
    return this.sockets.at(-1)!;
  }

  hello(daemonId: string): void {
    this.sockets.at(-1)!.send(
      JSON.stringify({
        type: "hello",
        clientId: `hub:${daemonId}`,
        clientType: "hub",
        protocolVersion: 1,
      }),
    );
  }

  send(message: unknown): void {
    this.sockets.at(-1)!.send(JSON.stringify({ type: "session", message }));
  }

  async frame(match: (frame: Frame) => boolean): Promise<Frame> {
    let found: Frame | undefined;
    await this.until(() => (found = this.frames.find(match)) !== undefined);
    return found!;
  }

  private async until(ready: () => boolean, timeoutMs = 20_000): Promise<void> {
    const deadline = Date.now() + timeoutMs;
    while (!ready()) {
      if (Date.now() > deadline) throw new Error("timed out waiting for the Hub");
      await new Promise<void>((resolve) => {
        this.waiters.push(resolve);
        setTimeout(resolve, 100);
      });
    }
  }

  async close(): Promise<void> {
    for (const ws of this.sockets) ws.terminate();
    this.wss.close();
    await new Promise<void>((resolve) => this.server?.close(() => resolve()) ?? resolve());
  }
}

function payloadOf(frame: Frame): Record<string, unknown> {
  return frame.message?.payload ?? {};
}

function isMessage(type: string, requestId?: string): (frame: Frame) => boolean {
  return (frame) =>
    frame.message?.type === type &&
    (requestId === undefined || payloadOf(frame).requestId === requestId);
}

describe("Hub relationship over the wire", () => {
  let daemon: TestFroggDaemon;
  let client: DaemonClient;
  let hub: FakeHub;
  let cwd: string;

  beforeAll(async () => {
    hub = new FakeHub();
    await hub.start();
    cwd = mkdtempSync(path.join(tmpdir(), "frogg-hub-exec-"));
    daemon = await createTestFroggDaemon({
      agentClients: createTestAgentClients(),
    });
    client = new DaemonClient({
      url: `ws://127.0.0.1:${daemon.port}/ws`,
      messageQueueLimit: null,
    });
    await client.connect();
    await client.ensureProjectRegistered(cwd);
  }, 60_000);

  afterAll(async () => {
    await client?.close().catch(() => undefined);
    await daemon?.close();
    await hub?.close();
    rmSync(cwd, { recursive: true, force: true });
  });

  test("connect, run owned executions, update permissions and disconnect", async () => {
    const connected = await client.connectHub(`${hub.origin}/`, "enroll-token", ["hub.execute"]);
    expect(connected.status).toMatchObject({
      hubOrigin: hub.origin,
      permissions: ["hub.execute"],
      lastError: null,
    });
    const enroll = hub.calls.find((call) => call.url === "/api/daemons/enroll");
    expect(enroll?.authorization).toBe("Bearer enroll-token");
    expect(enroll?.body).toMatchObject({ permissions: ["hub.execute"] });
    const file = path.join(daemon.froggHome, "hub-relationship.json");
    const stored = JSON.parse(readFileSync(file, "utf8")) as Record<string, unknown>;
    expect(Object.keys(stored)).toEqual([
      "version",
      "state",
      "relationship",
      "credential",
      "transport",
    ]);
    expect(stored).toMatchObject({ version: 2, state: "active" });

    // The Hub's session: the standard hello and server_info with its scoped grant.
    await hub.socket();
    hub.hello((stored.relationship as { daemonId: string }).daemonId);
    const info = await hub.frame(
      (frame) => frame.message?.type === "status" && payloadOf(frame).status === "server_info",
    );
    expect(payloadOf(info).permissions).toEqual(["hub.execute"]);
    expect((await client.getHubStatus()).status.state).toBe("connected");

    // Two creates of one execution make one agent.
    const create = (requestId: string) =>
      hub.send({
        type: "hub.execution.agent.create.request",
        requestId,
        executionId: "execution-1",
        provider: "codex",
        cwd,
        prompt: "Create through the Hub",
      });
    create("create-1");
    create("create-2");
    const first = payloadOf(
      await hub.frame(isMessage("hub.execution.agent.create.response", "create-1")),
    );
    const second = payloadOf(
      await hub.frame(isMessage("hub.execution.agent.create.response", "create-2")),
    );
    expect(first).toMatchObject({
      executionId: "execution-1",
      success: true,
      error: null,
    });
    expect(second.agentId).toBe(first.agentId);
    const update = await hub.frame(
      (frame) =>
        frame.message?.type === "hub.execution.agent.update" &&
        payloadOf(frame).agentId === first.agentId,
    );
    expect(payloadOf(update)).toMatchObject({ executionId: "execution-1" });

    // Interrupt is idempotent; an unknown execution's control succeeds.
    for (const requestId of ["interrupt-1", "interrupt-2"]) {
      hub.send({
        type: "hub.execution.control.request",
        requestId,
        executionId: "execution-1",
        action: "interrupt",
      });
      const reply = await hub.frame(isMessage("hub.execution.control.response", requestId));
      expect(payloadOf(reply)).toEqual({
        requestId,
        executionId: "execution-1",
        action: "interrupt",
        success: true,
        error: null,
      });
    }

    // Outside its grant the Hub is refused.
    hub.send({
      type: "send_agent_message_request",
      requestId: "denied-steer",
      agentId: first.agentId,
      text: "steer",
    });
    const denied = await hub.frame(isMessage("rpc_error", "denied-steer"));
    expect(payloadOf(denied)).toEqual({
      requestId: "denied-steer",
      requestType: "send_agent_message_request",
      error: "Session is not authorized for send_agent_message_request",
      code: "access_denied",
    });

    const updated = await client.updateHubPermissions({
      grant: ["daemon.read"],
    });
    expect(updated.status.permissions).toEqual(["hub.execute", "daemon.read"]);
    expect(hub.calls.some((call) => call.method === "PATCH")).toBe(true);

    const disconnected = await client.disconnectHub();
    expect(disconnected.status.state).toBe("not_connected");
    expect(disconnected.warning).toBeUndefined();
    expect(hub.calls.some((call) => call.method === "DELETE")).toBe(true);
    expect(existsSync(file)).toBe(false);
  }, 90_000);
});

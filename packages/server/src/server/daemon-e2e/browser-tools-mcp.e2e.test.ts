// Browser tools over the agent MCP endpoint with a fake browser automation host: a WebSocket
// client that advertises the browserHost capability and answers execute requests. The same
// contract holds when Node's broker serves the tools and when the Rust front does
// (`FROGG_RS_NATIVE_MCP=1`, parity mode `rust:mcp`).
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import type {
  BrowserAutomationCommandName,
  BrowserAutomationExecuteRequest,
} from "@frogg/protocol/browser-automation/rpc-schemas";
import { BROWSER_AUTOMATION_COMMAND_NAMES } from "@frogg/protocol/browser-automation/rpc-schemas";
import { CLIENT_CAPS } from "@frogg/protocol/client-capabilities";
import { afterAll, afterEach, beforeAll, describe, expect, test } from "vitest";

import { createClaimStore } from "../claim-store.js";
import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

// A fresh tab id per test: the broker remembers which host owns a tab, and strands it when
// that host goes away, so a reused id would carry state from the previous test.
let tabCounter = 0;
const nextTab = () => `11111111-1111-4111-8111-${String(++tabCounter).padStart(12, "0")}`;

interface FakeHost {
  client: DaemonClient;
  next(): Promise<BrowserAutomationExecuteRequest>;
}

describe("browser tools over the agent MCP endpoint", () => {
  let daemon: TestFroggDaemon;
  let mcp: Client;
  const hosts: DaemonClient[] = [];

  beforeAll(async () => {
    daemon = await createTestFroggDaemon({
      listen: "127.0.0.1",
      browserToolsEnabled: true,
    });
    const operator = createClaimStore(daemon.froggHome).mintPrincipal({
      label: "browser-e2e",
      role: "operator",
    }).credential;
    mcp = new Client({ name: "browser-tools-e2e", version: "1.0.0" });
    await mcp.connect(
      new StreamableHTTPClientTransport(new URL(`http://127.0.0.1:${daemon.port}/mcp/agents`), {
        requestInit: { headers: { Authorization: `Bearer ${operator}` } },
      }),
    );
  }, 60_000);

  afterEach(async () => {
    await Promise.all(hosts.splice(0).map((host) => host.close()));
  });

  afterAll(async () => {
    await mcp?.close();
    await daemon?.close();
  });

  async function connectHost(
    supportedCommands: readonly BrowserAutomationCommandName[] = BROWSER_AUTOMATION_COMMAND_NAMES,
  ): Promise<FakeHost> {
    const client = new DaemonClient({
      url: `ws://127.0.0.1:${daemon.port}/ws`,
      clientType: "browser",
      reconnect: { enabled: false },
      capabilities: {
        [CLIENT_CAPS.browserHost]: {
          supportedCommands: [...supportedCommands],
          hostKind: "fake host",
        },
      },
    });
    hosts.push(client);
    const queue: BrowserAutomationExecuteRequest[] = [];
    const waiters: ((request: BrowserAutomationExecuteRequest) => void)[] = [];
    client.on("browser.automation.execute.request", (request) => {
      const waiter = waiters.shift();
      if (waiter) waiter(request);
      else queue.push(request);
    });
    await client.connect();
    // Registration happens as the hello is handled; a round trip makes sure it has been.
    await client.fetchAgents().catch(() => undefined);
    return {
      client,
      next: () =>
        queue.length > 0
          ? Promise.resolve(queue.shift()!)
          : new Promise((resolve) => waiters.push(resolve)),
    };
  }

  const call = (name: string, args: Record<string, unknown> = {}) =>
    mcp.callTool({ name, arguments: args }) as Promise<{
      content: {
        type: string;
        text?: string;
        data?: string;
        mimeType?: string;
      }[];
      structuredContent?: Record<string, unknown>;
      isError?: boolean;
    }>;

  test("without a connected host the tools report browser_no_host", async () => {
    const TAB = nextTab();
    const result = await call("browser_snapshot", { browserId: TAB });
    expect(result.content[0]?.text).toBe("No browser automation host is connected.");
    expect(result.structuredContent).toEqual({
      ok: false,
      error: {
        code: "browser_no_host",
        message: "No browser automation host is connected.",
        retryable: true,
      },
      context: { browserId: TAB },
    });
  });

  test("routes a command to the host and returns its reply", async () => {
    const TAB = nextTab();
    const host = await connectHost();
    const pending = call("browser_click", { browserId: TAB, ref: "@e3" });
    const request = await host.next();
    expect(request).toMatchObject({
      type: "browser.automation.execute.request",
      command: {
        command: "click",
        args: {
          browserId: TAB,
          ref: "@e3",
          button: "left",
          doubleClick: false,
          modifiers: [],
        },
      },
    });
    host.client.sendBrowserAutomationExecuteResponse({
      type: "browser.automation.execute.response",
      payload: {
        requestId: request.requestId,
        ok: true,
        result: { command: "click", browserId: TAB, ref: "@e3" },
        dialogs: [{ type: "alert", message: "hi", action: "accepted", timestamp: 1 }],
      },
    });
    const result = await pending;
    expect(result.content[0]?.text).toBe(
      'Clicked browser element @e3.\nHandled browser dialog: accepted alert "hi".',
    );
    expect(result.structuredContent).toMatchObject({
      ok: true,
      result: { command: "click", browserId: TAB, ref: "@e3" },
      context: { browserId: TAB },
    });
  });

  test("a screenshot comes back as image content", async () => {
    const TAB = nextTab();
    const host = await connectHost();
    const pending = call("browser_screenshot", { browserId: TAB });
    const request = await host.next();
    expect(request.command).toEqual({
      command: "screenshot",
      args: { browserId: TAB, fullPage: false },
    });
    host.client.sendBrowserAutomationExecuteResponse({
      type: "browser.automation.execute.response",
      payload: {
        requestId: request.requestId,
        ok: true,
        result: {
          command: "screenshot",
          browserId: TAB,
          mimeType: "image/png",
          dataBase64: "iVBORw0KGgo=",
          width: 4,
          height: 3,
          fullPage: false,
        },
      },
    } as never);
    const result = await pending;
    expect(result.content).toEqual([
      { type: "text", text: "Captured browser screenshot (4x3)." },
      { type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" },
    ]);
    expect(result.structuredContent?.result).not.toHaveProperty("dataBase64");
  });

  test("a command the host does not support is refused before it is sent", async () => {
    const TAB = nextTab();
    await connectHost(["snapshot"]);
    const result = await call("browser_hover", { browserId: TAB, ref: "@e1" });
    expect(result.content[0]?.text).toBe(
      'Browser automation command "hover" is not supported by the fake host.',
    );
  });

  test("a host that disconnects mid-request fails the call", async () => {
    const TAB = nextTab();
    const host = await connectHost();
    const pending = call("browser_snapshot", { browserId: TAB });
    await host.next();
    await host.client.close();
    const result = await pending;
    expect(result.structuredContent).toMatchObject({
      ok: false,
      error: {
        code: "browser_no_host",
        message: "The browser automation host disconnected before responding.",
        retryable: true,
      },
    });
  });

  test("tab listing needs a workspace, which an operator caller lacks", async () => {
    await connectHost();
    const result = await call("browser_list_tabs");
    expect(result.content[0]?.text).toBe(
      "This browser tool needs a workspace. Start the agent from a workspace before calling browser_new_tab or browser_list_tabs.",
    );
  });

  test("invalid arguments are rejected by the tool schema", async () => {
    await connectHost();
    const result = await call("browser_snapshot", { browserId: "tab-1" });
    expect(result.isError).toBe(true);
  });
});

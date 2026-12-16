import type { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import type { JSONRPCMessage } from "@modelcontextprotocol/sdk/types.js";

/**
 * Runs one JSON-RPC message against a fresh agent MCP server in memory and returns its
 * response (null for a notification). The Rust front serves `/mcp/agents` itself under
 * `FROGG_RS_NATIVE_MCP=1` (HTTP, auth, framing, initialize, ping) and sends the tool
 * methods here, so tool behaviour stays identical while it is still Node's.
 */
export async function dispatchMcpMessage(
  server: McpServer,
  message: JSONRPCMessage,
  signal?: AbortSignal,
): Promise<JSONRPCMessage | null> {
  const [client, serverSide] = InMemoryTransport.createLinkedPair();
  await server.connect(serverSide);
  try {
    const id = "id" in message ? message.id : undefined;
    if (id === undefined) {
      await client.send(message);
      return null;
    }
    return await new Promise<JSONRPCMessage>((resolve, reject) => {
      Object.assign(client, {
        onmessage: (reply: JSONRPCMessage) => {
          if ("id" in reply && reply.id === id && ("result" in reply || "error" in reply)) {
            resolve(reply);
          }
        },
      });
      signal?.addEventListener("abort", () => reject(new Error("aborted")), { once: true });
      void client.start().then(() => client.send(message), reject);
    });
  } finally {
    await client.close().catch(() => undefined);
    await server.close().catch(() => undefined);
  }
}

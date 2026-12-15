import { WebSocket } from "ws";

interface WebSocketLike {
  readyState: number;
  send: (data: string | Uint8Array | ArrayBuffer) => void;
  close: (code?: number, reason?: string) => void;
  binaryType?: string;
  on?: (event: string, listener: (...args: unknown[]) => void) => void;
  off?: (event: string, listener: (...args: unknown[]) => void) => void;
  removeListener?: (event: string, listener: (...args: unknown[]) => void) => void;
  addEventListener?: (event: string, listener: (event: unknown) => void) => void;
  removeEventListener?: (event: string, listener: (event: unknown) => void) => void;
  onopen?: ((event: unknown) => void) | null;
  onclose?: ((event: unknown) => void) | null;
  onerror?: ((event: unknown) => void) | null;
  onmessage?: ((event: unknown) => void) | null;
}

interface NodeWebSocketOptions {
  headers?: Record<string, string>;
  /** The daemon reads the bearer from the `frogg.bearer.<token>` subprotocol, not a header. */
  protocols?: string[];
}

export type NodeWebSocketFactory = (url: string, options?: NodeWebSocketOptions) => WebSocketLike;

export function createNodeWebSocketFactory(): NodeWebSocketFactory {
  return (url: string, options?: NodeWebSocketOptions) =>
    new WebSocket(url, options?.protocols ?? [], {
      headers: options?.headers,
    }) as unknown as WebSocketLike;
}

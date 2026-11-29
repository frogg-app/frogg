import net from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { openSupervisorChannel } from "./supervisor-channel.js";

const servers: net.Server[] = [];
afterEach(() => {
  for (const server of servers.splice(0)) server.close();
});

function listen(): Promise<{ path: string; peer: Promise<net.Socket> }> {
  const socketPath =
    process.platform === "win32"
      ? `\\\\.\\pipe\\frogg-channel-test-${process.pid}-${Date.now()}`
      : path.join(os.tmpdir(), `frogg-channel-${process.pid}-${Date.now()}.sock`);
  let resolvePeer!: (socket: net.Socket) => void;
  const peer = new Promise<net.Socket>((resolve) => (resolvePeer = resolve));
  const server = net.createServer(resolvePeer);
  servers.push(server);
  return new Promise((resolve) =>
    server.listen(socketPath, () => resolve({ path: socketPath, peer })),
  );
}

describe("supervisor channel", () => {
  it("is absent without IPC or a channel path", () => {
    expect(
      openSupervisorChannel({}, {
        send: undefined,
      } as unknown as NodeJS.Process),
    ).toBeNull();
  });

  it("speaks newline-delimited JSON over the socket the supervisor names", async () => {
    const { path: socketPath, peer } = await listen();
    const channel = openSupervisorChannel({
      FROGG_SUPERVISOR_CHANNEL: socketPath,
    });
    expect(channel?.kind).toBe("socket");
    const socket = await peer;

    const received = new Promise<string>((resolve) =>
      socket.once("data", (chunk) => resolve(chunk.toString())),
    );
    channel!.send({ type: "frogg:ready", listen: "127.0.0.1:1" });
    expect(await received).toBe('{"type":"frogg:ready","listen":"127.0.0.1:1"}\n');

    const messages: unknown[] = [];
    const two = new Promise<void>((resolve) =>
      channel!.onMessage((message) => {
        messages.push(message);
        if (messages.length === 2) resolve();
      }),
    );
    // Split across writes and joined in one: framing is by newline only.
    socket.write('{"type":"frogg:supervisor-heartbeat"}\n{"type":"frogg:grace');
    socket.write('ful-shutdown","reason":"x"}\nnot json\n');
    await two;
    expect(messages).toEqual([
      { type: "frogg:supervisor-heartbeat" },
      { type: "frogg:graceful-shutdown", reason: "x" },
    ]);

    const gone = new Promise<void>((resolve) => channel!.onDisconnect(resolve));
    socket.destroy();
    await gone;
    expect(channel!.connected()).toBe(false);
    expect(channel!.send({ type: "frogg:shutdown", reason: "late" })).toBe(false);
  });
});

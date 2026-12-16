// The Companion over the wire against local stand-ins only: the API backend pointed at a fake
// Anthropic Messages endpoint (SSE), and a fake OpenAI-compatible speech API. Never a real model.
//
// The capability, notebook and refusal contract holds in every mode. The spoken round trip needs
// speech input, which in Node needs the sherpa runtime tests do not install; with native agents
// (`FROGG_RS_NATIVE_AGENTS=1`, parity mode `rust:agents`) the front runs the Companion and uses
// the fake local speech sidecar (apps/daemon-rs/tests/fixtures/fake-speech-sidecar.mjs) for voice
// activity.
import { mkdirSync, promises as fs, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { tempDir, writeFixturePlugin } from "../plugins/test-fixtures.js";
import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

const FAKE_SIDECAR = fileURLToPath(
  new URL("../../../../../apps/daemon-rs/tests/fixtures/fake-speech-sidecar.mjs", import.meta.url),
);
const nativeCompanion =
  Boolean(process.env.FROGG_TEST_RS_FRONT) && process.env.FROGG_RS_NATIVE_AGENTS === "1";
const REPLY = "It is all fine.";

interface FakeApis {
  server: Server;
  baseUrl: string;
  messages: Array<Record<string, unknown>>;
  speech: Array<{ input: string }>;
}

function sse(events: Array<Record<string, unknown>>): string {
  return events.map((e) => `event: ${String(e.type)}\ndata: ${JSON.stringify(e)}\n\n`).join("");
}

function textReply(text: string): string {
  return sse([
    { type: "message_start", message: { id: "m1", usage: { input_tokens: 1, output_tokens: 1 } } },
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text } },
    { type: "content_block_stop", index: 0 },
    { type: "message_delta", delta: { stop_reason: "end_turn" }, usage: { output_tokens: 1 } },
    { type: "message_stop" },
  ]);
}

async function startFakeApis(): Promise<FakeApis> {
  const apis = { messages: [], speech: [] } as unknown as FakeApis;
  apis.server = createServer((req: IncomingMessage, res: ServerResponse) => {
    const parts: Buffer[] = [];
    req.on("data", (chunk: Buffer) => parts.push(chunk));
    req.on("end", () => {
      const body = Buffer.concat(parts).toString();
      if (req.url?.endsWith("/v1/messages")) {
        apis.messages.push(JSON.parse(body) as Record<string, unknown>);
        res.setHeader("content-type", "text/event-stream");
        res.end(textReply(REPLY));
        return;
      }
      if (req.url?.endsWith("/audio/speech")) {
        apis.speech.push(JSON.parse(body) as { input: string });
        res.setHeader("content-type", "application/octet-stream");
        res.end(Buffer.alloc(4800, 7));
        return;
      }
      if (req.url?.endsWith("/audio/transcriptions")) {
        res.setHeader("content-type", "application/json");
        res.end(JSON.stringify({ text: "hello" }));
        return;
      }
      res.statusCode = 404;
      res.end();
    });
  });
  await new Promise<void>((resolve) => apis.server.listen(0, "127.0.0.1", () => resolve()));
  apis.baseUrl = `http://127.0.0.1:${(apis.server.address() as AddressInfo).port}`;
  return apis;
}

function companionConfig(baseUrl: string) {
  return {
    providers: {
      anthropic: { apiKey: "sk-ant-test-local", baseUrl },
      openai: { apiKey: "sk-test-local", baseUrl: `${baseUrl}/v1` },
    },
    features: {
      companion: { backend: "api" },
      dictation: { enabled: false },
      voice: { notifications: { enabled: false } },
      voiceMode: {
        enabled: true,
        turnDetection: { provider: "local" },
        stt: { provider: "openai" },
        tts: { provider: "openai" },
      },
    },
  };
}

interface Frame {
  type: string;
  payload: Record<string, unknown>;
}

const NOTEBOOK = {
  notes: [
    {
      id: "flaky-test",
      kind: "task",
      text: "Push test is flaky",
      status: "open",
      agentId: null,
      updatedAt: "2026-01-02T03:04:05.000Z",
    },
  ],
};

describe("companion over the wire", () => {
  let apis: FakeApis;
  let ctx: DaemonTestContext;
  let root: string;
  const frames: Frame[] = [];

  const isFinalReply = (f: Frame) => f.type === "companion.reply" && f.payload.isFinal === true;
  const finalReply = () => frames.find(isFinalReply)?.payload.text;
  const companionCapability = () => ctx.client.getLastServerInfoMessage()?.capabilities?.companion;

  beforeAll(async () => {
    if (nativeCompanion) {
      process.env.FROGG_RS_SPEECH_SIDECAR = FAKE_SIDECAR;
      process.env.FROGG_RS_NODE = process.execPath;
    }
    apis = await startFakeApis();
    root = await tempDir("frogg-companion-e2e-");
    ctx = await createDaemonTestContext({ configJson: companionConfig(apis.baseUrl) });
    ctx.client.subscribeRawMessages((m) => frames.push(m as unknown as Frame));
    // Read lazily on the first fetch, so a file written now is the one served.
    const dir = path.join(ctx.daemon.froggHome, "companion");
    mkdirSync(dir, { recursive: true });
    writeFileSync(path.join(dir, "notebook.json"), JSON.stringify(NOTEBOOK, null, 2));
  }, 60_000);

  afterAll(async () => {
    await ctx?.cleanup();
    await new Promise<void>((resolve) => apis.server.close(() => resolve()));
    if (root) await fs.rm(root, { recursive: true, force: true });
    delete process.env.FROGG_RS_SPEECH_SIDECAR;
    delete process.env.FROGG_RS_NODE;
  });

  test("the plugin gate locks and unlocks the advertised capability", async () => {
    await expect.poll(() => companionCapability()).toBeDefined();
    if (companionCapability()?.enabled !== true) {
      expect(companionCapability()?.reason).toMatch(/Companion plugin/);
      const refused = await ctx.client.startCompanionSession();
      expect(refused).toMatchObject({ accepted: false, reasonCode: "companion_disabled" });
      const dir = await writeFixturePlugin(root, {
        id: "fx.companion",
        version: "0.1.0",
        code: "export default function activate() {}\n",
        contributes: { features: ["companion"] },
      });
      await ctx.client.pluginsDevLink(dir);
    }
    await expect.poll(() => companionCapability()?.enabled, { timeout: 20_000 }).toBe(true);
    const details = ctx.client.getLastServerInfoMessage()?.capabilities?.companionDetails;
    expect(details).toMatchObject({
      protocolVersion: 2,
      conversationControls: true,
      backend: "api",
      model: "claude-haiku-4-5",
    });
  });

  test("notebook fetch, closed-session refusals and stop", async () => {
    expect(await ctx.client.fetchCompanionNotebook()).toEqual({
      entries: NOTEBOOK.notes,
      updatedAt: "2026-01-02T03:04:05.000Z",
    });
    await expect(ctx.client.sendCompanionMessage("hello")).rejects.toMatchObject({
      reasonCode: "companion_session_closed",
    });
    await expect(ctx.client.stopCompanionSession()).resolves.toBeUndefined();
  });

  test.skipIf(!nativeCompanion)(
    "a typed message is answered and spoken",
    async () => {
      const started = await ctx.client.startCompanionSession(undefined, {
        acknowledgeTasks: true,
      });
      expect(started).toMatchObject({ accepted: true, reasonCode: null });
      const sessionId = started.sessionId;

      await ctx.client.sendCompanionMessage("How is the build?");
      await expect.poll(finalReply, { timeout: 20_000 }).toBe(REPLY);
      const audioFrame = () => frames.find((f) => f.type === "companion.audio.output");
      await expect.poll(audioFrame, { timeout: 20_000 }).toBeDefined();
      const audio = audioFrame()!;
      expect(audio.payload).toMatchObject({ isLastChunk: true, sessionId, format: "pcm" });
      expect(String(audio.payload.id)).toBe(`${String(audio.payload.groupId)}:0`);
      await ctx.client.companionAudioPlayed(String(audio.payload.id));

      expect(apis.speech[0]?.input).toBe(REPLY);
      const request = apis.messages[0];
      expect(request).toMatchObject({ model: "claude-haiku-4-5", stream: true });
      expect(JSON.stringify(request.messages)).toContain("How is the build?");
      expect(JSON.stringify(request.messages)).toContain("Push test is flaky");

      await ctx.client.stopCompanionSession();
    },
    60_000,
  );
});

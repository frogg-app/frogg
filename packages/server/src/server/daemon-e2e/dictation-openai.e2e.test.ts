// Dictation streaming over the wire against a local stand-in for the OpenAI transcription API
// (never the real one). The same contract holds whether Node runs dictation or the Rust front
// does (`FROGG_RS_NATIVE_VOICE=1`, parity mode `rust:voice`).
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { DaemonClient } from "../test-utils/daemon-client.js";
import { createTestFroggDaemon, type TestFroggDaemon } from "../test-utils/frogg-daemon.js";

interface Transcription {
  authorization: string | undefined;
  body: Buffer;
}

const FORMAT = "audio/pcm;rate=16000;bits=16";

function answerTranscription(
  req: IncomingMessage,
  res: ServerResponse,
  seen: Transcription[],
): void {
  const parts: Buffer[] = [];
  req.on("data", (chunk: Buffer) => parts.push(chunk));
  req.on("end", () => {
    seen.push({
      authorization: req.headers.authorization,
      body: Buffer.concat(parts),
    });
    res.setHeader("content-type", "application/json");
    res.end(JSON.stringify({ text: "hello frogg" }));
  });
}

/** 16 kHz mono PCM16: a 440 Hz tone, loud enough to pass the silence gate. */
function tone(samples: number, amplitude: number): Buffer {
  const out = Buffer.alloc(samples * 2);
  for (let i = 0; i < samples; i++) {
    out.writeInt16LE(Math.round(amplitude * Math.sin((2 * Math.PI * 440 * i) / 16000)), i * 2);
  }
  return out;
}

interface SessionFrame {
  type: string;
  payload: {
    dictationId?: string;
    ackSeq?: number;
    text?: string;
    error?: string;
  };
}

async function openSession(
  port: number,
): Promise<{ client: DaemonClient; frames: SessionFrame[] }> {
  const client = new DaemonClient({
    url: `ws://127.0.0.1:${port}/ws`,
    messageQueueLimit: null,
  });
  const frames: SessionFrame[] = [];
  client.subscribeRawMessages((message) => {
    if (message.type.startsWith("dictation_stream")) frames.push(message as SessionFrame);
  });
  await client.connect();
  return { client, frames };
}

async function waitFor<T>(read: () => T | undefined, timeoutMs = 20_000): Promise<T> {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    const value = read();
    if (value !== undefined) return value;
    if (Date.now() > deadline) throw new Error("timed out");
    await new Promise((r) => setTimeout(r, 25));
  }
}

function waitForFrame(
  frames: SessionFrame[],
  match: (frame: SessionFrame) => boolean,
): Promise<SessionFrame> {
  return waitFor(() => frames.find(match));
}

describe("dictation with a remote (OpenAI-compatible) STT", () => {
  let openai: Server;
  const seen: Transcription[] = [];
  let daemon: TestFroggDaemon;

  beforeAll(async () => {
    openai = createServer((req, res) => answerTranscription(req, res, seen));
    await new Promise<void>((resolve) => openai.listen(0, "127.0.0.1", () => resolve()));
    const baseUrl = `http://127.0.0.1:${(openai.address() as AddressInfo).port}/v1`;
    const off = { provider: "local", explicit: true, enabled: false } as const;
    daemon = await createTestFroggDaemon({
      // The Rust front reads speech settings from config.json; Node takes them below.
      configJson: {
        providers: { openai: { stt: { apiKey: "sk-test-local", baseUrl } } },
        features: {
          dictation: {
            enabled: true,
            stt: { provider: "openai", model: "whisper-1" },
          },
          voiceMode: { enabled: false },
          voice: { notifications: { enabled: false } },
        },
      },
      openai: { stt: { apiKey: "sk-test-local", baseUrl, model: "whisper-1" } },
      speech: {
        providers: {
          dictationStt: { provider: "openai", explicit: true, enabled: true },
          voiceTurnDetection: off,
          voiceStt: off,
          voiceTts: off,
        },
      },
    });
  }, 60_000);

  afterAll(async () => {
    await daemon?.close();
    await new Promise<void>((resolve) => openai.close(() => resolve()));
  });

  const send = (client: DaemonClient, message: Record<string, unknown>) =>
    (client as unknown as { sendSessionMessage(m: unknown): void }).sendSessionMessage(message);

  test("chunks are acked in order and the final transcript comes from the remote STT", async () => {
    const { client, frames } = await openSession(daemon.port);
    try {
      const dictationId = "dict-1";
      send(client, {
        type: "dictation_stream_start",
        dictationId,
        format: FORMAT,
      });
      await waitForFrame(frames, (f) => f.type === "dictation_stream_ack");
      const audio = tone(16_000, 8_000);
      // Out of order: seq 1 waits for seq 0.
      send(client, {
        type: "dictation_stream_chunk",
        dictationId,
        seq: 1,
        audio: audio.subarray(16_000).toString("base64"),
        format: FORMAT,
      });
      send(client, {
        type: "dictation_stream_chunk",
        dictationId,
        seq: 0,
        audio: audio.subarray(0, 16_000).toString("base64"),
        format: FORMAT,
      });
      send(client, {
        type: "dictation_stream_finish",
        dictationId,
        finalSeq: 1,
      });
      const final = await waitForFrame(frames, (f) => f.type === "dictation_stream_final");
      expect(final.payload).toEqual({ dictationId, text: "hello frogg" });
      expect(
        frames.filter((f) => f.type === "dictation_stream_ack").map((f) => f.payload.ackSeq),
      ).toEqual([-1, -1, 1]);
      expect(frames.some((f) => f.type === "dictation_stream_finish_accepted")).toBe(true);
      expect(frames.find((f) => f.type === "dictation_stream_partial")?.payload.text).toBe(
        "hello frogg",
      );

      expect(seen).toHaveLength(1);
      expect(seen[0].authorization).toBe("Bearer sk-test-local");
      const body = seen[0].body.toString("latin1");
      expect(body).toContain('name="model"');
      expect(body).toContain("whisper-1");
      const riff = seen[0].body.indexOf("RIFF");
      expect(riff).toBeGreaterThan(0);
      // Resampled to the provider's 24 kHz before upload.
      expect(seen[0].body.readUInt32LE(riff + 24)).toBe(24_000);
      const dataBytes = seen[0].body.readUInt32LE(riff + 40);
      expect(dataBytes).toBeGreaterThan(47_000);
      expect(dataBytes).toBeLessThanOrEqual(48_000);
    } finally {
      await client.close().catch(() => undefined);
    }
  }, 60_000);

  test("finishing with no audio fails fast and a silent tail yields an empty transcript", async () => {
    const { client, frames } = await openSession(daemon.port);
    try {
      send(client, {
        type: "dictation_stream_start",
        dictationId: "empty",
        format: FORMAT,
      });
      await waitForFrame(frames, (f) => f.payload.dictationId === "empty");
      send(client, {
        type: "dictation_stream_finish",
        dictationId: "empty",
        finalSeq: 0,
      });
      const error = await waitForFrame(frames, (f) => f.type === "dictation_stream_error");
      expect(error.payload).toEqual({
        dictationId: "empty",
        error: "Dictation finished (finalSeq=0) but no audio chunks were received",
        retryable: true,
      });

      const before = seen.length;
      send(client, {
        type: "dictation_stream_start",
        dictationId: "quiet",
        format: FORMAT,
      });
      // Clients wait for the start ack before streaming.
      await waitForFrame(frames, (f) => f.payload.dictationId === "quiet");
      send(client, {
        type: "dictation_stream_chunk",
        dictationId: "quiet",
        seq: 0,
        audio: tone(8_000, 100).toString("base64"),
        format: FORMAT,
      });
      send(client, {
        type: "dictation_stream_finish",
        dictationId: "quiet",
        finalSeq: 0,
      });
      const final = await waitForFrame(
        frames,
        (f) => f.type === "dictation_stream_final" && f.payload.dictationId === "quiet",
      );
      expect(final.payload.text).toBe("");
      expect(seen.length).toBe(before);
    } finally {
      await client.close().catch(() => undefined);
    }
  }, 60_000);
});

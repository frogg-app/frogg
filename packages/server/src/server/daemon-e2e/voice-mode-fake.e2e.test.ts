// Voice mode over the wire against local stand-ins only: a fake OpenAI-compatible speech
// API (transcriptions + speech) and, for the Rust front, the fake local speech sidecar
// (apps/daemon-rs/tests/fixtures/fake-speech-sidecar.mjs) for voice activity. The
// fake-server counterpart of voice-roundtrip.e2e, which needs a real key.
//
// The readiness suite holds in every mode. The round trips need the front's native voice
// mode, which runs with native agents (`FROGG_RS_NATIVE_VOICE=1 FROGG_RS_NATIVE_AGENTS=1
// FROGG_RS_FAKE_PROVIDERS=1`): Node's own voice mode needs the sherpa runtime for turn
// detection, which tests do not install.
import { createHash, randomUUID } from "node:crypto";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, beforeAll, describe, expect, test } from "vitest";

import { createDaemonTestContext, type DaemonTestContext } from "../test-utils/index.js";

const FAKE_SIDECAR = fileURLToPath(
  new URL("../../../../../apps/daemon-rs/tests/fixtures/fake-speech-sidecar.mjs", import.meta.url),
);
const nativeVoiceMode =
  Boolean(process.env.FROGG_TEST_RS_FRONT) &&
  process.env.FROGG_RS_NATIVE_VOICE === "1" &&
  process.env.FROGG_RS_NATIVE_AGENTS === "1";
const FORMAT = "audio/pcm;rate=16000;bits=16";
const SPOKEN = "Respond with exactly: Hello from voice";

interface FakeSpeechApi {
  server: Server;
  baseUrl: string;
  transcriptions: Buffer[];
  speech: Array<{ input: string; voice: string; response_format: string }>;
}

async function startFakeSpeechApi(): Promise<FakeSpeechApi> {
  const api = { transcriptions: [], speech: [] } as unknown as FakeSpeechApi;
  api.server = createServer((req: IncomingMessage, res: ServerResponse) => {
    const parts: Buffer[] = [];
    req.on("data", (chunk: Buffer) => parts.push(chunk));
    req.on("end", () => {
      const body = Buffer.concat(parts);
      if (req.url?.endsWith("/audio/transcriptions")) {
        api.transcriptions.push(body);
        res.setHeader("content-type", "application/json");
        res.end(JSON.stringify({ text: SPOKEN }));
        return;
      }
      if (req.url?.endsWith("/audio/speech")) {
        api.speech.push(JSON.parse(body.toString()) as FakeSpeechApi["speech"][number]);
        res.setHeader("content-type", "application/octet-stream");
        res.end(Buffer.alloc(4800, 7));
        return;
      }
      res.statusCode = 404;
      res.end();
    });
  });
  await new Promise<void>((resolve) => api.server.listen(0, "127.0.0.1", () => resolve()));
  api.baseUrl = `http://127.0.0.1:${(api.server.address() as AddressInfo).port}/v1`;
  return api;
}

/** 16 kHz mono PCM16 tone (`amplitude` 0 is silence). */
function tone(samples: number, amplitude: number): string {
  const out = Buffer.alloc(samples * 2);
  for (let i = 0; i < samples; i++) {
    out.writeInt16LE(Math.round(amplitude * Math.sin((2 * Math.PI * 440 * i) / 16000)), i * 2);
  }
  return out.toString("base64");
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

interface Frame {
  type: string;
  payload: Record<string, unknown>;
}

const speakingStates = (frames: Frame[]): unknown[] | undefined => {
  const states = frames
    .filter((f) => f.type === "voice_input_state")
    .map((f) => f.payload.isSpeaking);
  return states.length >= 2 ? states : undefined;
};
const frameOf = (frames: Frame[], type: string, payloadType?: string): Frame | undefined =>
  frames.find((f) => f.type === type && (!payloadType || f.payload.type === payloadType));

function voiceConfig(baseUrl: string, provider: "openai" | "local") {
  return {
    providers: { openai: { apiKey: "sk-test-local", baseUrl } },
    features: {
      dictation: { enabled: false },
      voice: { notifications: { enabled: false } },
      voiceMode: {
        enabled: true,
        turnDetection: { provider: "local" },
        stt: { provider },
        tts: { provider },
      },
    },
  };
}

describe("voice mode readiness", () => {
  let ctx: DaemonTestContext;
  beforeAll(async () => {
    const off = { provider: "local", explicit: true, enabled: false } as const;
    ctx = await createDaemonTestContext({
      configJson: { features: { voice: { enabled: false } } },
      speech: {
        providers: {
          dictationStt: off,
          voiceTurnDetection: off,
          voiceStt: off,
          voiceTts: off,
        },
      },
    });
  }, 60_000);
  afterAll(async () => {
    await ctx?.cleanup();
  });

  test("voice mode switched off in config is refused with its reason", async () => {
    await expect(ctx.client.setVoiceMode(true, randomUUID())).rejects.toThrow(
      "Realtime voice is disabled in daemon config. (disabled)",
    );
    // Turning it off is always accepted.
    const off = await ctx.client.setVoiceMode(false);
    expect(off).toMatchObject({
      accepted: true,
      enabled: false,
      agentId: null,
    });
  });

  test("spoken-alert audio is served from the shared TTS cache", async () => {
    const dir = path.join(ctx.daemon.froggHome, "tts-cache");
    mkdirSync(dir, { recursive: true });
    const id = randomUUID();
    const name = `${createHash("sha256").update(id).digest("hex")}.wav`;
    writeFileSync(path.join(dir, name), Buffer.from("RIFF-alert"));
    expect(await ctx.client.fetchNotificationAudio(id)).toEqual({
      base64: Buffer.from("RIFF-alert").toString("base64"),
      mimeType: "audio/wav",
    });
    expect(await ctx.client.fetchNotificationAudio(randomUUID())).toBeNull();
  });
});

for (const provider of ["openai", "local"] as const) {
  describe.skipIf(!nativeVoiceMode)(`native voice mode round trip (${provider} STT/TTS)`, () => {
    let api: FakeSpeechApi;
    let ctx: DaemonTestContext;
    let cwd: string;
    const frames: Frame[] = [];

    beforeAll(async () => {
      process.env.FROGG_RS_SPEECH_SIDECAR = FAKE_SIDECAR;
      process.env.FROGG_RS_NODE = process.execPath;
      api = await startFakeSpeechApi();
      ctx = await createDaemonTestContext({
        configJson: voiceConfig(api.baseUrl, provider),
      });
      ctx.client.subscribeRawMessages((m) => frames.push(m as unknown as Frame));
      cwd = mkdtempSync(path.join(tmpdir(), "voice-mode-"));
    }, 60_000);

    afterAll(async () => {
      await ctx?.cleanup();
      await new Promise<void>((resolve) => api.server.close(() => resolve()));
      rmSync(cwd, { recursive: true, force: true });
      delete process.env.FROGG_RS_SPEECH_SIDECAR;
      delete process.env.FROGG_RS_NODE;
    });

    test("an utterance reaches the agent and its reply is spoken back", async () => {
      const agent = await ctx.client.createAgent({
        provider: "claude",
        cwd,
        title: "Voice",
      });
      const on = await ctx.client.setVoiceMode(true, agent.id);
      expect(on).toMatchObject({
        accepted: true,
        enabled: true,
        agentId: agent.id,
      });

      // Loud audio starts speech; quiet audio ends the utterance.
      for (let i = 0; i < 3; i++) await ctx.client.sendVoiceAudioChunk(tone(3200, 8000), FORMAT);
      for (let i = 0; i < 3; i++) await ctx.client.sendVoiceAudioChunk(tone(3200, 0), FORMAT);

      const speaking = await waitFor(() => speakingStates(frames));
      expect(speaking.slice(0, 2)).toEqual([true, false]);

      const transcript = await waitFor(() => frameOf(frames, "transcription_result"));
      const expectedText = provider === "openai" ? SPOKEN : "local transcript";
      expect(transcript.payload.text).toBe(expectedText);

      const audio = await waitFor(() => frameOf(frames, "audio_output"), 30_000);
      expect(audio.payload).toMatchObject({
        chunkIndex: 0,
        isLastChunk: true,
        isVoiceMode: true,
      });
      expect(String(audio.payload.id)).toBe(`${String(audio.payload.groupId)}:0`);
      if (provider === "openai") {
        expect(audio.payload.format).toBe("pcm");
        expect(Buffer.from(String(audio.payload.audio), "base64")).toHaveLength(4800);
        // The mock agent answered the spoken prompt; that reply is what was synthesized.
        expect(api.speech[0]).toMatchObject({
          input: "Hello from voice",
          response_format: "pcm",
        });
        const riff = api.transcriptions[0].indexOf("RIFF");
        expect(api.transcriptions[0].readUInt32LE(riff + 24)).toBe(24_000);
      } else {
        expect(audio.payload.format).toBe("pcm;rate=24000");
        expect(api.speech).toHaveLength(0);
        expect(api.transcriptions).toHaveLength(0);
      }

      // The reply is logged once the client has played it.
      await ctx.client.audioPlayed(String(audio.payload.id));
      const spoken = await waitFor(() => frameOf(frames, "activity_log", "assistant"));
      expect(typeof spoken.payload.content).toBe("string");

      const off = await ctx.client.setVoiceMode(false);
      expect(off).toMatchObject({
        accepted: true,
        enabled: false,
        agentId: null,
      });
    }, 60_000);
  });
}

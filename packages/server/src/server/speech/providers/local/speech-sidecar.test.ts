import type { EventEmitter } from "node:events";
import { PassThrough, Readable } from "node:stream";
import pino from "pino";
import { describe, expect, test } from "vitest";

import { runSpeechSidecar, type SpeechSidecarClient } from "./speech-sidecar.js";
import type { LocalSpeechWorkerConfig } from "./worker-protocol.js";

function harness() {
  const input = new PassThrough();
  const output = new PassThrough();
  const configs: LocalSpeechWorkerConfig[] = [];
  const emitters = new Map<string, EventEmitter>();
  const appended: Array<{ id: string; bytes: number }> = [];
  let closed = false;
  const createClient = (config: LocalSpeechWorkerConfig): SpeechSidecarClient => {
    configs.push(config);
    return {
      synthesizeSpeech: async (text: string) => ({
        stream: Readable.from([Buffer.from(`audio:${text}`)]),
        format: "pcm;rate=22050",
      }),
      transcribe: async (audio: Buffer, format: string, model: "voice" | "dictation") => ({
        text: `${model}:${audio.length}:${format}`,
      }),
      createSession: async (_kind, emitter) => {
        const id = `w${emitters.size}`;
        emitters.set(id, emitter);
        return { sessionId: id, requiredSampleRate: 16000 };
      },
      appendSessionAudio: (id: string, audio: Buffer) => appended.push({ id, bytes: audio.length }),
      commitSession: () => undefined,
      clearSession: () => undefined,
      flushSession: () => undefined,
      resetSession: () => undefined,
      closeSession: () => undefined,
      shutdown: () => undefined,
    } as unknown as SpeechSidecarClient;
  };
  runSpeechSidecar({
    input,
    output,
    logger: pino({ level: "silent" }),
    createClient,
    probe: () => true,
    onClose: () => {
      closed = true;
    },
  });
  const lines: Array<Record<string, unknown>> = [];
  let buffered = "";
  output.on("data", (chunk: Buffer) => {
    buffered += chunk.toString();
    let nl: number;
    while ((nl = buffered.indexOf("\n")) >= 0) {
      lines.push(JSON.parse(buffered.slice(0, nl)) as Record<string, unknown>);
      buffered = buffered.slice(nl + 1);
    }
  });
  let next = 1;
  const call = async (method: string, params: Record<string, unknown>) => {
    const id = next++;
    input.write(`${JSON.stringify({ id, method, params })}\n`);
    for (let i = 0; i < 200; i++) {
      const reply = lines.find((l) => l.id === id);
      if (reply) return reply;
      await new Promise((r) => setTimeout(r, 5));
    }
    throw new Error(`no reply to ${method}`);
  };
  return {
    input,
    lines,
    call,
    configs,
    emitters,
    appended,
    isClosed: () => closed,
  };
}

describe("speech sidecar", () => {
  test("serves TTS, STT and sessions over JSON lines and fills model defaults", async () => {
    const h = harness();
    expect((await h.call("probe", {})).result).toEqual({
      localRuntimeAvailable: true,
    });

    const config = { modelsDir: "/m" };
    const tts = (await h.call("tts.synthesize", { config, text: "hi" })).result as {
      audio: string;
      format: string;
    };
    expect(Buffer.from(tts.audio, "base64").toString()).toBe("audio:hi");
    expect(tts.format).toBe("pcm;rate=22050");
    expect(h.configs).toHaveLength(1);
    expect(h.configs[0].modelsDir).toBe("/m");
    expect(h.configs[0].dictationSttModel).toBeTruthy();

    const stt = await h.call("stt.transcribe", {
      config,
      model: "dictation",
      audio: Buffer.alloc(4).toString("base64"),
      format: "audio/pcm;rate=24000",
    });
    expect(stt.result).toEqual({ text: "dictation:4:audio/pcm;rate=24000" });
    // Same config, same worker client.
    expect(h.configs).toHaveLength(1);

    const created = await h.call("session.create", {
      config,
      sessionId: "s1",
      kind: "vad",
    });
    expect(created.result).toEqual({ requiredSampleRate: 16000 });
    await h.call("session.append", {
      sessionId: "s1",
      audio: Buffer.alloc(8).toString("base64"),
    });
    expect(h.appended).toEqual([{ id: "w0", bytes: 8 }]);
    h.emitters.get("w0")!.emit("speech_started");
    await new Promise((r) => setTimeout(r, 10));
    expect(h.lines).toContainEqual({
      method: "session.event",
      params: { sessionId: "s1", type: "speech_started" },
    });

    const missing = await h.call("session.append", {
      sessionId: "nope",
      audio: "",
    });
    expect((missing.error as { message: string }).message).toContain("Unknown speech session");
    const bad = await h.call("tts.synthesize", { config: {}, text: "x" });
    expect((bad.error as { message: string }).message).toContain("modelsDir");

    h.input.end();
    await new Promise((r) => setTimeout(r, 10));
    expect(h.isClosed()).toBe(true);
  });
});

/**
 * Local speech sidecar for the Rust daemon (docs/plans/rust-daemon-full-port.md, phase 5).
 *
 * With `FROGG_RS_NATIVE_VOICE` the Rust front runs speech itself, but the local
 * (sherpa-onnx) models stay JavaScript. Rust spawns and supervises this process
 * (`apps/daemon-rs/src/voice/sidecar.rs`) and talks JSON-RPC, one object per line on
 * stdio. It forwards to the same worker process Node uses (`worker-client.ts`), so model
 * loading, idle shutdown and crash isolation behave as they do in Node. Audio is base64.
 *
 * Requests (`config` is a `LocalSpeechWorkerConfig`; missing model ids take the defaults):
 *   probe            {}                                   -> { localRuntimeAvailable }
 *   tts.synthesize   { config, text }                     -> { audio, format }
 *   stt.transcribe   { config, model, audio, format }     -> TranscriptionResult
 *   session.create   { config, sessionId, kind, endpointing? } -> { requiredSampleRate }
 *   session.append   { sessionId, audio }                 -> {}
 *   session.commit | session.clear | session.flush | session.reset | session.close
 *                    { sessionId }                        -> {}
 * Notifications from the sidecar:
 *   session.event    { sessionId, type, payload?, error? }
 *     type: speech_started | speech_stopped | committed | transcript | error
 */
import { EventEmitter } from "node:events";
import { createInterface } from "node:readline";
import type { Readable, Writable } from "node:stream";
import pino, { type Logger } from "pino";

import { isLocalSpeechRuntimeAvailable } from "../../speech-config-resolver.js";
import { DEFAULT_LOCAL_STT_MODEL, DEFAULT_LOCAL_TTS_MODEL } from "./models.js";
import { LocalSpeechWorkerClient } from "./worker-client.js";
import type { LocalSpeechSessionKind, LocalSpeechWorkerConfig } from "./worker-protocol.js";

/** The slice of `LocalSpeechWorkerClient` the sidecar uses (tests pass a fake). */
export type SpeechSidecarClient = Pick<
  LocalSpeechWorkerClient,
  | "synthesizeSpeech"
  | "createSession"
  | "appendSessionAudio"
  | "commitSession"
  | "clearSession"
  | "flushSession"
  | "resetSession"
  | "closeSession"
  | "shutdown"
  | "transcribe"
>;

export interface SpeechSidecarOptions {
  input?: Readable;
  output?: Writable;
  logger?: Logger;
  createClient?: (config: LocalSpeechWorkerConfig) => SpeechSidecarClient;
  probe?: () => boolean;
  onClose?: () => void;
}

function normalizeConfig(raw: unknown): LocalSpeechWorkerConfig {
  const c = (raw ?? {}) as Record<string, unknown>;
  const str = (v: unknown): string | undefined =>
    typeof v === "string" && v.trim().length > 0 ? v.trim() : undefined;
  const num = (v: unknown): number | undefined =>
    typeof v === "number" && Number.isFinite(v) ? v : undefined;
  const modelsDir = str(c.modelsDir);
  if (!modelsDir) throw new Error("Local speech config is missing modelsDir");
  return {
    modelsDir,
    dictationSttModel: str(c.dictationSttModel) ?? DEFAULT_LOCAL_STT_MODEL,
    voiceSttModel: str(c.voiceSttModel) ?? DEFAULT_LOCAL_STT_MODEL,
    voiceTtsModel: str(c.voiceTtsModel) ?? DEFAULT_LOCAL_TTS_MODEL,
    ...(num(c.voiceTtsSpeakerId) !== undefined
      ? { voiceTtsSpeakerId: num(c.voiceTtsSpeakerId) }
      : {}),
    ...(num(c.voiceTtsSpeed) !== undefined ? { voiceTtsSpeed: num(c.voiceTtsSpeed) } : {}),
  };
}

function defaultClient(logger: Logger) {
  return (config: LocalSpeechWorkerConfig): SpeechSidecarClient =>
    new LocalSpeechWorkerClient({ config, logger });
}

async function collect(stream: Readable): Promise<Buffer> {
  const chunks: Buffer[] = [];
  for await (const chunk of stream)
    chunks.push(Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk));
  return Buffer.concat(chunks);
}

export function runSpeechSidecar(options: SpeechSidecarOptions = {}): void {
  const input = options.input ?? process.stdin;
  const output = options.output ?? process.stdout;
  const logger =
    options.logger ?? pino({ level: process.env.FROGG_LOG_LEVEL ?? "info" }, process.stderr);
  const createClient = options.createClient ?? defaultClient(logger);
  const probe = options.probe ?? isLocalSpeechRuntimeAvailable;
  const clients = new Map<string, SpeechSidecarClient>();
  /** Our session id (Rust picks it) -> the worker client and the worker's own id. */
  const sessions = new Map<string, { client: SpeechSidecarClient; workerId: string }>();

  const write = (message: unknown) => output.write(`${JSON.stringify(message)}\n`);
  const event = (sessionId: string, body: Record<string, unknown>) =>
    write({ method: "session.event", params: { sessionId, ...body } });

  function clientFor(raw: unknown): SpeechSidecarClient {
    const config = normalizeConfig(raw);
    const key = JSON.stringify(config);
    let client = clients.get(key);
    if (!client) {
      client = createClient(config);
      clients.set(key, client);
    }
    return client;
  }

  function session(params: Record<string, unknown>): {
    client: SpeechSidecarClient;
    workerId: string;
  } {
    const id = String(params.sessionId ?? "");
    const open = sessions.get(id);
    if (!open) throw new Error(`Unknown speech session ${id}`);
    return open;
  }

  async function handle(method: string, params: Record<string, unknown>): Promise<unknown> {
    switch (method) {
      case "probe":
        return { localRuntimeAvailable: probe() };
      case "tts.synthesize": {
        const result = await clientFor(params.config).synthesizeSpeech(String(params.text ?? ""));
        return {
          audio: (await collect(result.stream)).toString("base64"),
          format: result.format,
        };
      }
      case "stt.transcribe":
        return clientFor(params.config).transcribe(
          Buffer.from(String(params.audio ?? ""), "base64"),
          String(params.format ?? "audio/pcm;rate=16000"),
          params.model === "voice" ? "voice" : "dictation",
        );
      case "session.create": {
        const client = clientFor(params.config);
        const kind = String(params.kind ?? "vad") as LocalSpeechSessionKind;
        const emitter = new EventEmitter();
        const external = String(params.sessionId ?? "");
        emitter.on("speech_started", () => event(external, { type: "speech_started" }));
        emitter.on("speech_stopped", () => event(external, { type: "speech_stopped" }));
        emitter.on("committed", (payload) => event(external, { type: "committed", payload }));
        emitter.on("transcript", (payload) => event(external, { type: "transcript", payload }));
        emitter.on("error", (error: Error) =>
          event(external, {
            type: "error",
            error: error?.message ?? String(error),
          }),
        );
        const created = await client.createSession(
          kind,
          emitter,
          params.endpointing as { confirmMs?: number; silenceMs?: number } | undefined,
        );
        sessions.set(external, { client, workerId: created.sessionId });
        return { requiredSampleRate: created.requiredSampleRate };
      }
      case "session.append": {
        const { client, workerId } = session(params);
        client.appendSessionAudio(workerId, Buffer.from(String(params.audio ?? ""), "base64"));
        return {};
      }
      case "session.commit":
      case "session.clear":
      case "session.flush":
      case "session.reset": {
        const { client, workerId: id } = session(params);
        if (method === "session.commit") client.commitSession(id);
        if (method === "session.clear") client.clearSession(id);
        if (method === "session.flush") client.flushSession(id);
        if (method === "session.reset") client.resetSession(id);
        return {};
      }
      case "session.close": {
        const id = String(params.sessionId ?? "");
        const open = sessions.get(id);
        sessions.delete(id);
        if (open) open.client.closeSession(open.workerId);
        return {};
      }
      default:
        throw new Error(`Unknown method ${method}`);
    }
  }

  const lines = createInterface({ input });
  lines.on("line", (line) => {
    let message: { id?: unknown; method?: unknown; params?: unknown };
    try {
      message = JSON.parse(line) as typeof message;
    } catch {
      return;
    }
    const { id } = message;
    const method = typeof message.method === "string" ? message.method : "";
    void (async () => {
      try {
        const result = await handle(method, (message.params ?? {}) as Record<string, unknown>);
        if (id !== undefined) write({ id, result: result ?? {} });
      } catch (error: unknown) {
        const text = error instanceof Error ? error.message : String(error);
        logger.warn({ method, err: text }, "speech sidecar request failed");
        if (id !== undefined) write({ id, error: { code: -32000, message: text } });
      }
    })();
  });
  lines.on("close", () => {
    for (const client of clients.values()) client.shutdown();
    if (options.onClose) options.onClose();
    else process.exit(0);
  });
}

if (process.argv[1] && /speech-sidecar\.(js|ts)$/.test(process.argv[1])) {
  runSpeechSidecar();
}

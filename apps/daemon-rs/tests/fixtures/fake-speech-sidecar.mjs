// A stand-in for the local speech sidecar (speech-sidecar.ts): the same JSON-RPC on
// stdio, with deterministic "models". TTS returns a short 24 kHz tone, STT returns a
// fixed transcript for any non-silent audio, and the VAD calls speech on while chunks are
// loud and off at the first quiet chunk. `crash` exits, for the supervisor tests.
import { createInterface } from "node:readline";

const TRANSCRIPT = process.env.FAKE_SPEECH_TRANSCRIPT ?? "local transcript";
const sessions = new Map();
const send = (m) => process.stdout.write(`${JSON.stringify(m)}\n`);

function peak(b64) {
  const buf = Buffer.from(b64, "base64");
  let max = 0;
  for (let i = 0; i + 1 < buf.length; i += 2) max = Math.max(max, Math.abs(buf.readInt16LE(i)));
  return max;
}

function tone() {
  const out = Buffer.alloc(2400 * 2);
  for (let i = 0; i < 2400; i++) out.writeInt16LE(Math.round(4000 * Math.sin(i / 5)), i * 2);
  return out.toString("base64");
}

const handlers = {
  probe: () => ({ localRuntimeAvailable: true }),
  "tts.synthesize": ({ text }) => {
    if (!text?.trim()) throw new Error("Cannot synthesize empty text");
    return { audio: tone(), format: "pcm;rate=24000" };
  },
  "stt.transcribe": ({ audio }) =>
    peak(audio) < 300 ? { text: "", isLowConfidence: true } : { text: TRANSCRIPT, language: "en" },
  "session.create": ({ sessionId, kind }) => {
    sessions.set(sessionId, { kind, speaking: false });
    return { requiredSampleRate: 16000 };
  },
  "session.append": ({ sessionId, audio }) => {
    const s = sessions.get(sessionId);
    if (!s) throw new Error("unknown session");
    const loud = peak(audio) >= 1000;
    if (loud && !s.speaking) {
      s.speaking = true;
      send({
        method: "session.event",
        params: { sessionId, type: "speech_started" },
      });
    } else if (!loud && s.speaking) {
      s.speaking = false;
      send({
        method: "session.event",
        params: { sessionId, type: "speech_stopped" },
      });
    }
    return {};
  },
  "session.close": ({ sessionId }) => {
    sessions.delete(sessionId);
    return {};
  },
  crash: () => process.exit(3),
};

createInterface({ input: process.stdin }).on("line", (line) => {
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  const handler = handlers[msg.method];
  try {
    if (!handler) throw new Error(`unknown method ${msg.method}`);
    send({ id: msg.id, result: handler(msg.params ?? {}) });
  } catch (error) {
    send({
      id: msg.id,
      error: { code: -32000, message: String(error?.message ?? error) },
    });
  }
});

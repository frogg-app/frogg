// Host-side decoding of encoded audio handed to `ctx.speech.transcribe({ audio, mimeType })`.
import { parsePcm16MonoWav } from "../speech/audio.js";
import { PluginServiceError } from "./errors.js";

export interface DecodedPcm16 {
  pcm16: Buffer;
  sampleRate: number;
}

/** MIME types `transcribe` decodes host-side. */
export const SUPPORTED_ENCODED_MIME = ["audio/ogg", "audio/opus", "audio/wav"] as const;

function baseMime(mimeType: string): string {
  const base = mimeType.split(";")[0]!.trim().toLowerCase();
  if (base === "audio/x-wav" || base === "audio/wave") return "audio/wav";
  return base;
}

export function isSupportedEncodedMime(mimeType: string): boolean {
  return (SUPPORTED_ENCODED_MIME as readonly string[]).includes(baseMime(mimeType));
}

/** Downmix float channels to mono little-endian PCM16. */
export function floatChannelsToPcm16Mono(channels: Float32Array[], samples: number): Buffer {
  const out = Buffer.alloc(samples * 2);
  const n = channels.length || 1;
  for (let i = 0; i < samples; i++) {
    let sum = 0;
    for (const ch of channels) sum += ch[i] ?? 0;
    const v = Math.max(-1, Math.min(1, sum / n));
    out.writeInt16LE(Math.round(v < 0 ? v * 0x8000 : v * 0x7fff), i * 2);
  }
  return out;
}

async function decodeOggOpus(audio: Buffer): Promise<DecodedPcm16> {
  const { OggOpusDecoder } = await import("ogg-opus-decoder");
  const decoder = new OggOpusDecoder();
  try {
    await decoder.ready;
    const result = await decoder.decodeFile(new Uint8Array(audio));
    if (result.samplesDecoded === 0) {
      throw new PluginServiceError("invalid_request", "audio could not be decoded as Ogg/Opus");
    }
    return {
      pcm16: floatChannelsToPcm16Mono(result.channelData, result.samplesDecoded),
      sampleRate: result.sampleRate,
    };
  } finally {
    decoder.free();
  }
}

export async function decodeEncodedAudio(audio: Buffer, mimeType: string): Promise<DecodedPcm16> {
  const mime = baseMime(mimeType);
  try {
    if (mime === "audio/wav") return parsePcm16MonoWav(audio);
    if (mime === "audio/ogg" || mime === "audio/opus") return await decodeOggOpus(audio);
  } catch (error) {
    if (error instanceof PluginServiceError) throw error;
    throw new PluginServiceError(
      "invalid_request",
      `audio could not be decoded as ${mime}: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
  throw new PluginServiceError(
    "invalid_request",
    `unsupported mimeType ${mimeType}; use one of ${SUPPORTED_ENCODED_MIME.join(", ")}`,
  );
}
